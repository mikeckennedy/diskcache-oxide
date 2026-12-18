//! `RowWriter`: the single choke point for every change to the `cache` table (04-design.md section 3).
//!
//! Every insert, overwrite and delete goes through here, inside the caller's write transaction,
//! so the `state` row (`count`, `size`, `next_seq`) always agrees with the table. Nothing else in
//! the crate issues `INSERT`, `UPDATE` or `DELETE` against `cache`.
//!
//! `store_seq` never repeats (D-011): a new one is `max(MAX(store_seq) + 1, state.next_seq)`.
//! `MAX(store_seq)` alone would hand out a number again after the newest row is deleted, and a
//! running `clear()` could then delete a write made after it started. So every delete first raises
//! `state.next_seq` (the floor) past the current maximum. Overwrites never touch `state` unless
//! the count or size changes, which keeps a plain `set` to the same WAL pages as diskcache's.
//!
//! The maximum is taken over sound numbers only (`max_store_seq!`): a row whose `store_seq` is
//! damaged (text, a BLOB, or a number at or above 2^62, as a bad page leaves it) would otherwise be
//! the maximum, and every later write would get the same number, or one that isn't an integer.

use std::time::Duration;

use rusqlite::types::{Assign, ValueRef};
use rusqlite::{Connection, OptionalExtension, ToSql};

use crate::key::Key;
use crate::{Error, Result};

/// What a row stores in its `value` column.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Stored<'a> {
    /// Inline bytes: raw str (UTF-8), raw bytes, or a serialized value.
    Blob(&'a [u8]),
    /// A native SQLite integer (mode 6).
    Int(i64),
    /// A native SQLite float (mode 7).
    Real(f64),
    /// The value lives in this value file (relative path). The column is NULL, or for a file that
    /// doesn't hold the value's own bytes (a compressed one) the value's length in bytes.
    File { name: &'a str, length: Option<i64> },
}

impl ToSql for Stored<'_> {
    fn to_sql(&self, parameter: Assign<'_>) -> rusqlite::Result<()> {
        match *self {
            Stored::Blob(bytes) => parameter.assign_transient_blob(bytes),
            Stored::Int(n) | Stored::File { length: Some(n), .. } => parameter.assign_int(n),
            Stored::Real(x) => parameter.assign_real(x),
            Stored::File { length: None, .. } => parameter.assign_null(),
        }
    }
}

/// The SQL for the largest sound `store_seq` in the table, or 0 for none: an expression every
/// statement that hands out or bounds a sequence number shares.
///
/// Sound means a number below 2^62 (`SEQ_CEILING`). In SQLite's order text and BLOBs sort above every
/// number, so the range leaves them out, along with any number at or above the ceiling; a REAL
/// inside the range is cut to the integer below it, and the next number is still above it. Without
/// this a row with a damaged `store_seq` made `MAX(store_seq) + 1` come out as 1 for every later
/// write (text or a BLOB), or as a REAL that the next statement couldn't read (plan 32, step 8). The
/// range is one seek on the `cache_store_seq` index, as the bare `MAX` was.
macro_rules! max_store_seq {
    () => {
        "COALESCE(CAST((SELECT MAX(store_seq) FROM cache WHERE store_seq < 4611686018427387904) AS INTEGER), 0)"
    };
}
pub(crate) use max_store_seq;

/// The SQL for the `store_seq` a write takes: one past the largest sound number, or the floor
/// `$floor` (an expression for `state.next_seq`) if that's higher. NULL, which the column's
/// `NOT NULL` refuses, when that would reach the ceiling.
///
/// The ceiling has to fail the write: a number at or above it is left out of the next maximum, so
/// handing one out would hand the same one out again to every write after it, silently. Counting
/// can't get there (2^62 writes), so this is for damage: a `store_seq` just under the ceiling, or a
/// `next_seq` at or above it.
///
/// A `next_seq` that isn't an integer fails the write the same way. A REAL below the ceiling would
/// otherwise come through the scalar `MAX` as the number itself, and `incr` on a stored number
/// (which reads nothing back) would write it into the row. `check(fix=True)` repairs the floor.
/// `$floor` is evaluated twice, so pass a column, not a subquery.
macro_rules! next_store_seq {
    ($floor:literal) => {
        concat!(
            "CASE WHEN typeof(",
            $floor,
            ") = 'integer' THEN NULLIF(MIN(MAX(",
            max_store_seq!(),
            " + 1, ",
            $floor,
            "), 4611686018427387904), 4611686018427387904) END"
        )
    };
}

/// The SQL for `state.next_seq` as a bound: the floor itself when it's sound (an integer below the
/// ceiling), 0 when it's damaged, so what reads it for a bound (`clear()`, `evict`) still runs.
macro_rules! sound_next_seq {
    () => {
        "CASE WHEN typeof(next_seq) = 'integer' AND next_seq < 4611686018427387904 THEN next_seq ELSE 0 END"
    };
}
pub(crate) use sound_next_seq;

/// The largest `size` a row may have: 2^48 bytes (256 TiB). No value file is that large, so a size
/// above it, or below 0, is damage: `check()` reports it (`WRONG_TYPE`), and it counts as 0 toward
/// the totals ([`lenient_size`], `sound_size!`). Summed as it is, one such size would overflow
/// `state.size` into a REAL, or `check`'s own `SUM` into an error.
pub(crate) const MAX_SIZE: i64 = 1 << 48;

/// The SQL for a row's `size` as the totals count it: see [`MAX_SIZE`].
macro_rules! sound_size {
    () => {
        "CASE WHEN typeof(size) = 'integer' AND size BETWEEN 0 AND 281474976710656 THEN size ELSE 0 END"
    };
}
pub(crate) use sound_size;

/// One past the largest `store_seq` a row may have: 2^62. No cache counts that far, so a number at or
/// above it is damage, which `check()` reports (`WRONG_TYPE`) and the numbering leaves out.
#[cfg(test)]
const SEQ_CEILING: i64 = 1 << 62;

/// The in-place update of a number's row (see [`RowWriter::update_number_in_place`]).
pub(crate) const UPDATE_NUMBER_SQL: &str = concat!(
    "UPDATE cache SET mode = ?1, value = ?2, store_time = ?3, store_seq = (SELECT ",
    next_store_seq!("next_seq"),
    " FROM state WHERE only = 1) WHERE id = ?4"
);

/// An entry's tag: a key value (D-052), in its own type so it can't be passed where a key belongs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Tag<'a>(pub Key<'a>);

/// A row to store under `key`.
#[derive(Debug, Clone, Copy)]
pub struct NewRow<'a> {
    pub key: Key<'a>,
    pub mode: i64,
    pub value: Stored<'a>,
    /// Bytes counted toward `volume()` beyond the database pages: the value file's length for a
    /// spilled value, and 0 for an inline one (its bytes are already in `page_count × page_size`).
    pub size: i64,
    pub store_time: f64,
    pub expire_time: Option<f64>,
    /// The entry's tag; `None` stores it untagged (and an overwrite clears any tag it had).
    pub tag: Option<Tag<'a>>,
}

/// The previous version of a row that a write replaced or deleted.
#[derive(Debug, Clone, PartialEq, Eq)]
#[must_use = "its value file is unlinked only if it's returned through `Store::write_files`"]
pub struct Removed {
    /// Its value file, which `Store::write_files` unlinks once the transaction commits.
    pub filename: Option<String>,
}

/// The rows a bulk delete removed, and the bytes of value files that came off `state.size` with
/// them. `must_use` on [`Removed`] doesn't reach through a `Vec`, so the batch carries its own.
#[derive(Debug, Default, PartialEq, Eq)]
#[must_use = "its value files are unlinked only if its rows are returned through `Store::write_files`"]
pub struct RemovedBatch {
    pub rows: Vec<Removed>,
    /// What the delete subtracted from `state.size`. A caller that judges `size_limit` by a
    /// figure it read before the delete takes this off (see `ops::cull`).
    pub freed: i64,
}

/// Writes rows inside one write transaction, keeping `state` exact.
#[derive(Debug)]
pub struct RowWriter<'t> {
    /// A connection inside a write transaction: a `Transaction` (it derefs to `Connection`) or a
    /// held transaction's pinned connection.
    tx: &'t Connection,
    timeout: Duration,
}

/// The SQL test for a row with a column of a type the schema never stores there: what `check()`
/// reports as a damaged row, and what `check(fix=True)` deletes.
///
/// A `store_seq` at or above 2^62 counts too, whatever its type: no cache counts that far, the
/// numbering leaves such a row out (`max_store_seq!`), and no `clear()` bound reaches it. So does
/// the last number below it, 2^62 - 1: no number is left to follow it, so every write fails while
/// the row is there. And a `size` outside 0 to [`MAX_SIZE`].
///
/// And a compressed row (modes 9 to 13, `schema::unpacked`) that isn't one: its value is a zstd frame in a
/// value file and its `value` column is the value's own length, so a row with no `filename`, or with
/// a `value` that isn't a non-negative INTEGER, can never be read.
///
/// The numbering still hands 2^62 - 1 out, to a write that follows a row at 2^62 - 2 or a floor at
/// 2^62 - 1: both are damage already, at one value in 2^62. That last row then reads as damaged, and
/// `check(fix=True)` removes it. Refusing the number instead would move the same edge one down and
/// leave a cache no write and no repair could get past.
pub(crate) const WRONG_TYPE: &str = "(typeof(mode) != 'integer' OR typeof(size) != 'integer' \
     OR size < 0 OR size > 281474976710656 \
     OR typeof(store_seq) != 'integer' OR store_seq >= 4611686018427387903 \
     OR typeof(expire_time) NOT IN ('real', 'integer', 'null') \
     OR typeof(filename) NOT IN ('text', 'null') \
     OR (mode BETWEEN 9 AND 13 AND (filename IS NULL OR typeof(value) != 'integer' OR value < 0)))";

/// What `check()` reports the `value` of a compressed row (modes 9 to 13) as when it's an integer no
/// length can be, and its `filename` as when there is none: such a value is only ever a file.
pub(crate) const LENGTH_NEGATIVE: &str = "a negative length";
pub(crate) const FRAME_WITHOUT_FILE: &str = "null, for a compressed value";

/// What `check()` reports a `store_seq` or `next_seq` as when it's an integer too large to be one
/// (2^62 - 1 or more for a row, 2^62 or more for the floor), in place of its type.
pub(crate) const SEQ_OUT_OF_RANGE: &str = "an integer too large to be one";

/// What `check()` reports a `size` as when it's an integer outside 0 to [`MAX_SIZE`].
pub(crate) const SIZE_OUT_OF_RANGE: &str = "an integer no size can be";

/// What a `filename` column that isn't TEXT reads as: a name no value file can have
/// (`spill::value_path` refuses it), so every caller's existing path for a damaged name runs. A read
/// finds no file and reports a miss (D-013), a delete unlinks nothing, and `check` reports the row.
pub(crate) const NOT_A_NAME: &str = "<not text>";

/// A row's `filename` column, whatever SQLite has in it. The schema says TEXT or NULL, but a
/// damaged page, or a hand that edited the file, can leave any type there, and a typed read would
/// turn that one row into an error on every `get`, `delete`, `clear()` and eviction that reaches it.
pub(crate) fn lenient_filename(value: ValueRef<'_>) -> Option<String> {
    match value {
        ValueRef::Null => None,
        ValueRef::Text(bytes) => Some(std::str::from_utf8(bytes).map_or_else(|_| NOT_A_NAME.to_owned(), str::to_owned)),
        _ => Some(NOT_A_NAME.to_owned()),
    }
}

/// A row's `size` column for the cache's totals: 0 when it isn't an integer, or is one no size can
/// be (negative, or above [`MAX_SIZE`]), so a damaged size never reaches `state.size`. `check`
/// counts it the same way (`sound_size!`).
pub(crate) fn lenient_size(value: ValueRef<'_>) -> i64 {
    match value {
        ValueRef::Integer(size) if (0..=MAX_SIZE).contains(&size) => size,
        _ => 0,
    }
}

/// A row's `size` column for reading its value file: a size no file has when it isn't an integer,
/// so the read finds a damaged row, not a short one.
pub(crate) fn file_size(value: ValueRef<'_>) -> i64 {
    match value {
        ValueRef::Integer(size) => size,
        _ => -1,
    }
}

/// The `size, filename` a `DELETE ... RETURNING` or a lookup of the row being replaced gives, read
/// leniently (see [`lenient_filename`], [`lenient_size`]).
pub(crate) fn size_and_file(row: &rusqlite::Row<'_>) -> rusqlite::Result<(i64, Option<String>)> {
    Ok((lenient_size(row.get_ref(0)?), lenient_filename(row.get_ref(1)?)))
}

impl<'t> RowWriter<'t> {
    #[must_use]
    pub fn new(tx: &'t Connection, timeout: Duration) -> Self {
        Self { tx, timeout }
    }

    /// Inserts or overwrites `row`. An overwrite keeps the row's `id` (insertion order, which
    /// `__iter__` follows) but gets a new `store_seq` (store order, which eviction follows).
    /// Returns the replaced version, if there was one.
    pub fn upsert(&self, row: &NewRow<'_>) -> Result<(i64, Option<Removed>)> {
        let old = self.old_row(row.key)?;
        self.upsert_after(row, old)
    }

    /// The stored version of `key`, if any: its `size` and value file.
    pub fn old_row<'k>(&self, key: impl Into<Key<'k>>) -> Result<Option<(i64, Option<String>)>> {
        let key = key.into();
        self.tx
            .prepare_cached("SELECT size, filename FROM cache WHERE key_type = ?1 AND key = ?2")
            .and_then(|mut stmt| stmt.query_row((key.key_type(), key), size_and_file).optional())
            .map_err(|e| self.sqlite(e))
    }

    /// [`RowWriter::upsert`] when the caller already read the stored version (`old`) in this
    /// transaction, saving a statement on the hot path.
    pub fn upsert_after(&self, row: &NewRow<'_>, old: Option<(i64, Option<String>)>) -> Result<(i64, Option<Removed>)> {
        let filename = match row.value {
            Stored::File { name, .. } => Some(name),
            _ => None,
        };
        let seq: i64 = self
            .tx
            .prepare_cached(concat!(
                "INSERT INTO cache (key_type, key, mode, value, filename, size, store_time, expire_time, tag_type, tag,
                                    store_seq)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10,
                         (SELECT ",
                next_store_seq!("next_seq"),
                " FROM state WHERE only = 1))
                 ON CONFLICT (key_type, key) DO UPDATE SET
                     mode = excluded.mode, value = excluded.value, filename = excluded.filename,
                     size = excluded.size, store_time = excluded.store_time,
                     expire_time = excluded.expire_time, tag_type = excluded.tag_type, tag = excluded.tag,
                     store_seq = excluded.store_seq
                 RETURNING store_seq"
            ))
            .and_then(|mut stmt| {
                let (tag_type, tag) = match row.tag {
                    Some(Tag(tag)) => (tag.key_type(), Some(tag)),
                    None => (crate::schema::TAG_TYPE_NONE, None),
                };
                stmt.query_row(
                    rusqlite::params![
                        row.key.key_type(),
                        row.key,
                        row.mode,
                        row.value,
                        filename,
                        row.size,
                        row.store_time,
                        row.expire_time,
                        tag_type,
                        tag
                    ],
                    |r| r.get::<_, i64>(0),
                )
            })
            .map_err(|e| self.sqlite(e))?;
        // `state` only changes when the count or size does: an inline overwrite writes no extra page.
        let (count, size, replaced) = match old {
            Some((old_size, old_filename)) => (0, row.size - old_size, Some(Removed { filename: old_filename })),
            None => (1, row.size, None),
        };
        self.adjust_totals(count, size)?;
        Ok((seq, replaced))
    }

    /// Overwrites the live inline number in row `id` with `value`, as a new store (a new
    /// `store_seq`, `store_time` = `now`). `expire_time`, `size` and `filename` are kept, and
    /// `state` is not written (an inline number changes neither the count nor the size). The
    /// version comes from the same expression as [`RowWriter::upsert_after`], never from
    /// `state.next_seq` alone, which is only a floor. Fails if the row isn't there.
    pub fn update_number_in_place(&self, id: i64, mode: i64, value: Stored<'_>, now: f64) -> Result<()> {
        let changed = self
            .tx
            .prepare_cached(UPDATE_NUMBER_SQL)
            .and_then(|mut stmt| stmt.execute((mode, value, now, id)))
            .map_err(|e| self.sqlite(e))?;
        if changed == 1 { Ok(()) } else { Err(self.sqlite(rusqlite::Error::StatementChangedRows(changed))) }
    }

    /// Deletes `key`. Returns the removed version, or `None` if the key wasn't stored.
    pub fn delete_key<'k>(&self, key: impl Into<Key<'k>>) -> Result<Option<Removed>> {
        let key = key.into();
        self.raise_seq_floor()?;
        let removed = self
            .tx
            .prepare_cached("DELETE FROM cache WHERE key_type = ?1 AND key = ?2 RETURNING size, filename")
            .and_then(|mut stmt| stmt.query_row((key.key_type(), key), size_and_file).optional())
            .map_err(|e| self.sqlite(e))?;
        self.finish_delete(removed)
    }

    /// Deletes exactly one stored version, `(id, store_seq)`, and nothing newer. The D-013
    /// compare-and-delete: a reader that found a value file missing removes that version only, so
    /// it can never delete a row a writer has just replaced.
    pub fn delete_version(&self, id: i64, store_seq: i64) -> Result<Option<Removed>> {
        self.raise_seq_floor()?;
        let removed = self
            .tx
            .prepare_cached("DELETE FROM cache WHERE id = ?1 AND store_seq = ?2 RETURNING size, filename")
            .and_then(|mut stmt| stmt.query_row((id, store_seq), size_and_file).optional())
            .map_err(|e| self.sqlite(e))?;
        self.finish_delete(removed)
    }

    /// Deletes the row `id` if it still has a column of the wrong type (`WRONG_TYPE`): for
    /// `check(fix=True)`. By `id` alone, since its `store_seq` may be the damaged column, and asked
    /// again here, inside the delete: an overwrite keeps a row's `id`, so one that came between the
    /// check's look and this write has made the row a healthy one, which must stay.
    pub fn delete_damaged(&self, id: i64) -> Result<Option<Removed>> {
        self.raise_seq_floor()?;
        let removed = self
            .tx
            .prepare_cached(&format!("DELETE FROM cache WHERE id = ?1 AND {WRONG_TYPE} RETURNING size, filename"))
            .and_then(|mut stmt| stmt.query_row([id], size_and_file).optional())
            .map_err(|e| self.sqlite(e))?;
        self.finish_delete(removed)
    }

    /// Deletes up to `limit` rows that expired *before* `now`, earliest expiry first.
    ///
    /// Strictly before: a row expiring exactly at `now` already reads as a miss (`expire_time > now`
    /// is false) but isn't swept yet. That's what fits diskcache's pinned behavior: `set(expire=0)`
    /// leaves a row that `len` still counts, even though culling runs after the insert.
    pub fn delete_expired(&self, now: f64, limit: i64) -> Result<RemovedBatch> {
        self.delete_batch(
            "DELETE FROM cache WHERE id IN (
                 SELECT id FROM cache WHERE expire_time IS NOT NULL AND expire_time < ?1
                 ORDER BY expire_time LIMIT ?2)
             RETURNING size, filename",
            (now, limit),
        )
    }

    /// Deletes up to `limit` rows in store order (least recently stored first), the eviction policy.
    pub fn delete_oldest(&self, limit: i64) -> Result<RemovedBatch> {
        self.delete_batch(
            "DELETE FROM cache WHERE id IN (SELECT id FROM cache ORDER BY store_seq LIMIT ?1) RETURNING size, filename",
            [limit],
        )
    }

    /// Sets the expiry of an unexpired `key` without counting as a store (`store_seq` is unchanged),
    /// as `touch` does. Returns whether the key was present and unexpired.
    pub fn set_expire_time<'k>(&self, key: impl Into<Key<'k>>, now: f64, expire_time: Option<f64>) -> Result<bool> {
        let key = key.into();
        self.tx
            .prepare_cached(
                "UPDATE cache SET expire_time = ?3
                 WHERE key_type = ?1 AND key = ?2 AND (expire_time IS NULL OR expire_time > ?4)",
            )
            .and_then(|mut stmt| stmt.execute((key.key_type(), key, expire_time, now)))
            .map(|changed| changed > 0)
            .map_err(|e| self.sqlite(e))
    }

    /// Fixes up `state` after the caller deleted `count` rows of `size` bytes itself in this
    /// transaction (maintenance chunks, which delete with their own bounded statements).
    pub fn adjust_totals_after_delete(&self, count: i64, size: i64) -> Result<()> {
        self.adjust_totals(-count, -size)
    }

    /// Raises `state.next_seq` past every `store_seq` in the table. Called before any delete, so a
    /// deleted row's number is never handed out again. Touches the `state` page the delete's count
    /// change writes anyway.
    pub fn raise_seq_floor(&self) -> Result<()> {
        self.tx
            .prepare_cached(concat!(
                "UPDATE state SET next_seq = MAX(next_seq, ",
                max_store_seq!(),
                " + 1) WHERE only = 1"
            ))
            .and_then(|mut stmt| stmt.execute([]))
            .map(|_| ())
            .map_err(|e| self.sqlite(e))
    }

    fn delete_batch(&self, sql: &str, params: impl rusqlite::Params) -> Result<RemovedBatch> {
        self.raise_seq_floor()?;
        let mut freed = 0;
        let rows = self
            .tx
            .prepare_cached(sql)
            .and_then(|mut stmt| stmt.query_map(params, size_and_file)?.collect::<rusqlite::Result<Vec<_>>>())
            .map_err(|e| self.sqlite(e))?
            .into_iter()
            .map(|(row_size, filename)| {
                freed += row_size;
                Removed { filename }
            })
            .collect::<Vec<_>>();
        let count = i64::try_from(rows.len()).unwrap_or(i64::MAX);
        self.adjust_totals(-count, -freed)?;
        Ok(RemovedBatch { rows, freed })
    }

    fn finish_delete(&self, removed: Option<(i64, Option<String>)>) -> Result<Option<Removed>> {
        match removed {
            Some((size, filename)) => {
                self.adjust_totals(-1, -size)?;
                Ok(Some(Removed { filename }))
            }
            None => Ok(None),
        }
    }

    fn adjust_totals(&self, count: i64, size: i64) -> Result<()> {
        if count == 0 && size == 0 {
            return Ok(());
        }
        self.tx
            .prepare_cached("UPDATE state SET count = count + ?1, size = size + ?2 WHERE only = 1")
            .and_then(|mut stmt| stmt.execute((count, size)))
            .map(|_| ())
            .map_err(|e| self.sqlite(e))
    }

    fn sqlite(&self, error: rusqlite::Error) -> Error {
        Error::from_sqlite(error, self.timeout)
    }
}

#[cfg(test)]
mod tests {
    use rusqlite::{Connection, TransactionBehavior};

    use super::*;
    use crate::open::{self, Requested};
    use crate::testutil::TempDir;

    const T: Duration = Duration::from_secs(5);

    fn new_db(tmp: &TempDir) -> Connection {
        open::ensure_directory(tmp.path()).unwrap();
        let mut conn = open::connect(tmp.path(), T).unwrap();
        open::prepare(&mut conn, Requested::default(), open::Role::Plain, T).unwrap();
        conn
    }

    /// What each [`Stored`] binds as is on-disk format.
    #[test]
    fn stored_values_bind_as_their_storage_class() {
        let conn = crate::sqlite::open_in_memory().unwrap();
        let bound = |value: Stored<'_>| -> (String, String) {
            conn.query_row("SELECT typeof(?1), quote(?1)", [value], |row| Ok((row.get(0)?, row.get(1)?))).unwrap()
        };
        let cases = [
            (Stored::Blob(b""), "blob", "X''"),
            (Stored::Blob(b"a\0\xff"), "blob", "X'6100FF'"),
            (Stored::Int(i64::MIN), "integer", "-9223372036854775808"),
            (Stored::Int(1), "integer", "1"),
            (Stored::Real(1.0), "real", "1.0"),
            (Stored::File { name: "aa/x.val", length: None }, "null", "NULL"),
            (Stored::File { name: "aa/x.val", length: Some(7) }, "integer", "7"),
        ];
        for (value, class, text) in cases {
            assert_eq!(bound(value), (class.to_owned(), text.to_owned()), "{value:?}");
        }
    }

    fn write<R>(conn: &mut Connection, f: impl FnOnce(&RowWriter<'_>) -> R) -> R {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).unwrap();
        let result = f(&RowWriter::new(&tx, T));
        tx.commit().unwrap();
        result
    }

    fn row<'a>(key: &'a str, value: &'a [u8]) -> NewRow<'a> {
        let key = Key::Str(key);
        NewRow {
            key,
            mode: 2,
            value: Stored::Blob(value),
            size: i64::try_from(value.len()).unwrap(),
            store_time: 1.0,
            expire_time: None,
            tag: None,
        }
    }

    fn totals(conn: &Connection) -> (i64, i64) {
        conn.query_row("SELECT count, size FROM state", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap()
    }

    fn actual(conn: &Connection) -> (i64, i64) {
        conn.query_row("SELECT COUNT(*), COALESCE(SUM(size), 0) FROM cache", [], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
    }

    #[test]
    fn overwrite_keeps_id_and_takes_a_new_seq() {
        let tmp = TempDir::new("rows-overwrite");
        let mut conn = new_db(&tmp);
        let (first, replaced) = write(&mut conn, |w| w.upsert(&row("a", b"one")).unwrap());
        assert_eq!(replaced, None);
        let id: i64 = conn.query_row("SELECT id FROM cache WHERE key = 'a'", [], |r| r.get(0)).unwrap();
        let (second, replaced) = write(&mut conn, |w| w.upsert(&row("a", b"three")).unwrap());
        assert_eq!(replaced, Some(Removed { filename: None }));
        assert!(second > first);
        let (id_after, seq): (i64, i64) = conn
            .query_row("SELECT id, store_seq FROM cache WHERE key = 'a'", [], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap();
        assert_eq!((id_after, seq), (id, second));
        assert_eq!(totals(&conn), (1, 5));
    }

    #[test]
    fn seq_and_id_never_repeat_after_the_newest_row_is_deleted() {
        let tmp = TempDir::new("rows-monotonic");
        let mut conn = new_db(&tmp);
        write(&mut conn, |w| w.upsert(&row("a", b"1")).unwrap());
        let (b_seq, _) = write(&mut conn, |w| w.upsert(&row("b", b"2")).unwrap());
        let b_id: i64 = conn.query_row("SELECT id FROM cache WHERE key = 'b'", [], |r| r.get(0)).unwrap();
        write(&mut conn, |w| w.delete_key("b").unwrap());
        let (c_seq, _) = write(&mut conn, |w| w.upsert(&row("c", b"3")).unwrap());
        let c_id: i64 = conn.query_row("SELECT id FROM cache WHERE key = 'c'", [], |r| r.get(0)).unwrap();
        assert!(c_seq > b_seq, "store_seq reused: {c_seq} <= {b_seq}");
        assert!(c_id > b_id, "id reused: {c_id} <= {b_id}");
    }

    #[test]
    fn delete_version_only_removes_that_exact_version() {
        let tmp = TempDir::new("rows-cad");
        let mut conn = new_db(&tmp);
        let (old_seq, _) = write(&mut conn, |w| w.upsert(&row("k", b"old")).unwrap());
        let id: i64 = conn.query_row("SELECT id FROM cache WHERE key = 'k'", [], |r| r.get(0)).unwrap();
        write(&mut conn, |w| w.upsert(&row("k", b"new")).unwrap());
        // A reader still holding the old version must not delete the new one.
        assert_eq!(write(&mut conn, |w| w.delete_version(id, old_seq).unwrap()), None);
        assert_eq!(totals(&conn), (1, 3));
        let new_seq: i64 = conn.query_row("SELECT store_seq FROM cache WHERE key = 'k'", [], |r| r.get(0)).unwrap();
        assert!(write(&mut conn, |w| w.delete_version(id, new_seq).unwrap()).is_some());
        assert_eq!(totals(&conn), (0, 0));
    }

    #[test]
    fn file_rows_store_null_value_and_report_their_file_on_removal() {
        let tmp = TempDir::new("rows-file");
        let mut conn = new_db(&tmp);
        let file_row = NewRow {
            value: Stored::File { name: "aa/x.val", length: None },
            size: 100_000,
            tag: None,
            ..row("big", b"")
        };
        write(&mut conn, |w| w.upsert(&file_row).unwrap());
        let is_null: bool =
            conn.query_row("SELECT value IS NULL FROM cache WHERE key = 'big'", [], |r| r.get(0)).unwrap();
        assert!(is_null);
        let (_, replaced) = write(&mut conn, |w| w.upsert(&row("big", b"small now")).unwrap());
        assert_eq!(replaced, Some(Removed { filename: Some("aa/x.val".into()) }));
        assert_eq!(totals(&conn), (1, 9));
    }

    #[test]
    fn totals_match_the_table_after_random_operations() {
        // A small deterministic generator, so the test needs no extra crate and reproduces exactly.
        let mut state: u64 = 0x9E37_79B9_7F4A_7C15;
        let mut next = move |bound: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % bound
        };
        let tmp = TempDir::new("rows-property");
        let mut conn = new_db(&tmp);
        let keys: Vec<String> = (0..40).map(|i| format!("k{i}")).collect();
        let payload = vec![7u8; 4_096];
        for _ in 0..3_000 {
            let key = &keys[usize::try_from(next(40)).unwrap()];
            let len = usize::try_from(next(4_096)).unwrap();
            match next(10) {
                0..=5 => write(&mut conn, |w| w.upsert(&row(key, &payload[..len])).map(|_| ()).unwrap()),
                6 => {
                    let file_row = NewRow {
                        value: Stored::File { name: "aa/f.val", length: None },
                        size: 70_000,
                        tag: None,
                        ..row(key, b"")
                    };
                    write(&mut conn, |w| w.upsert(&file_row).map(|_| ()).unwrap());
                }
                7 | 8 => write(&mut conn, |w| w.delete_key(key).map(|_| ()).unwrap()),
                _ => {
                    let version: Option<(i64, i64)> = conn
                        .query_row("SELECT id, store_seq FROM cache WHERE key = ?1", [key], |r| {
                            Ok((r.get(0)?, r.get(1)?))
                        })
                        .optional()
                        .unwrap();
                    if let Some((id, seq)) = version {
                        // Half the time the version is stale and must not match.
                        let seq = if next(2) == 0 { seq } else { seq - 1 };
                        write(&mut conn, |w| w.delete_version(id, seq).map(|_| ()).unwrap());
                    }
                }
            }
        }
        assert_eq!(totals(&conn), actual(&conn));
    }

    /// Plan 32, D1. `filename` is read through `lenient_filename` everywhere: a typed read of an
    /// optional text column turns one damaged row into an error on every call that reaches it.
    /// No other column in the schema is optional text read back as a `String`, so the typed forms
    /// are banned outright.
    #[test]
    fn no_column_is_read_as_typed_optional_text() {
        fn scan(dir: &std::path::Path, banned: &[String], found: &mut Vec<String>) {
            for entry in std::fs::read_dir(dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    scan(&path, banned, found);
                } else if path.extension().is_some_and(|e| e == "rs") {
                    let text = std::fs::read_to_string(&path).unwrap();
                    for (n, line) in text.lines().enumerate() {
                        if banned.iter().any(|b| line.contains(b.as_str())) && !line.trim_start().starts_with("//") {
                            found.push(format!("{}:{}", path.display(), n + 1));
                        }
                    }
                }
            }
        }
        // Spelled in pieces, so this file passes its own scan.
        let optional_text = ["Option<", "String>"].concat();
        let banned = [
            format!("get::<_, {optional_text}>"),
            format!("{optional_text} = row.get"),
            format!("{optional_text} = r.get"),
        ];
        let mut found = Vec::new();
        scan(&std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src"), &banned, &mut found);
        assert!(found.is_empty(), "a typed read of an optional text column (use rows::lenient_filename): {found:?}");
    }

    #[test]
    fn the_lenient_readers_take_any_type() {
        use rusqlite::types::ValueRef;
        assert_eq!(lenient_filename(ValueRef::Null), None);
        assert_eq!(lenient_filename(ValueRef::Text(b"ab/cd.val")), Some("ab/cd.val".to_owned()));
        for damaged in
            [ValueRef::Blob(b"ab/cd.val"), ValueRef::Integer(7), ValueRef::Real(1.5), ValueRef::Text(b"\xff\xfe")]
        {
            assert_eq!(lenient_filename(damaged), Some(NOT_A_NAME.to_owned()), "{damaged:?}");
        }
        assert!(
            crate::spill::value_path(std::path::Path::new("/cache"), NOT_A_NAME).is_none(),
            "it must never be a path"
        );
        assert_eq!((lenient_size(ValueRef::Integer(9)), file_size(ValueRef::Integer(9))), (9, 9));
        for damaged in [ValueRef::Null, ValueRef::Text(b"9"), ValueRef::Real(9.0), ValueRef::Blob(b"9")] {
            assert_eq!(lenient_size(damaged), 0, "{damaged:?}: nothing for the totals");
            assert_eq!(file_size(damaged), -1, "{damaged:?}: a size no file has");
        }
        // An integer no size can be: negated or summed, it would overflow the totals.
        assert_eq!(lenient_size(ValueRef::Integer(MAX_SIZE)), MAX_SIZE);
        for damaged in [-1, i64::MIN, -i64::MAX, MAX_SIZE + 1, i64::MAX] {
            assert_eq!(lenient_size(ValueRef::Integer(damaged)), 0, "{damaged}");
        }
    }

    /// Every `store_seq` in the table that is an integer, in order.
    fn sound_seqs(conn: &Connection) -> Vec<i64> {
        let mut stmt =
            conn.prepare("SELECT store_seq FROM cache WHERE typeof(store_seq) = 'integer' ORDER BY store_seq").unwrap();
        stmt.query_map([], |r| r.get(0)).unwrap().collect::<rusqlite::Result<_>>().unwrap()
    }

    /// Plan 32, step 8: one row with a damaged `store_seq` no longer decides every later number.
    /// Text and BLOBs sort above every number, so `MAX(store_seq) + 1` was 1 for each write after
    /// it; a large REAL or `i64::MAX` made it a REAL, which the statement's own `RETURNING` then
    /// failed to read.
    #[test]
    fn a_damaged_store_seq_is_left_out_of_the_next_number() {
        for damage in
            ["'abc'", "x'0102'", "1e300", "9223372036854775807", "9223372036854775808.0", "4611686018427387904"]
        {
            let tmp = TempDir::new("rows-damaged-seq");
            let mut conn = new_db(&tmp);
            for key in ["a", "b", "c"] {
                write(&mut conn, |w| w.upsert(&row(key, b"1")).unwrap());
            }
            conn.execute(&format!("UPDATE cache SET store_seq = {damage} WHERE key = 'b'"), []).unwrap();
            let highest = *sound_seqs(&conn).iter().filter(|seq| **seq < SEQ_CEILING).max().unwrap();

            // New rows, an overwrite and a number updated in place each take a number of their own.
            let (d, _) = write(&mut conn, |w| w.upsert(&row("d", b"1")).unwrap());
            let (e, _) = write(&mut conn, |w| w.upsert(&row("e", b"1")).unwrap());
            let (a, _) = write(&mut conn, |w| w.upsert(&row("a", b"2")).unwrap());
            assert!(highest < d && d < e && e < a, "{damage}: {highest}, then {d}, {e}, {a}");
            let id: i64 = conn.query_row("SELECT id FROM cache WHERE key = 'd'", [], |r| r.get(0)).unwrap();
            conn.execute(UPDATE_NUMBER_SQL, (6, 7, 1.0, id)).unwrap();
            let in_place: i64 =
                conn.query_row("SELECT store_seq FROM cache WHERE id = ?1", [id], |r| r.get(0)).unwrap();
            assert!(in_place > a, "{damage}: the in-place update took {in_place} after {a}");

            // A delete raises the floor to an integer past them all, and the next write is above it.
            write(&mut conn, |w| w.delete_key("e").unwrap());
            let floor: i64 = conn.query_row("SELECT next_seq FROM state", [], |r| r.get(0)).unwrap();
            assert!(floor > in_place, "{damage}: the floor is {floor} after {in_place}");
            let (f, _) = write(&mut conn, |w| w.upsert(&row("f", b"1")).unwrap());
            assert!(f >= floor, "{damage}: {f} is under the floor {floor}");
        }
    }

    /// A REAL inside the integer range counts as the integer below it, so the next number is above it.
    #[test]
    fn a_fractional_store_seq_still_bounds_the_next_number() {
        let tmp = TempDir::new("rows-fractional-seq");
        let mut conn = new_db(&tmp);
        write(&mut conn, |w| w.upsert(&row("a", b"1")).unwrap());
        conn.execute("UPDATE cache SET store_seq = 1500.5 WHERE key = 'a'", []).unwrap();
        let (b, _) = write(&mut conn, |w| w.upsert(&row("b", b"1")).unwrap());
        assert_eq!(b, 1501);
    }

    /// The ceiling is never handed out: a number there is left out of the next maximum, so every
    /// write after it would take the same one. The write fails instead, on the column's NOT NULL.
    #[test]
    fn a_store_seq_or_floor_at_the_ceiling_fails_the_write_rather_than_repeat() {
        let top = SEQ_CEILING - 1;
        for damage in [
            format!("UPDATE cache SET store_seq = {top} WHERE key = 'a'"),
            format!("UPDATE state SET next_seq = {SEQ_CEILING}"),
            "UPDATE state SET next_seq = 9223372036854775807".to_owned(),
            "UPDATE state SET next_seq = 'abc'".to_owned(),
            // A REAL below the ceiling came through the scalar MAX as itself, and the in-place
            // update, which reads nothing back, stored it in the row (Gemini's review, M3).
            "UPDATE state SET next_seq = 1500.5".to_owned(),
            "UPDATE state SET next_seq = 1e300".to_owned(),
            "UPDATE state SET next_seq = x'00'".to_owned(),
        ] {
            let tmp = TempDir::new("rows-seq-ceiling");
            let mut conn = new_db(&tmp);
            write(&mut conn, |w| w.upsert(&row("a", b"1")).unwrap());
            let (b, _) = write(&mut conn, |w| w.upsert(&row("b", b"1")).unwrap());
            conn.execute(&damage, []).unwrap();
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate).unwrap();
            let refused = RowWriter::new(&tx, T).upsert(&row("c", b"1"));
            assert!(refused.is_err(), "{damage}: a write took {refused:?}");
            let id: i64 = tx.query_row("SELECT id FROM cache WHERE key = 'b'", [], |r| r.get(0)).unwrap();
            assert!(tx.execute(UPDATE_NUMBER_SQL, (6, 7, 1.0, id)).is_err(), "{damage}: an in-place update ran");
            drop(tx);
            let unchanged: i64 =
                conn.query_row("SELECT store_seq FROM cache WHERE key = 'b'", [], |r| r.get(0)).unwrap();
            assert_eq!(unchanged, b, "{damage}");
        }
    }

    /// The range keeps the lookup to one seek on the `store_seq` index: its cost doesn't grow with
    /// the table, nor with how many damaged rows sort above the sound ones. Counted in VM steps,
    /// which unlike a time can't flake.
    #[test]
    fn the_largest_sound_store_seq_is_one_index_seek() {
        fn steps(conn: &Connection) -> i32 {
            let mut stmt = conn.prepare(concat!("SELECT ", max_store_seq!())).unwrap();
            let _: i64 = stmt.query_row([], |r| r.get(0)).unwrap();
            stmt.get_status(rusqlite::StatementStatus::VmStep)
        }
        let tmp = TempDir::new("rows-seq-seek");
        let mut conn = new_db(&tmp);
        write(&mut conn, |w| w.upsert(&row("first", b"1")).unwrap());
        let small = steps(&conn);
        write(&mut conn, |w| {
            for n in 0..3000 {
                w.upsert(&row(&format!("k{n}"), b"1")).unwrap();
            }
        });
        conn.execute("UPDATE cache SET store_seq = 'damaged' || id WHERE id % 3 = 0", []).unwrap();
        let plan: Vec<String> = conn
            .prepare(concat!("EXPLAIN QUERY PLAN SELECT ", max_store_seq!()))
            .unwrap()
            .query_map([], |r| r.get(3))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert!(
            plan.iter().any(|line| line.contains("USING COVERING INDEX cache_store_seq (store_seq<?)")),
            "{plan:?}"
        );
        assert_eq!(steps(&conn), small, "the lookup's cost grew with the table");
    }
}
