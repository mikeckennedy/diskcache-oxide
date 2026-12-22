//! `check(fix)`: the database and the value files against each other (plan 24, release 2).
//!
//! Chunked and mostly lock-free, in the style of `clear()` (D-011): no step holds the write lock
//! across a scan, so writers aren't stalled. The long single steps are `PRAGMA integrity_check`,
//! the two reads that visit every row (step 0 on a cache with nothing damaged, and the totals),
//! which hold a connection and a gate level for one pass over the table, and, with `fix`, `VACUUM`.
//!
//! 0. **Column types:** a row whose `mode`, `size`, `store_seq`, `expire_time` or `filename` holds a
//!    value of the wrong SQLite type (a damaged page, or a hand that edited the file), or which
//!    says it is a compressed value (modes 9 to 13) but has no `filename` or no length in `value`, is reported,
//!    and with `fix` removed, before anything below reads those columns as the types the schema
//!    gives them. The later steps leave such rows out, so they neither raise nor loop on one.
//!    Then **keys and tags** (plan 40): a row whose `key_type` or `tag_type` isn't one this format
//!    has, or whose key or tag doesn't parse, is reported and with `fix` removed. Format 3 never
//!    gains a key encoding, so such a row is damage and never a newer release's work. Until it goes,
//!    a listing that reaches it raises `CorruptKey`. Read from the table, not from an index: a bad
//!    page changes one copy, and the table's is the one a listing decodes. A shard of a fanout also
//!    reports a key that hashes to another shard, where no lookup will ever find it.
//!
//!    Before either, with `fix`: if `integrity_check` said anything, `REINDEX`, in one write
//!    transaction. A table and an index that disagree make the deletes below fail with
//!    `SQLITE_CORRUPT_INDEX`; rebuilt from the table, they agree again. It can fail (damage that
//!    left two rows with one key breaks the unique index), which is reported, and the rest of the
//!    check then only reports: a delete through indexes known to be wrong can take a healthy row's
//!    entry with it, and step 2 asks an index which files are named.
//! 1. **Rows against files:** page through the spilled rows by `id`; stat each file with nothing
//!    held. A missing file, a file of the wrong size (a crash cut it short: nothing is fsynced, and
//!    the read path already treats it as missing), or a name that isn't one `spill` writes is
//!    reported if its row is still that version, and with `fix` removed by the D-013
//!    compare-and-delete, which keeps `state` right and does nothing if the row changed. Never
//!    "corrected": that would serve the cut-short bytes as the value.
//! 2. **Files against rows:** every file in the value directories older than
//!    [`spill::TMP_MIN_AGE`] that no row names is reported, and with `fix` removed (regular files
//!    and links only, never a directory). A younger one may be a live writer's: its `.tmp` while it
//!    waits for the lock, or a renamed `.val` between a busy COMMIT and the retry. Unknown files in
//!    the store directory itself are reported (by the same age), never removed; the database's own
//!    files (`diskcache-oxide.sqlite*`) are never reported or touched.
//! 3. **Empty value directories** aren't reported (they're normal on an open cache, D-042); with
//!    `fix` they're swept.
//! 4. **Totals** against the rows, in one read; on a mismatch, with `fix`, recomputed in one short
//!    write.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use rusqlite::OptionalExtension;
use rusqlite::types::ValueRef;

use crate::key::{Key, OwnedKey};
use crate::ops::Version;
use crate::schema::{DB_FILENAME, KEY_TYPE_STR, KEY_TYPE_TYPED, TAG_TYPE_NONE};
use crate::spill;
use crate::store::Store;
use crate::{Error, Result};

/// How long `check` waits for a store's queued unlinks before it reports a file no row names (plan
/// 37): the deleter's one unlink in hand, on a volume that stalls.
const CHECK_DELETES_WAIT: std::time::Duration = std::time::Duration::from_secs(3);

/// Rows per page when walking the spilled rows.
const PAGE: i64 = 512;

/// One thing `check()` found, and whether `fix` repaired it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Finding {
    /// A line of `PRAGMA integrity_check` other than `ok`.
    Integrity(String),
    MissingFile {
        path: PathBuf,
        fixed: bool,
    },
    WrongSize {
        path: PathBuf,
        expected: i64,
        actual: u64,
        fixed: bool,
    },
    /// A row whose `filename` isn't one `spill` writes (a damaged row): never made into a path.
    BadFilename {
        name: String,
        fixed: bool,
    },
    /// A row with a column of the wrong SQLite type (a damaged row): `column` holds a `found`
    /// (`typeof()`'s word for it) where the schema stores something else.
    BadColumn {
        id: i64,
        column: &'static str,
        found: String,
        fixed: bool,
    },
    /// A row whose key or tag (`column`) can't be read: a type code this format doesn't have, or
    /// bytes that don't parse. `reason` says which.
    BadKey {
        id: i64,
        column: &'static str,
        reason: String,
        fixed: bool,
    },
    /// A row in a shard of a fanout whose key hashes to another shard: no lookup finds it.
    WrongShard {
        id: i64,
        fixed: bool,
    },
    /// With `fix`, after `integrity_check` found something: the indexes were rebuilt from the
    /// table, or `error` says why they couldn't be.
    Reindex {
        error: Option<String>,
    },
    UnknownFile {
        path: PathBuf,
        fixed: bool,
    },
    Count {
        stored: i64,
        actual: i64,
        fixed: bool,
    },
    Size {
        stored: i64,
        actual: i64,
        fixed: bool,
    },
    /// A column of the one `state` row that doesn't hold what the schema stores there (damage):
    /// `count`, `size` or `next_seq`, holding a `found` (`typeof()`'s word for it, or
    /// `rows::SEQ_OUT_OF_RANGE`). With `fix`, the totals are recounted and the next sequence number
    /// is set past every row's.
    BadState {
        column: &'static str,
        found: String,
        fixed: bool,
    },
}

impl Store {
    /// Checks this store's database and value files against each other; with `fix`, repairs what it
    /// can and `VACUUM`s. Every wait is bounded by `timeout`. Findings are added to `found`, merged
    /// with what's there (a retried check passes the same list, so what an earlier round fixed stays
    /// reported, once), and kept even when a later step fails. Refused inside this thread's own held
    /// transaction (its rows aren't final), and with `fix` inside any (its writes would be another
    /// cache's transaction's to commit, and `VACUUM` can't run in one).
    ///
    /// # Errors
    ///
    /// [`Error::InsideTransaction`] as above; otherwise the reads' and writes' errors (a `Timeout`
    /// among them).
    pub fn check(&self, fix: bool, timeout: Duration, found: &mut Vec<Finding>) -> Result<()> {
        self.check_owning(fix, timeout, found, None)
    }

    /// [`Store::check`] for one shard of a fanout: `owns` says whether a key hashes to this shard,
    /// and a row whose key doesn't is reported, and with `fix` removed.
    ///
    /// # Errors
    ///
    /// As [`Store::check`].
    pub fn check_shard(
        &self,
        fix: bool,
        timeout: Duration,
        found: &mut Vec<Finding>,
        owns: &(dyn Fn(Key<'_>) -> bool + Sync),
    ) -> Result<()> {
        self.check_owning(fix, timeout, found, Some(owns))
    }

    fn check_owning(
        &self,
        fix: bool,
        timeout: Duration,
        found: &mut Vec<Finding>,
        owns: Option<&(dyn Fn(Key<'_>) -> bool + Sync)>,
    ) -> Result<()> {
        if self.held_by_this_thread() {
            return Err(Error::InsideTransaction("check() can't run inside this thread's transaction on the cache"));
        }
        if fix && crate::gate::GATE.own_depth() > 0 {
            return Err(Error::InsideTransaction(
                "check(fix=True) can't run inside a transaction on another cache: its repairs would be that \
                 transaction's to commit, and VACUUM can't run in one",
            ));
        }
        let mut sound = true;
        for line in self.read(timeout, |conn| {
            let mut stmt = conn.prepare("PRAGMA integrity_check").map_err(|e| Error::from_sqlite(e, timeout))?;
            stmt.query_map([], |r| r.get::<_, String>(0))
                .and_then(Iterator::collect::<rusqlite::Result<Vec<String>>>)
                .map_err(|e| Error::from_sqlite(e, timeout))
        })? {
            if line != "ok" {
                sound = false;
                merge(found, Finding::Integrity(line));
            }
        }
        // From here `fix` is off if the indexes couldn't be made to agree with the table.
        let fix = fix && (sound || self.reindex(timeout, found)?);
        self.check_column_types(fix, timeout, found)?;
        self.check_keys(fix, timeout, found, owns)?;
        self.check_rows(fix, timeout, found)?;
        self.check_files(fix, timeout, found)?;
        if fix {
            let deadline = crate::lockwait::deadline_after(Instant::now(), timeout);
            spill::sweep(self.directory(), deadline, spill::SWEEP_MIN_AGE, spill::sweep_start());
        }
        self.check_totals(fix, timeout, found)?;
        if fix {
            self.vacuum(timeout)?;
        }
        Ok(())
    }

    /// Step 0: rows with a column of the wrong type. A scan of the table, a page at a time by `id`
    /// (the rowid, which can't hold another type), reading only `typeof()` of each column, so
    /// nothing here can fail on what it finds. With `fix` the row goes, by `id` alone: its
    /// `store_seq` may be the damaged column.
    fn check_column_types(&self, fix: bool, timeout: Duration, found: &mut Vec<Finding>) -> Result<()> {
        const COLUMNS: [(&str, &[&str]); 6] = [
            ("mode", &["integer"]),
            ("size", &["integer"]),
            ("store_seq", &["integer"]),
            ("expire_time", &["real", "integer", "null"]),
            ("filename", &["text", "null"]),
            // Any type for most modes; a compressed value's row (modes 9 to 13) keeps its length here.
            ("value", &["ok"]),
        ];
        let mut after = 0_i64;
        loop {
            let rows: Vec<(i64, [String; 6])> = self.read(timeout, |conn| {
                conn.prepare_cached(&format!(
                    "SELECT id, typeof(mode),
                            CASE WHEN typeof(size) = 'integer' AND (size < 0 OR size > {})
                                 THEN '{}' ELSE typeof(size) END,
                            CASE WHEN typeof(store_seq) = 'integer' AND store_seq >= 4611686018427387903
                                 THEN '{}' ELSE typeof(store_seq) END,
                            typeof(expire_time),
                            CASE WHEN mode BETWEEN 9 AND 13 AND filename IS NULL THEN '{}' ELSE typeof(filename) END,
                            CASE WHEN mode NOT BETWEEN 9 AND 13 THEN 'ok'
                                 WHEN typeof(value) != 'integer' THEN typeof(value)
                                 WHEN value < 0 THEN '{}' ELSE 'ok' END
                     FROM cache WHERE id > ?1 AND {} ORDER BY id LIMIT ?2",
                    crate::rows::MAX_SIZE,
                    crate::rows::SIZE_OUT_OF_RANGE,
                    crate::rows::SEQ_OUT_OF_RANGE,
                    crate::rows::FRAME_WITHOUT_FILE,
                    crate::rows::LENGTH_NEGATIVE,
                    crate::rows::WRONG_TYPE
                ))
                .and_then(|mut stmt| {
                    stmt.query_map((after, PAGE), |r| {
                        Ok((r.get(0)?, [r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?]))
                    })?
                    .collect()
                })
                .map_err(|e| Error::from_sqlite(e, timeout))
            })?;
            let Some((last, _)) = rows.last() else { return Ok(()) };
            after = *last;
            for (id, kinds) in rows {
                let fixed = fix
                    && self.write_files(timeout, crate::store::LockPriority::Normal, |writer, _| {
                        let removed = writer.delete_damaged(id)?;
                        Ok(crate::store::Changed::removing(removed.is_some(), removed))
                    })?;
                if fix && !fixed {
                    // Deleted or overwritten since the page was read: no longer a damaged row.
                    continue;
                }
                for ((column, allowed), kind) in COLUMNS.into_iter().zip(kinds) {
                    if !allowed.contains(&kind.as_str()) {
                        merge(found, Finding::BadColumn { id, column, found: kind, fixed });
                    }
                }
            }
        }
    }

    /// Rebuilds every index from the table, in one write transaction that holds the write lock for
    /// as long as it takes, and says whether they now agree with it. SQLite's refusal of the data
    /// (two rows now share a key, or the table itself can't be read) is a finding and `false`;
    /// anything else (a `Timeout`, a failing disk, no memory) ends the check.
    fn reindex(&self, timeout: Duration, found: &mut Vec<Finding>) -> Result<bool> {
        use rusqlite::ErrorCode::{ConstraintViolation, DatabaseCorrupt, NotADatabase};
        let rebuilt =
            self.write(timeout, |_, conn| conn.execute_batch("REINDEX").map_err(|e| Error::from_sqlite(e, timeout)));
        match rebuilt {
            Ok(()) => {
                merge(found, Finding::Reindex { error: None });
                Ok(true)
            }
            Err(Error::Sqlite(refused))
                if matches!(
                    refused.sqlite_error_code(),
                    Some(ConstraintViolation | DatabaseCorrupt | NotADatabase)
                ) =>
            {
                merge(found, Finding::Reindex { error: Some(refused.to_string()) });
                Ok(false)
            }
            Err(other) => Err(other),
        }
    }

    /// Keys and tags: a scan of the table a page at a time by `id`, every column read as whatever
    /// SQLite holds there, so nothing here can fail on what it finds. With `fix` the row goes by its
    /// version, so one overwritten since the page was read stays.
    fn check_keys(
        &self,
        fix: bool,
        timeout: Duration,
        found: &mut Vec<Finding>,
        owns: Option<&(dyn Fn(Key<'_>) -> bool + Sync)>,
    ) -> Result<()> {
        let sqlite = |e| Error::from_sqlite(e, timeout);
        let mut after = i64::MIN;
        loop {
            let (reached, bad): (i64, Vec<(Version, Finding)>) = self.read(timeout, |conn| {
                let mut stmt = conn.prepare_cached(CHECK_KEYS_SQL).map_err(sqlite)?;
                let mut rows = stmt.query((after, PAGE)).map_err(sqlite)?;
                let (mut reached, mut bad) = (after, Vec::new());
                while let Some(row) = rows.next().map_err(sqlite)? {
                    let id: i64 = row.get(0).map_err(sqlite)?;
                    // The highest, not the last: SQLite seeks to the cursor and doesn't recheck it
                    // on each row, so a page with a damaged rowid can end on a lower one.
                    reached = reached.max(id);
                    // A `store_seq` of another type is step 0's row.
                    let ValueRef::Integer(store_seq) = row.get_ref(1).map_err(sqlite)? else { continue };
                    let key = stored_key("key", row.get_ref(2).map_err(sqlite)?, row.get_ref(3).map_err(sqlite)?);
                    let problem = match key {
                        Err(reason) => Some(Finding::BadKey { id, column: "key", reason, fixed: false }),
                        Ok(key) if owns.is_some_and(|owns| !owns(key.as_key())) => {
                            Some(Finding::WrongShard { id, fixed: false })
                        }
                        Ok(_) => stored_tag(row.get_ref(4).map_err(sqlite)?, row.get_ref(5).map_err(sqlite)?)
                            .err()
                            .map(|reason| Finding::BadKey { id, column: "tag", reason, fixed: false }),
                    };
                    if let Some(problem) = problem {
                        bad.push((Version::new(id, store_seq), problem));
                    }
                }
                Ok((reached, bad))
            })?;
            for (version, mut problem) in bad {
                if fix {
                    if !self.delete_version(timeout, version)? {
                        // Deleted or overwritten since the page was read.
                        continue;
                    }
                    set_fixed(&mut problem, true);
                } else if !self.is_current(version, timeout)? {
                    continue;
                }
                merge(found, problem);
            }
            // An empty page, or one that got no further (damaged rowids): the end either way.
            if reached == after {
                return Ok(());
            }
            after = reached;
        }
    }

    fn check_rows(&self, fix: bool, timeout: Duration, found: &mut Vec<Finding>) -> Result<()> {
        let sqlite = |e| Error::from_sqlite(e, timeout);
        // Paged on the partial index over spilled rows, by name, so a cache of mostly inline values
        // reads only its spilled rows (paging by `id` would scan every row to fill a page).
        // The cursor is the name's bytes as stored, and each name is read as bytes: a TEXT value
        // needn't be valid UTF-8 (a flipped bit in a name keeps the column's type), and reading one
        // as a `String` would end the check with an error on the damage it's here to find.
        //
        // The cursor is the name and the row's `id`, which is how the index orders its entries: by
        // name alone, rows sharing a name (damage: no two rows are given one) would be skipped
        // past a page's end. It starts before the empty name, which is damage too and text all the same.
        let mut after: (Vec<u8>, i64) = (Vec::new(), i64::MIN);
        loop {
            let rows: Vec<(i64, i64, Vec<u8>, i64)> = self.read(timeout, |conn| {
                conn.prepare_cached(CHECK_ROWS_SQL)
                    .and_then(|mut stmt| {
                        stmt.query_map((TextBytes(&after.0), after.1, PAGE), |r| {
                            Ok((r.get(0)?, r.get(1)?, r.get_ref(2)?.as_bytes()?.to_vec(), r.get(3)?))
                        })?
                        .collect()
                    })
                    .map_err(sqlite)
            })?;
            let Some((last_id, _, last, _)) = rows.last() else { return Ok(()) };
            after = (last.clone(), *last_id);
            for (id, store_seq, name, size) in rows {
                // Lossy: a name that isn't UTF-8 becomes one that can't be a value path (below).
                let name = String::from_utf8_lossy(&name).into_owned();
                let version = Version::new(id, store_seq);
                let problem = match spill::value_path(self.directory(), &name) {
                    None => Some(Finding::BadFilename { name, fixed: false }),
                    Some(path) => match self.look(&path) {
                        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                            Some(Finding::MissingFile { path, fixed: false })
                        }
                        // Only a file that isn't there is missing, as a read has it (`spill::read`):
                        // one that can't be looked at (a folder without permission, an I/O error) may
                        // be whole, so `fix` mustn't remove its row. The check stops with the error.
                        Err(e) => {
                            // Windows: a file caught in the moment of its delete is denied, not
                            // missing. The open is refused while the delete is under way, and std's
                            // `metadata` then asks the directory's listing; if the name has gone by
                            // then, it returns the open's refusal (R-H4). The delete or overwrite
                            // committed first, so the row is no longer this version: not a problem,
                            // as a read has it (`get_with`).
                            if crate::os_error::is_delete_pending(&e) && !self.is_current(version, timeout)? {
                                continue;
                            }
                            return Err(Error::Io { path, source: e });
                        }
                        Ok(meta) if i64::try_from(meta.len()).ok() != Some(size) => {
                            Some(Finding::WrongSize { path, expected: size, actual: meta.len(), fixed: false })
                        }
                        Ok(_) => None,
                    },
                };
                let Some(mut problem) = problem else { continue };
                // Overwritten or deleted since the page was read (its old file unlinked after the
                // commit): not a problem.
                if !self.is_current(version, timeout)? {
                    continue;
                }
                if fix {
                    let removed = self.delete_version(timeout, version)?;
                    set_fixed(&mut problem, removed);
                }
                merge(found, problem);
            }
        }
    }

    /// The value file's metadata. Tests can make the look fail with an error of their choosing.
    #[cfg_attr(not(test), allow(clippy::unused_self))]
    fn look(&self, path: &Path) -> std::io::Result<std::fs::Metadata> {
        #[cfg(test)]
        if let Some(refused) = run_hook(self) {
            return Err(refused);
        }
        std::fs::metadata(path)
    }

    /// Whether `version` is still the stored one.
    fn is_current(&self, version: Version, timeout: Duration) -> Result<bool> {
        let (id, seq) = version.parts();
        self.read(timeout, |conn| {
            conn.prepare_cached("SELECT 1 FROM cache WHERE id = ?1 AND store_seq = ?2")
                .and_then(|mut stmt| stmt.exists((id, seq)))
                .map_err(|e| Error::from_sqlite(e, timeout))
        })
    }

    fn check_files(&self, fix: bool, timeout: Duration, found: &mut Vec<Finding>) -> Result<()> {
        let directory = self.directory().to_path_buf();
        let now = SystemTime::now();
        let old = |path: &Path| {
            std::fs::symlink_metadata(path)
                .ok()
                .and_then(|meta| meta.modified().ok())
                .and_then(|modified| now.duration_since(modified).ok())
                .is_some_and(|age| age >= spill::TMP_MIN_AGE)
        };
        let Ok(entries) = std::fs::read_dir(&directory) else { return Ok(()) };
        let mut names: Vec<_> = entries.filter_map(std::result::Result::ok).collect();
        names.sort_by_key(std::fs::DirEntry::file_name);
        // One wait for the store's queued unlinks for the whole scan, however many candidates.
        let deletes_by = std::time::Instant::now() + CHECK_DELETES_WAIT;
        for entry in names {
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
            if meta.is_dir() {
                if spill::is_hex(name, 2) {
                    self.check_value_dir(&path, name, fix, (timeout, deletes_by), &old, found)?;
                }
                // Anything else is someone else's: a FanoutCache's shards are their own stores.
                continue;
            }
            if name.starts_with(DB_FILENAME) || !old(&path) {
                continue;
            }
            merge(found, Finding::UnknownFile { path, fixed: false });
        }
        Ok(())
    }

    fn check_value_dir(
        &self,
        dir: &Path,
        dir_name: &str,
        fix: bool,
        (timeout, deletes_by): (Duration, std::time::Instant),
        old: &impl Fn(&Path) -> bool,
        found: &mut Vec<Finding>,
    ) -> Result<()> {
        let Ok(entries) = std::fs::read_dir(dir) else { return Ok(()) };
        let mut paths: Vec<PathBuf> = entries.filter_map(std::result::Result::ok).map(|e| e.path()).collect();
        paths.sort();
        for path in paths {
            let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
            if meta.is_dir() || !old(&path) {
                continue;
            }
            let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            let relative = format!("{dir_name}/{file_name}");
            let named = self.read(timeout, |conn| {
                conn.prepare_cached("SELECT 1 FROM cache WHERE filename = ?1")
                    .and_then(|mut stmt| stmt.query_row([&relative], |_| Ok(())).optional())
                    .map_err(|e| Error::from_sqlite(e, timeout))
            })?;
            if named.is_some() {
                continue;
            }
            // A delete's unlink follows its commit, on the deleter (plan 37), so a file no row names
            // may be one queued for removal: let this store's queued unlinks finish, then report only
            // one still there.
            self.settle_deletes(deletes_by);
            if std::fs::symlink_metadata(&path).is_err() {
                continue;
            }
            let fixed = if fix {
                match self.remove_unnamed(&path, &relative, timeout)? {
                    Orphan::Named => continue,
                    Orphan::Removed => true,
                    Orphan::Kept => false,
                }
            } else {
                false
            };
            merge(found, Finding::UnknownFile { path, fixed });
        }
        Ok(())
    }

    /// Removes a value file no committed row names, unless an uncommitted one does.
    ///
    /// A transaction held open for over an hour has written such a file: old, and named only by a
    /// row nobody else can see yet. Unlinking it would let that transaction commit a row with no
    /// file. So the unlink runs inside a write transaction of its own: with SQLite's write lock held
    /// no other connection has an uncommitted row, and asking again whether a row names the file
    /// gives the final answer. A transaction held elsewhere makes this wait, and fail with
    /// [`Error::Timeout`] at `timeout`, as the `VACUUM` that follows would.
    ///
    /// The lock is taken per file, not for the scan. [`Store::write`] may run its closure more than
    /// once (a busy commit), so a file already gone counts as removed.
    fn remove_unnamed(&self, path: &Path, relative: &str, timeout: Duration) -> Result<Orphan> {
        self.write(timeout, |_, conn| {
            let named = conn
                .prepare_cached("SELECT 1 FROM cache WHERE filename = ?1")
                .and_then(|mut stmt| stmt.exists([relative]))
                .map_err(|e| Error::from_sqlite(e, timeout))?;
            if named {
                return Ok(Orphan::Named);
            }
            // Windows: another program holding the file for a moment is waited out (plan 25, R-M7).
            Ok(match crate::os_error::retry_sharing_violations_detached(|| std::fs::remove_file(path)) {
                Ok(()) => Orphan::Removed,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => Orphan::Removed,
                Err(_) => Orphan::Kept,
            })
        })
    }

    /// The last step: the one `state` row against the table. Its own columns are read by type
    /// first, so a damaged one is a finding here and not an error (an overflowed total is a REAL,
    /// which no typed read takes). `next_seq` is damaged when it isn't an integer below 2^62: every
    /// write fails on such a floor, so `fix` sets it past every row's number.
    fn check_totals(&self, fix: bool, timeout: Duration, found: &mut Vec<Finding>) -> Result<()> {
        type Totals = (Option<i64>, String, Option<i64>, String, String, i64, i64);
        let sqlite = |e| Error::from_sqlite(e, timeout);
        // One statement, so one snapshot: two reads outside a transaction could each see a different
        // commit, and a write landing between them would look like drift.
        let (count, count_kind, size, size_kind, seq_kind, rows, sum): Totals = self.read(timeout, |conn| {
            conn.query_row(
                // A size that isn't one counts as 0, as it does when its row is removed
                // (`rows::lenient_size`); summed as it is, it would make the total a REAL, or overflow.
                &format!(
                    "SELECT CASE WHEN typeof(count) = 'integer' THEN count END, typeof(count),
                            CASE WHEN typeof(size) = 'integer' THEN size END, typeof(size),
                            CASE WHEN typeof(next_seq) = 'integer' AND next_seq >= 4611686018427387904
                                 THEN '{}' ELSE typeof(next_seq) END,
                            (SELECT COUNT(*) FROM cache),
                            (SELECT COALESCE(SUM({}), 0) FROM cache)
                     FROM state WHERE only = 1",
                    crate::rows::SEQ_OUT_OF_RANGE,
                    crate::rows::sound_size!()
                ),
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?)),
            )
            .map_err(sqlite)
        })?;
        let mut problems = Vec::new();
        match count {
            Some(count) if count == rows => {}
            Some(stored) => problems.push(Finding::Count { stored, actual: rows, fixed: fix }),
            None => problems.push(Finding::BadState { column: "count", found: count_kind, fixed: fix }),
        }
        match size {
            Some(size) if size == sum => {}
            Some(stored) => problems.push(Finding::Size { stored, actual: sum, fixed: fix }),
            None => problems.push(Finding::BadState { column: "size", found: size_kind, fixed: fix }),
        }
        if seq_kind != "integer" {
            problems.push(Finding::BadState { column: "next_seq", found: seq_kind, fixed: fix });
        }
        if problems.is_empty() {
            return Ok(());
        }
        if fix {
            self.write(timeout, |_, tx| {
                tx.execute(
                    concat!(
                        "UPDATE state SET
                             count = (SELECT COUNT(*) FROM cache),
                             size = (SELECT COALESCE(SUM(",
                        crate::rows::sound_size!(),
                        "), 0) FROM cache),
                             next_seq = CASE WHEN typeof(next_seq) = 'integer' AND next_seq < 4611686018427387904
                                             THEN next_seq ELSE ",
                        crate::rows::max_store_seq!(),
                        " + 1 END
                         WHERE only = 1"
                    ),
                    [],
                )
                .map(drop)
                .map_err(sqlite)
            })?;
        }
        for problem in problems {
            merge(found, problem);
        }
        Ok(())
    }
}

/// A page of [`Store::check_rows`]: spilled rows after the cursor `(filename, id)`, in the order of
/// the partial index over `filename` (whose entries end in the rowid), so nothing is sorted.
///
/// Only rows whose columns hold what the schema says: the others are step 0's, and a `filename` of
/// another type would sort after every text one and come back on every page.
const CHECK_ROWS_SQL: &str = "SELECT id, store_seq, filename, size FROM cache
     WHERE filename IS NOT NULL AND (filename, id) > (?1, ?2) AND typeof(filename) = 'text'
       AND typeof(size) = 'integer' AND size BETWEEN 0 AND 281474976710656 AND typeof(store_seq) = 'integer'
     ORDER BY filename, id LIMIT ?3";

/// A page of [`Store::check_keys`]: every row after the cursor, in `id` order. `NOT INDEXED`, so the
/// key and the tag come from the table's copy whatever the planner would rather read.
const CHECK_KEYS_SQL: &str = "SELECT id, store_seq, key_type, key, tag_type, tag FROM cache NOT INDEXED
     WHERE id > ?1 ORDER BY id LIMIT ?2";

/// A stored key (or a tag, which is stored the same way) from its type column and its value, or
/// why it can't be read. `what` is `key` or `tag`.
fn stored_key(what: &str, kind: ValueRef<'_>, value: ValueRef<'_>) -> std::result::Result<OwnedKey, String> {
    let ValueRef::Integer(kind) = kind else {
        return Err(format!("its {what}_type is stored as {}", kind.data_type()));
    };
    if kind != KEY_TYPE_STR && kind != KEY_TYPE_TYPED {
        return Err(format!("unknown {what}_type {kind}"));
    }
    OwnedKey::from_row(kind, value).map_err(|e| e.to_string())
}

/// A row's tag columns: nothing for an untagged row, else as [`stored_key`].
fn stored_tag(kind: ValueRef<'_>, tag: ValueRef<'_>) -> std::result::Result<(), String> {
    match (kind, tag) {
        (ValueRef::Integer(TAG_TYPE_NONE), ValueRef::Null) => Ok(()),
        (ValueRef::Integer(TAG_TYPE_NONE), _) => Err("a row marked untagged has a tag".to_owned()),
        (kind, tag) => stored_key("tag", kind, tag).map(drop),
    }
}

/// A cursor over `filename`, bound as the TEXT bytes it was read as (see `check_rows`).
struct TextBytes<'a>(&'a [u8]);

impl rusqlite::ToSql for TextBytes<'_> {
    fn to_sql(&self, parameter: rusqlite::types::Assign<'_>) -> rusqlite::Result<()> {
        // Through `ValueRef`, because the bytes may not be UTF-8 and `Assign`'s own call for that is unsafe.
        rusqlite::types::ValueRef::Text(self.0).to_sql(parameter)
    }
}

/// What [`Store::remove_unnamed`] did with a file no committed row named.
enum Orphan {
    /// A row names it after all: one committed since the look, or a transaction's that just ended.
    Named,
    Removed,
    /// It couldn't be removed.
    Kept,
}

/// Adds `new` to `found` unless the same problem is there already (a retried round finding it again),
/// keeping `fixed` if either says so.
fn merge(found: &mut Vec<Finding>, new: Finding) {
    let unfixed = |f: &Finding| {
        let mut f = f.clone();
        set_fixed(&mut f, false);
        f
    };
    let key = unfixed(&new);
    if let Some(old) = found.iter_mut().find(|old| unfixed(old) == key) {
        if is_fixed(&new) {
            *old = new;
        }
        return;
    }
    found.push(new);
}

fn is_fixed(finding: &Finding) -> bool {
    match finding {
        Finding::MissingFile { fixed, .. }
        | Finding::WrongSize { fixed, .. }
        | Finding::BadFilename { fixed, .. }
        | Finding::BadColumn { fixed, .. }
        | Finding::BadKey { fixed, .. }
        | Finding::WrongShard { fixed, .. }
        | Finding::UnknownFile { fixed, .. }
        | Finding::Count { fixed, .. }
        | Finding::Size { fixed, .. }
        | Finding::BadState { fixed, .. } => *fixed,
        Finding::Reindex { error } => error.is_none(),
        Finding::Integrity(_) => false,
    }
}

fn set_fixed(finding: &mut Finding, value: bool) {
    match finding {
        Finding::MissingFile { fixed, .. }
        | Finding::WrongSize { fixed, .. }
        | Finding::BadFilename { fixed, .. }
        | Finding::BadColumn { fixed, .. }
        | Finding::BadKey { fixed, .. }
        | Finding::WrongShard { fixed, .. }
        | Finding::UnknownFile { fixed, .. }
        | Finding::Count { fixed, .. }
        | Finding::Size { fixed, .. }
        | Finding::BadState { fixed, .. } => *fixed = value,
        Finding::Integrity(_) | Finding::Reindex { .. } => {}
    }
}

#[cfg(test)]
type TestHook = std::cell::RefCell<Option<Box<dyn FnMut(&Store) -> Option<std::io::Error>>>>;

#[cfg(test)]
thread_local! {
    /// Tests only: runs in `check_rows` before it looks at a row's file, the page already read. An
    /// error it returns is what that look gives.
    static BEFORE_LOOK: TestHook = const { std::cell::RefCell::new(None) };
}

/// Runs the test hook taken out of its slot, so it may call back into the store. It runs once.
#[cfg(test)]
fn run_hook(store: &Store) -> Option<std::io::Error> {
    let mut run = BEFORE_LOOK.with(|slot| slot.borrow_mut().take())?;
    run(store)
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Arc;
    use std::time::{Duration, SystemTime};

    use super::*;
    use crate::key::OwnedKey;
    use crate::open::Requested;
    use crate::ops::Value;
    use crate::schema::MODE_BYTES;
    use crate::store::{DEFAULT_CACHE_PAGES, DEFAULT_MAX_CONNECTIONS, DEFAULT_WAL_SIZE_LIMIT, OpenOptions};
    use crate::testutil::TempDir;

    const T: Duration = Duration::from_secs(5);
    const NOW: f64 = 1_000_000.0;

    fn store(dir: &Path) -> Arc<Store> {
        Store::open(&OpenOptions {
            directory: dir.to_path_buf(),
            timeout: T,
            requested: Requested::default(),
            max_connections: DEFAULT_MAX_CONNECTIONS,
            cache_pages: DEFAULT_CACHE_PAGES,
            wal_size_limit: DEFAULT_WAL_SIZE_LIMIT,
            auto_checkpoint: false,
            role: crate::open::Role::Plain,
            default_size_limit: crate::schema::DEFAULT_SIZE_LIMIT,
            maintenance: crate::background::Maintenance::OFF,
        })
        .unwrap()
    }

    fn put_big(s: &Store, key: &str) -> PathBuf {
        let big = vec![7u8; spill::THRESHOLD * 2];
        s.set(T, key, Value::Bytes { mode: MODE_BYTES, data: &big }, None, NOW).unwrap();
        let name: String = s
            .read(T, |c| {
                c.query_row("SELECT filename FROM cache WHERE key = ?1", [key], |r| r.get(0))
                    .map_err(|e| Error::from_sqlite(e, T))
            })
            .unwrap();
        spill::value_path(s.directory(), &name).unwrap()
    }

    fn raw(s: &Store, sql: &str) {
        s.write(T, |_, c| c.execute_batch(sql).map_err(|e| Error::from_sqlite(e, T))).unwrap();
    }

    fn age(path: &Path, by: Duration) {
        let file = std::fs::OpenOptions::new().write(true).open(path).unwrap();
        file.set_modified(SystemTime::now() - by).unwrap();
    }

    fn run(s: &Store, fix: bool) -> Vec<Finding> {
        let mut found = Vec::new();
        s.check(fix, T, &mut found).unwrap();
        found
    }

    fn len(s: &Store) -> i64 {
        s.len(T).unwrap()
    }

    #[test]
    fn a_healthy_cache_has_no_findings() {
        let tmp = TempDir::new("check-healthy");
        let s = store(tmp.path());
        s.set(T, "small", Value::Bytes { mode: MODE_BYTES, data: b"v" }, None, NOW).unwrap();
        put_big(&s, "big");
        assert_eq!(run(&s, false), []);
        assert_eq!(run(&s, true), [], "fix on a healthy cache changes nothing");
        assert_eq!(len(&s), 2);
    }

    #[test]
    fn a_missing_or_short_value_file_is_reported_and_fix_removes_its_row() {
        let tmp = TempDir::new("check-missing");
        let s = store(tmp.path());
        let gone = put_big(&s, "gone");
        let short = put_big(&s, "short");
        std::fs::remove_file(&gone).unwrap();
        std::fs::OpenOptions::new().write(true).open(&short).unwrap().set_len(10).unwrap();
        let found = run(&s, false);
        assert!(found.contains(&Finding::MissingFile { path: gone.clone(), fixed: false }), "{found:?}");
        assert!(
            found
                .iter()
                .any(|f| matches!(f, Finding::WrongSize { path, actual: 10, fixed: false, .. } if *path == short)),
            "{found:?}"
        );
        assert_eq!(len(&s), 2, "reporting changes nothing");
        let fixed = run(&s, true);
        assert!(fixed.contains(&Finding::MissingFile { path: gone, fixed: true }), "{fixed:?}");
        assert_eq!(len(&s), 0, "both rows went, never 'corrected' to the short file's size");
        assert_eq!(run(&s, false), []);
    }

    #[cfg(unix)]
    #[test]
    fn a_value_file_that_cant_be_looked_at_is_an_error_and_fix_keeps_its_row() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = TempDir::new("check-no-permission");
        let s = store(tmp.path());
        let file = put_big(&s, "kept");
        let folder = file.parent().unwrap();
        let mode = |bits| std::fs::set_permissions(folder, std::fs::Permissions::from_mode(bits)).unwrap();
        mode(0o000);
        // Root looks through any folder: then there is nothing to test.
        if std::fs::metadata(&file).is_ok() {
            mode(0o700);
            return;
        }
        let mut found = Vec::new();
        let refused = s.check(true, T, &mut found);
        mode(0o700);
        assert!(matches!(&refused, Err(Error::Io { path, .. }) if *path == file), "{refused:?} {found:?}");
        assert_eq!(len(&s), 1, "the row stays: its file is whole");
        assert_eq!(run(&s, true), []);
    }

    fn before_look(hook: impl FnMut(&Store) -> Option<std::io::Error> + 'static) {
        BEFORE_LOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
    }

    /// A row deleted between the page that listed it and the look at its file is no finding, and
    /// its directory may have been swept by then too.
    #[test]
    fn a_row_deleted_and_its_directory_swept_while_the_check_looks_is_no_finding() {
        use std::time::Instant;
        for fix in [false, true] {
            let tmp = TempDir::new("check-deleted-under");
            let s = store(tmp.path());
            let kept = put_big(&s, "kept");
            // In a directory of its own, so the sweep removes it once the file has gone.
            let (key, file) = (0..)
                .map(|i| format!("going{i}"))
                .find_map(|key| {
                    let file = put_big(&s, &key);
                    if file.parent() != kept.parent() {
                        return Some((key, file));
                    }
                    assert!(s.delete(T, key.as_str(), NOW).unwrap());
                    None
                })
                .unwrap();
            let gone = std::rc::Rc::new(std::cell::Cell::new(false));
            let saw = gone.clone();
            before_look(move |s| {
                assert!(s.delete(T, key.as_str(), NOW).unwrap());
                assert!(s.wait_for_deletes(Instant::now() + T), "the delete's unlink ran");
                spill::sweep(s.directory(), Instant::now() + T, Duration::ZERO, 0);
                saw.set(!file.exists());
                None
            });
            assert_eq!(run(&s, fix), []);
            assert!(gone.get(), "the hook ran and the file had gone");
            assert_eq!(len(&s), 1, "the other row stays");
        }
    }

    /// The stress test's `PermissionError` (R-H4): the look at a file caught in the moment of its
    /// delete gives `ERROR_ACCESS_DENIED`, the open's refusal, when the name has left the
    /// directory before std's `metadata` asks its listing. That takes a race to make happen, so
    /// the hook gives the look that error itself once the row has been deleted.
    #[cfg(windows)]
    #[test]
    fn a_look_denied_at_a_row_deleted_since_is_no_finding_or_error() {
        for fix in [false, true] {
            let tmp = TempDir::new("check-denied-deleted");
            let s = store(tmp.path());
            put_big(&s, "going");
            before_look(|s| {
                assert!(s.delete(T, "going", NOW).unwrap());
                Some(crate::os_error::from_code(5))
            });
            assert_eq!(run(&s, fix), []);
            assert_eq!(len(&s), 0);
        }
    }

    /// The other side: a denied look at a file whose row is unchanged may be a real permission
    /// error, so the check stops with it and `fix` keeps the row (as the Unix test above).
    #[cfg(windows)]
    #[test]
    fn a_look_denied_at_an_unchanged_row_is_an_error_and_fix_keeps_its_row() {
        let tmp = TempDir::new("check-denied-current");
        let s = store(tmp.path());
        let file = put_big(&s, "kept");
        before_look(|_| Some(crate::os_error::from_code(5)));
        let mut found = Vec::new();
        let refused = s.check(true, T, &mut found);
        assert!(matches!(&refused, Err(Error::Io { path, .. }) if *path == file), "{refused:?} {found:?}");
        assert_eq!(len(&s), 1, "the row stays");
        assert_eq!(run(&s, true), []);
    }

    #[test]
    fn a_damaged_filename_is_reported_and_never_made_into_a_path() {
        let tmp = TempDir::new("check-bad-name");
        let s = store(tmp.path());
        put_big(&s, "k");
        raw(&s, "UPDATE cache SET filename = '../../etc/passwd'");
        let found = run(&s, true);
        assert!(found.contains(&Finding::BadFilename { name: "../../etc/passwd".into(), fixed: true }), "{found:?}");
        assert_eq!(len(&s), 0);
    }

    #[test]
    fn only_an_old_unreferenced_file_is_reported_and_only_in_value_dirs_is_one_removed() {
        let tmp = TempDir::new("check-orphans");
        let s = store(tmp.path());
        let kept = put_big(&s, "k");
        let dir = kept.parent().unwrap();
        let young = dir.join("young-orphan.val");
        let old = dir.join("old-orphan.val");
        let old_tmp = dir.join(format!("{}.tmp", "a".repeat(32)));
        let root = tmp.path().join("stray.txt");
        for path in [&young, &old, &old_tmp, &root] {
            std::fs::write(path, b"x").unwrap();
        }
        for path in [&old, &old_tmp, &root] {
            age(path, spill::TMP_MIN_AGE * 2);
        }
        age(&kept, spill::TMP_MIN_AGE * 2); // Old, but referenced.
        let found = run(&s, false);
        let unknown: Vec<&PathBuf> = found
            .iter()
            .filter_map(|f| if let Finding::UnknownFile { path, .. } = f { Some(path) } else { None })
            .collect();
        assert_eq!(unknown.len(), 3, "{found:?}");
        assert!(unknown.contains(&&old) && unknown.contains(&&old_tmp) && unknown.contains(&&root), "{found:?}");
        run(&s, true);
        assert!(!old.exists() && !old_tmp.exists(), "old orphans in a value dir are removed");
        assert!(young.exists(), "a young file may be a live writer's");
        assert!(root.exists(), "a file outside the value dirs is reported, never removed");
        assert!(kept.exists() && tmp.path().join("diskcache-oxide.sqlite").exists());
    }

    #[test]
    fn drifted_totals_are_reported_and_fixed() {
        let tmp = TempDir::new("check-totals");
        let s = store(tmp.path());
        s.set(T, "k", Value::Bytes { mode: MODE_BYTES, data: b"v" }, None, NOW).unwrap();
        raw(&s, "UPDATE state SET count = 99, size = 1234 WHERE only = 1");
        let found = run(&s, true);
        assert!(found.contains(&Finding::Count { stored: 99, actual: 1, fixed: true }), "{found:?}");
        assert!(found.contains(&Finding::Size { stored: 1234, actual: 0, fixed: true }), "{found:?}");
        assert_eq!(len(&s), 1);
        assert_eq!(run(&s, false), []);
    }

    #[test]
    fn check_is_refused_inside_a_held_transaction() {
        let tmp = TempDir::new("check-held");
        let s = store(tmp.path());
        let held = s.begin_hold(T).unwrap();
        assert!(matches!(s.check(false, T, &mut Vec::new()), Err(Error::InsideTransaction(_))));
        held.finish(false).unwrap();
    }

    /// Plan 32, D3. A transaction held open for over an hour has written a value file that only its
    /// own uncommitted row names. `check(fix=True)` used to unlink it as an orphan, and the commit
    /// then landed a row with no file.
    #[test]
    fn fix_waits_for_a_held_transaction_before_it_removes_a_file_no_committed_row_names() {
        let tmp = TempDir::new("check-held-orphan");
        let s = store(tmp.path());
        let committed = put_big(&s, "k");
        // The file the held transaction wrote: beside the committed one, same size, two hours old.
        let name = committed.file_name().unwrap().to_str().unwrap();
        let (stem, extension) = name.split_once('.').unwrap();
        let last = if stem.ends_with('0') { '1' } else { '0' };
        let held = committed.with_file_name(format!("{}{last}.{extension}", &stem[..stem.len() - 1]));
        std::fs::copy(&committed, &held).unwrap();
        age(&held, Duration::from_secs(7_200));
        let relative = format!(
            "{}/{}",
            held.parent().unwrap().file_name().unwrap().to_str().unwrap(),
            held.file_name().unwrap().to_str().unwrap()
        );
        assert!(spill::value_path(s.directory(), &relative).is_some(), "not a value file's name: {relative}");
        // Another connection's open transaction points the row at it, uncommitted.
        let other = crate::open::connect(tmp.path(), T).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        other.execute("UPDATE cache SET filename = ?1", [&relative]).unwrap();

        let short = Duration::from_millis(200);
        let mut found = Vec::new();
        let waited = s.check(true, short, &mut found);
        assert!(matches!(waited, Err(Error::Timeout { .. })), "{waited:?} {found:?}");
        assert!(held.exists(), "the held transaction's file was removed under it");

        other.execute_batch("COMMIT").unwrap();
        let found = run(&s, true);
        assert!(held.exists(), "a file a committed row names was removed");
        assert!(!found.iter().any(|f| matches!(f, Finding::UnknownFile { path, .. } if *path == held)), "{found:?}");
        // The row reads its value from the file the transaction wrote.
        assert_eq!(len(&s), 1);
        assert!(run(&s, false).iter().all(|f| !matches!(f, Finding::MissingFile { .. })));
    }

    // -- plan 32, D1: damaged columns ----------------------------------------------------------------

    fn read_of(s: &Store, key: &str) -> Result<bool> {
        s.get_with(T, key, NOW, |_| false, |_, _| Ok(())).map(|hit| hit.is_some())
    }

    /// One spilled value under `k`, one inline under `a`, and `column` of `k`'s row set to `value`
    /// (an SQL expression), as a damaged page or an edit by hand leaves it.
    fn damaged(name: &str, column: &str, value: &str) -> (TempDir, Arc<Store>, PathBuf) {
        let tmp = TempDir::new(name);
        let s = store(tmp.path());
        let file = put_big(&s, "k");
        s.set(T, "a", Value::Bytes { mode: MODE_BYTES, data: b"inline" }, None, NOW).unwrap();
        raw(&s, &format!("UPDATE cache SET {column} = {value} WHERE filename IS NOT NULL"));
        (tmp, s, file)
    }

    /// A `filename` and a `size` of each wrong type the column can hold. (A number put in
    /// `filename` is stored as text by the column's affinity: a name `spill` never writes.)
    const BAD_FILE_COLUMNS: [(&str, &str); 5] = [
        ("filename", "x'fffe'"),
        ("filename", "42"),
        // TEXT that isn't UTF-8, as a flipped bit inside a name leaves it.
        ("filename", "CAST(x'fffe' AS TEXT)"),
        ("size", "'big'"),
        ("size", "1.5"),
    ];

    /// The totals agree with the rows, unless a damaged `size` was in play: what that row really
    /// weighed is lost, so `state.size` stays off by it until `fix` recomputes it.
    #[track_caller]
    fn totals_right_unless_a_size_was_damaged(s: &Store, column: &str, value: &str) {
        let found = run(s, false);
        assert!(!found.iter().any(|f| matches!(f, Finding::Count { .. })), "{column} = {value}: {found:?}");
        if column == "filename" {
            assert!(!found.iter().any(|f| matches!(f, Finding::Size { .. })), "{column} = {value}: {found:?}");
        }
        run(s, true);
        let after = run(s, false);
        assert!(!after.iter().any(|f| matches!(f, Finding::Count { .. } | Finding::Size { .. })), "{after:?}");
    }

    #[test]
    fn a_damaged_filename_or_size_reads_as_a_miss_and_never_blocks_a_delete() {
        for (column, value) in BAD_FILE_COLUMNS {
            let (_tmp, s, file) = damaged("check-lenient-read", column, value);
            // D-013: a damaged row is a miss, and the read removes it when that needs no waiting.
            assert!(!read_of(&s, "k").unwrap(), "{column} = {value}: a hit");
            assert!(read_of(&s, "a").unwrap(), "{column} = {value}: the other row");
            assert!(!s.delete(T, "k", NOW).unwrap(), "{column} = {value}: the miss left the row");
            assert_eq!(len(&s), 1, "{column} = {value}");
            // A name that isn't text is never made into a path, so the file it once named stays
            // for `check` to find; a row with a good name and a bad size takes its file with it.
            assert_eq!(file.exists(), column == "filename", "{column} = {value}");
            totals_right_unless_a_size_was_damaged(&s, column, value);
        }
    }

    #[test]
    fn a_damaged_filename_or_size_doesnt_stop_a_delete_a_set_a_clear_or_an_eviction() {
        for (column, value) in BAD_FILE_COLUMNS {
            // A delete of the damaged row itself, and an overwrite of it.
            let (_tmp, s, _) = damaged("check-lenient-delete", column, value);
            assert!(s.delete(T, "k", NOW).unwrap(), "{column} = {value}: delete");
            let (_tmp, s, _) = damaged("check-lenient-set", column, value);
            s.set(T, "k", Value::Bytes { mode: MODE_BYTES, data: b"new" }, None, NOW).unwrap();
            assert!(read_of(&s, "k").unwrap(), "{column} = {value}: the overwrite reads back");
            totals_right_unless_a_size_was_damaged(&s, column, value);
            // The batch deletes that reach it: `clear()`, and the eviction a `set` over the limit runs.
            let (_tmp, s, _) = damaged("check-lenient-clear", column, value);
            assert_eq!(s.clear(T).unwrap(), 2, "{column} = {value}: clear");
            assert_eq!(len(&s), 0);
            let (_tmp, s, _) = damaged("check-lenient-cull", column, value);
            s.set_limits(T, Requested { size_limit: Some(crate::schema::MIN_SIZE_LIMIT), ..Requested::default() })
                .unwrap();
            let big = vec![1u8; usize::try_from(crate::schema::MIN_SIZE_LIMIT).unwrap()];
            s.set(T, "fills", Value::Bytes { mode: MODE_BYTES, data: &big }, None, NOW).unwrap();
            let left: i64 = s
                .read(T, |c| {
                    c.query_row("SELECT COUNT(*) FROM cache WHERE filename IS NOT NULL AND key != 'fills'", [], |r| {
                        r.get(0)
                    })
                    .map_err(|e| Error::from_sqlite(e, T))
                })
                .unwrap();
            assert_eq!(left, 0, "{column} = {value}: the damaged row, the oldest, wasn't evicted");
        }
    }

    #[test]
    fn check_reports_a_column_of_the_wrong_type_and_fix_removes_the_row() {
        let cases = [
            ("filename", "x'fffe'", "blob"),
            ("size", "'big'", "text"),
            ("size", "1.5", "real"),
            ("mode", "'two'", "text"),
            ("store_seq", "x'00'", "blob"),
            ("store_seq", "9223372036854775807", crate::rows::SEQ_OUT_OF_RANGE),
            ("store_seq", "4611686018427387904", crate::rows::SEQ_OUT_OF_RANGE),
            // The last number below the ceiling: no write can follow it.
            ("store_seq", "4611686018427387903", crate::rows::SEQ_OUT_OF_RANGE),
            // Sizes that would overflow `state.size` into a REAL, or `check`'s own SUM, if counted.
            ("size", "-1", crate::rows::SIZE_OUT_OF_RANGE),
            ("size", "-9223372036854775807", crate::rows::SIZE_OUT_OF_RANGE),
            ("size", "-9223372036854775807 - 1", crate::rows::SIZE_OUT_OF_RANGE),
            ("size", "9223372036854775807", crate::rows::SIZE_OUT_OF_RANGE),
            ("expire_time", "'soon'", "text"),
        ];
        for (column, value, kind) in cases {
            let (_tmp, s, file) = damaged("check-bad-column", column, value);
            let id: i64 = s
                .read(T, |c| {
                    c.query_row(
                        "SELECT id FROM cache WHERE filename IS NOT NULL OR typeof(filename) != 'null' LIMIT 1",
                        [],
                        |r| r.get(0),
                    )
                    .map_err(|e| Error::from_sqlite(e, T))
                })
                .unwrap();
            let found = run(&s, false);
            let expected = Finding::BadColumn { id, column, found: kind.to_owned(), fixed: false };
            assert!(found.contains(&expected), "{column} = {value}: {found:?}");
            assert_eq!(len(&s), 2, "a check without fix removes nothing");
            // Twice over: paging by a column that sorts past every good value must still end.
            assert!(run(&s, false).contains(&expected));

            let fixed = run(&s, true);
            assert!(
                fixed.contains(&Finding::BadColumn { id, column, found: kind.to_owned(), fixed: true }),
                "{fixed:?}"
            );
            assert_eq!(len(&s), 1, "{column} = {value}: the damaged row is gone, the other stays");
            assert!(read_of(&s, "a").unwrap());
            assert!(!read_of(&s, "k").unwrap());
            // A row with a good name takes its value file with it. One whose name was the damage
            // leaves the file, which nothing names now: a later `check(fix=True)` removes it once
            // it's over an hour old, and until then it's too young to report.
            assert_eq!(file.exists(), column == "filename", "{column} = {value}");
            assert_eq!(run(&s, false), Vec::new(), "{column} = {value}: clean afterwards");
        }
    }

    /// A spilled value under `k` and an inline one under `a`, then `set` (an SQL `SET` list) applied
    /// to `k`'s row, constraints off: what a damaged page can leave, a `CHECK` doesn't stop.
    fn bad_key(name: &str, set: &str) -> (TempDir, Arc<Store>, PathBuf, i64) {
        let tmp = TempDir::new(name);
        let s = store(tmp.path());
        let file = put_big(&s, "k");
        s.set(T, "a", Value::Bytes { mode: MODE_BYTES, data: b"inline" }, None, NOW).unwrap();
        let id = s
            .read(T, |c| {
                c.query_row("SELECT id FROM cache WHERE key = 'k'", [], |r| r.get(0))
                    .map_err(|e| Error::from_sqlite(e, T))
            })
            .unwrap();
        raw(&s, &format!("UPDATE cache SET {set} WHERE id = {id}"));
        (tmp, s, file, id)
    }

    fn keys(s: &Store) -> Result<Vec<OwnedKey>> {
        use crate::maintenance::{Cursor, Order};
        s.keys_page(T, Order::Inserted, None, &Cursor::Start, NOW).map(|(keys, _)| keys)
    }

    #[test]
    fn an_unreadable_key_or_tag_is_reported_and_fix_removes_the_row() {
        let cases = [
            ("key_type = 7", "key", "unknown key_type 7"),
            ("key_type = 'two'", "key", "its key_type is stored as Text"),
            ("key_type = 2, key = x'ff'", "key", "malformed"),
            ("key_type = 2, key = x'70'", "key", "not closed"),
            ("key = x'6b'", "key", "storage class"),
            ("key = CAST(x'6bff' AS TEXT)", "key", "UTF-8"),
            ("tag_type = 9, tag = 'x'", "tag", "unknown tag_type 9"),
            ("tag_type = 2, tag = x'ff'", "tag", "malformed"),
            ("tag_type = 1, tag = x'74'", "tag", "storage class"),
            ("tag_type = x'01', tag = 't'", "tag", "its tag_type is stored as Blob"),
        ];
        for (set, column, why) in cases {
            let (_tmp, s, file, id) = bad_key("check-bad-key", set);
            let found = run(&s, false);
            let [Finding::BadKey { id: at, column: named, reason, fixed: false }] = &found[..] else {
                panic!("{set}: {found:?}");
            };
            assert_eq!((*at, *named), (id, column), "{set}");
            assert!(reason.contains(why), "{set}: {reason}");
            assert_eq!(len(&s), 2, "{set}: a check without fix removes nothing");
            assert!(file.exists());

            let fixed = run(&s, true);
            assert!(matches!(&fixed[..], [Finding::BadKey { fixed: true, .. }]), "{set}: {fixed:?}");
            assert_eq!(len(&s), 1, "{set}: the damaged row is gone, the other stays");
            assert!(read_of(&s, "a").unwrap());
            assert!(!file.exists(), "{set}: its value file went with it");
            assert_eq!(keys(&s).unwrap(), [OwnedKey::Str("a".into())], "{set}: the listing works again");
            assert_eq!(run(&s, false), Vec::new(), "{set}: clean afterwards");
        }
    }

    #[test]
    fn a_listing_raises_on_an_unreadable_key_until_fix_removes_it() {
        let (_tmp, s, _file, _id) = bad_key("check-bad-key-listing", "key_type = 2, key = x'ff'");
        assert!(matches!(keys(&s), Err(Error::CorruptKey(_))));
        run(&s, false);
        assert!(matches!(keys(&s), Err(Error::CorruptKey(_))), "a check without fix leaves it");
        run(&s, true);
        assert_eq!(keys(&s).unwrap(), [OwnedKey::Str("a".into())]);
    }

    #[test]
    fn a_tag_on_a_row_marked_untagged_is_reported_and_fixed() {
        // The table's CHECK refuses this, so only damage makes it; `integrity_check` sees it too.
        let (_tmp, s, _file, id) = bad_key("check-bad-key-untagged", "mode = mode");
        raw(
            &s,
            &format!(
                "PRAGMA ignore_check_constraints = ON;
                 UPDATE cache SET tag = 't' WHERE id = {id};
                 PRAGMA ignore_check_constraints = OFF;"
            ),
        );
        let found = run(&s, false);
        let problem =
            |fixed| Finding::BadKey { id, column: "tag", reason: "a row marked untagged has a tag".into(), fixed };
        assert!(found.contains(&problem(false)), "{found:?}");
        assert!(found.iter().any(|f| matches!(f, Finding::Integrity(_))), "{found:?}");
        let fixed = run(&s, true);
        assert!(fixed.contains(&problem(true)), "{fixed:?}");
        assert!(fixed.contains(&Finding::Reindex { error: None }), "{fixed:?}");
        assert_eq!(len(&s), 1);
        assert_eq!(run(&s, false), Vec::new());
    }

    #[test]
    fn a_shard_reports_a_key_that_hashes_elsewhere_and_fix_removes_it() {
        let tmp = TempDir::new("check-wrong-shard");
        let s = store(tmp.path());
        for key in ["mine", "theirs"] {
            s.set(T, key, Value::Bytes { mode: MODE_BYTES, data: b"v" }, None, NOW).unwrap();
        }
        let owns = |key: Key<'_>| key.bytes() != b"theirs";
        let mut found = Vec::new();
        s.check_shard(false, T, &mut found, &owns).unwrap();
        assert!(matches!(&found[..], [Finding::WrongShard { fixed: false, .. }]), "{found:?}");
        assert_eq!(run(&s, false), Vec::new(), "a plain cache owns every key");
        assert_eq!(len(&s), 2);

        let mut found = Vec::new();
        s.check_shard(true, T, &mut found, &owns).unwrap();
        assert!(matches!(&found[..], [Finding::WrongShard { fixed: true, .. }]), "{found:?}");
        assert_eq!(keys(&s).unwrap(), [OwnedKey::Str("mine".into())]);
    }

    const MARKER: &str = "marker-key-0123456789";
    /// `MARKER` with its last byte changed.
    const TWIN: &str = "marker-key-012345678A";
    /// SQLite's page kinds: a table's leaf and an index's.
    const TABLE_LEAF: u8 = 0x0D;
    const INDEX_LEAF: u8 = 0x0A;

    fn inline(s: &Store, key: &str) {
        s.set(T, key, Value::Bytes { mode: MODE_BYTES, data: b"inline" }, None, NOW).unwrap();
    }

    /// A cache that `fill` wrote, closed, with the last byte of the text `fill` returned made `byte`
    /// in the one page of kind `page` that holds it, and opened again: one bad page, which changes
    /// the table's copy of a column or an index's, never both. 0xFF is never valid in UTF-8.
    fn flipped(name: &str, page: u8, byte: u8, fill: impl FnOnce(&Store) -> String) -> (TempDir, Arc<Store>) {
        let tmp = TempDir::new(name);
        let s = store(tmp.path());
        let marker = fill(&s);
        assert!(s.checkpoint(T).unwrap(), "every page is in the main file");
        drop(s);
        let path = tmp.path().join(DB_FILENAME);
        let mut bytes = std::fs::read(&path).unwrap();
        let size = match u16::from_be_bytes([bytes[16], bytes[17]]) {
            1 => 65536,
            n => usize::from(n),
        };
        let hits: Vec<usize> = bytes
            .windows(marker.len())
            .enumerate()
            .filter(|(at, window)| {
                let start = at / size * size;
                // The first page begins with the 100-byte file header.
                *window == marker.as_bytes() && bytes[if start == 0 { 100 } else { start }] == page
            })
            .map(|(at, _)| at)
            .collect();
        assert_eq!(hits.len(), 1, "one copy of {marker} in a page of kind {page:#04x}");
        bytes[hits[0] + marker.len() - 1] = byte;
        std::fs::write(&path, bytes).unwrap();
        let s = store(tmp.path());
        (tmp, s)
    }

    /// `MARKER` and `a` as keys of two inline rows.
    fn two_keys(s: &Store) -> String {
        inline(s, MARKER);
        inline(s, "a");
        MARKER.to_owned()
    }

    /// `t` tagged `MARKER`, and `a` untagged.
    fn a_tagged_row(s: &Store) -> String {
        let tag = Some(crate::rows::Tag(Key::from(MARKER)));
        s.set_tagged(T, "t", Value::Bytes { mode: MODE_BYTES, data: b"inline" }, None, tag, NOW).unwrap();
        inline(s, "a");
        MARKER.to_owned()
    }

    fn has(found: &[Finding], what: impl Fn(&Finding) -> bool) -> bool {
        found.iter().any(what)
    }

    #[test]
    fn a_key_damaged_in_the_table_is_reported_and_fix_reindexes_then_removes_it() {
        let (_tmp, s) = flipped("check-flip-table", TABLE_LEAF, 0xFF, two_keys);
        let found = run(&s, false);
        assert!(has(&found, |f| matches!(f, Finding::Integrity(_))), "{found:?}");
        assert!(
            has(&found, |f| matches!(f, Finding::BadKey { column: "key", fixed: false, .. })),
            "the table's copy is the one read: {found:?}"
        );
        assert!(!has(&found, |f| matches!(f, Finding::Reindex { .. })), "nothing is rebuilt without fix");
        assert_eq!(len(&s), 2);

        let fixed = run(&s, true);
        assert!(fixed.contains(&Finding::Reindex { error: None }), "{fixed:?}");
        assert!(has(&fixed, |f| matches!(f, Finding::BadKey { column: "key", fixed: true, .. })), "{fixed:?}");
        assert_eq!(keys(&s).unwrap(), [OwnedKey::Str("a".into())]);
        assert_eq!(len(&s), 1);
        assert_eq!(run(&s, false), Vec::new(), "clean afterwards");
    }

    #[test]
    fn a_key_damaged_in_the_index_is_healed_by_fix_and_its_row_stays() {
        let (_tmp, s) = flipped("check-flip-index", INDEX_LEAF, 0xFF, two_keys);
        let found = run(&s, false);
        assert!(!found.is_empty() && found.iter().all(|f| matches!(f, Finding::Integrity(_))), "{found:?}");

        let fixed = run(&s, true);
        assert!(fixed.contains(&Finding::Reindex { error: None }), "{fixed:?}");
        assert!(!has(&fixed, |f| matches!(f, Finding::BadKey { .. })), "the table was never wrong: {fixed:?}");
        assert_eq!(len(&s), 2);
        assert!(read_of(&s, MARKER).unwrap(), "found through the rebuilt index");
        assert_eq!(run(&s, false), Vec::new(), "clean afterwards");
    }

    #[test]
    fn a_tag_damaged_in_the_table_is_removed_and_one_damaged_in_its_index_is_healed() {
        let (_tmp, s) = flipped("check-flip-tag-table", TABLE_LEAF, 0xFF, a_tagged_row);
        let found = run(&s, false);
        assert!(has(&found, |f| matches!(f, Finding::BadKey { column: "tag", fixed: false, .. })), "{found:?}");
        let fixed = run(&s, true);
        assert!(fixed.contains(&Finding::Reindex { error: None }), "{fixed:?}");
        assert!(has(&fixed, |f| matches!(f, Finding::BadKey { column: "tag", fixed: true, .. })), "{fixed:?}");
        assert_eq!(keys(&s).unwrap(), [OwnedKey::Str("a".into())]);
        assert_eq!(run(&s, false), Vec::new());

        let (_tmp, s) = flipped("check-flip-tag-index", INDEX_LEAF, 0xFF, a_tagged_row);
        let found = run(&s, false);
        assert!(!found.is_empty() && found.iter().all(|f| matches!(f, Finding::Integrity(_))), "{found:?}");
        let fixed = run(&s, true);
        assert!(fixed.contains(&Finding::Reindex { error: None }), "{fixed:?}");
        assert!(!has(&fixed, |f| matches!(f, Finding::BadKey { .. })), "{fixed:?}");
        assert_eq!(len(&s), 2, "both rows stay");
        assert_eq!(run(&s, false), Vec::new());
    }

    #[test]
    fn a_file_name_damaged_in_the_table_no_longer_stops_fix() {
        // Step 1's row, whose delete the name's index used to refuse (`SQLITE_CORRUPT_INDEX`).
        let (_tmp, s) = flipped("check-flip-filename", TABLE_LEAF, 0xFF, |s| {
            let file = put_big(s, "k");
            inline(s, "a");
            let folder = file.parent().unwrap().file_name().unwrap().to_str().unwrap().to_owned();
            format!("{folder}/{}", file.file_name().unwrap().to_str().unwrap())
        });
        let fixed = run(&s, true);
        assert!(fixed.contains(&Finding::Reindex { error: None }), "{fixed:?}");
        assert!(has(&fixed, |f| matches!(f, Finding::BadFilename { fixed: true, .. })), "{fixed:?}");
        assert_eq!(keys(&s).unwrap(), [OwnedKey::Str("a".into())]);
        // The file the damaged name pointed at is nobody's now, and too young to report.
        assert_eq!(run(&s, false), Vec::new());
    }

    #[test]
    fn two_rows_left_with_one_key_stop_the_reindex_and_then_nothing_is_repaired() {
        // The table's copy of one key damaged into another row's: the unique index can't be rebuilt,
        // and nothing here can say which row is the real one. A delete through indexes that are
        // known to be wrong can take a healthy row's entry, so the rest of the check only reports.
        let (_tmp, s) = flipped("check-reindex-refused", TABLE_LEAF, b'A', |s| {
            inline(s, MARKER);
            inline(s, TWIN);
            let tag = Some(crate::rows::Tag(Key::from("t")));
            s.set_tagged(T, "c", Value::Bytes { mode: MODE_BYTES, data: b"inline" }, None, tag, NOW).unwrap();
            // A second damaged row, which a `fix` that carried on would remove.
            raw(s, "UPDATE cache SET tag_type = 9 WHERE key = 'c'");
            MARKER.to_owned()
        });
        let found = run(&s, true);
        assert!(
            has(&found, |f| matches!(f, Finding::Reindex { error: Some(why) } if why.contains("UNIQUE"))),
            "{found:?}"
        );
        assert!(has(&found, |f| matches!(f, Finding::BadKey { column: "tag", fixed: false, .. })), "{found:?}");
        assert!(!has(&found, is_fixed), "nothing was repaired: {found:?}");
        assert_eq!(len(&s), 3, "no row was removed");
    }

    #[test]
    fn an_inline_row_with_a_damaged_size_is_reported_and_fixed_too() {
        // The spilled-rows index never visits it, so only the column pass can.
        let tmp = TempDir::new("check-bad-inline-size");
        let s = store(tmp.path());
        s.set(T, "a", Value::Bytes { mode: MODE_BYTES, data: b"inline" }, None, NOW).unwrap();
        s.set(T, "b", Value::Bytes { mode: MODE_BYTES, data: b"inline" }, None, NOW).unwrap();
        raw(&s, "UPDATE cache SET size = 'six' WHERE key = (SELECT key FROM cache ORDER BY id LIMIT 1)");
        let found = run(&s, false);
        assert!(
            found.iter().any(|f| matches!(f, Finding::BadColumn { column: "size", fixed: false, .. })),
            "{found:?}"
        );
        // An inline row weighs nothing in `state.size`, and the damaged size counts as 0: no drift.
        assert!(!found.iter().any(|f| matches!(f, Finding::Size { .. } | Finding::Count { .. })), "{found:?}");
        run(&s, true);
        assert_eq!(len(&s), 1);
        assert_eq!(run(&s, false), Vec::new());
        // Deleting what's left brings the totals to zero: nothing was miscounted on the way.
        assert_eq!(s.clear(T).unwrap(), 1);
        assert_eq!((len(&s), s.volume(T).is_ok()), (0, true));
    }

    #[test]
    fn check_reports_a_text_filename_that_isnt_utf8_and_fix_removes_its_row() {
        let (_tmp, s, _) = damaged("check-bad-utf8", "filename", "CAST(x'fffe' AS TEXT)");
        let found = run(&s, false);
        assert!(found.iter().any(|f| matches!(f, Finding::BadFilename { fixed: false, .. })), "{found:?}");
        assert_eq!(run(&s, false), found, "paged past it both times");
        let fixed = run(&s, true);
        assert!(fixed.iter().any(|f| matches!(f, Finding::BadFilename { fixed: true, .. })), "{fixed:?}");
        assert_eq!(len(&s), 1);
        assert_eq!(run(&s, false), Vec::new());
    }

    #[test]
    fn fix_leaves_a_row_that_was_overwritten_since_the_check_saw_it_damaged() {
        // An overwrite keeps the row's id, so a delete by id alone would take the healthy new value.
        let (_tmp, s, _) = damaged("check-healed", "size", "'big'");
        let id: i64 = s
            .read(T, |c| {
                c.query_row("SELECT id FROM cache WHERE typeof(size) != 'integer'", [], |r| r.get(0))
                    .map_err(|e| Error::from_sqlite(e, T))
            })
            .unwrap();
        s.set(T, "k", Value::Bytes { mode: MODE_BYTES, data: b"healthy" }, None, NOW).unwrap();
        let removed = s
            .write_files(T, crate::store::LockPriority::Normal, |writer, _| {
                let removed = writer.delete_damaged(id)?;
                Ok(crate::store::Changed::removing(removed.is_some(), removed))
            })
            .unwrap();
        assert!(!removed, "a healthy row was deleted by its id");
        assert!(read_of(&s, "k").unwrap());
    }

    /// Gemini's review of plan 32, M4: an inline row is never visited by name, and a size at the top
    /// of the range, summed with any other, overflowed `check`'s own SUM into an error.
    #[test]
    fn an_inline_row_with_a_size_out_of_range_is_reported_and_fixed_not_summed() {
        let tmp = TempDir::new("check-inline-size-range");
        let s = store(tmp.path());
        put_big(&s, "k");
        s.set(T, "a", Value::Bytes { mode: MODE_BYTES, data: b"inline" }, None, NOW).unwrap();
        raw(&s, "UPDATE cache SET size = 9223372036854775807 WHERE filename IS NULL");
        let found = run(&s, false);
        assert!(
            found.iter().any(|f| matches!(f, Finding::BadColumn { column: "size", fixed: false, .. })),
            "{found:?}"
        );
        run(&s, true);
        assert_eq!(len(&s), 1);
        assert_eq!(run(&s, false), Vec::new());
        assert!(s.volume(T).is_ok());
    }

    /// M4: a `state` column of another type (an overflowed total is a REAL) is a finding, not an
    /// error on every later call, and `fix` recounts it.
    #[test]
    fn a_damaged_total_is_reported_and_recounted_never_raised() {
        for (column, value, kind) in [
            ("size", "9.3e18", "real"),
            ("size", "'big'", "text"),
            ("count", "x'00'", "blob"),
            ("count", "1.5", "real"),
        ] {
            let tmp = TempDir::new("check-bad-state");
            let s = store(tmp.path());
            put_big(&s, "k");
            raw(&s, &format!("UPDATE state SET {column} = {value}"));
            let expected = Finding::BadState { column, found: kind.to_owned(), fixed: false };
            assert_eq!(run(&s, false), vec![expected], "{column} = {value}");
            let fixed = run(&s, true);
            assert_eq!(fixed, vec![Finding::BadState { column, found: kind.to_owned(), fixed: true }]);
            assert_eq!(run(&s, false), Vec::new(), "{column} = {value}: clean afterwards");
            assert_eq!((len(&s), s.volume(T).is_ok()), (1, true), "{column} = {value}");
        }
    }

    /// M3: a damaged `state.next_seq` fails every write (never a repeated or a REAL number), still
    /// lets `clear()` run, and `check(fix=True)` sets it past every row's number.
    #[test]
    fn a_damaged_next_seq_fails_writes_is_reported_and_fix_repairs_it() {
        use crate::ops::Number;
        let cases = [
            ("'abc'", "text"),
            ("x'00'", "blob"),
            ("1500.5", "real"),
            ("1e300", "real"),
            ("4611686018427387904", crate::rows::SEQ_OUT_OF_RANGE),
            ("9223372036854775807", crate::rows::SEQ_OUT_OF_RANGE),
        ];
        let seq_of = |s: &Store, key: &str| -> (String, i64) {
            s.read(T, |c| {
                c.query_row("SELECT typeof(store_seq), store_seq FROM cache WHERE key = ?1", [key], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })
                .map_err(|e| Error::from_sqlite(e, T))
            })
            .unwrap()
        };
        for (value, kind) in cases {
            let tmp = TempDir::new("check-bad-next-seq");
            let s = store(tmp.path());
            s.set(T, "a", Value::Bytes { mode: MODE_BYTES, data: b"inline" }, None, NOW).unwrap();
            assert_eq!(s.incr(T, "n", Number::Int(1), Some(Number::Int(0)), NOW).unwrap(), Number::Int(1));
            let before = seq_of(&s, "n");
            raw(&s, &format!("UPDATE state SET next_seq = {value}"));

            // The in-place update of a stored number reads nothing back: it must fail in SQL.
            assert!(s.incr(T, "n", Number::Int(1), Some(Number::Int(0)), NOW).is_err(), "{value}: incr ran");
            assert_eq!(seq_of(&s, "n"), before, "{value}: the row's number changed");
            assert!(s.set(T, "b", Value::Bytes { mode: MODE_BYTES, data: b"x" }, None, NOW).is_err(), "{value}");
            assert!(read_of(&s, "a").unwrap(), "{value}: reads go on");

            let expected = Finding::BadState { column: "next_seq", found: kind.to_owned(), fixed: false };
            assert_eq!(run(&s, false), vec![expected], "{value}");
            run(&s, true);
            assert_eq!(run(&s, false), Vec::new(), "{value}: clean afterwards");
            s.set(T, "b", Value::Bytes { mode: MODE_BYTES, data: b"x" }, None, NOW).unwrap();
            let (b_kind, b) = seq_of(&s, "b");
            assert!(b_kind == "integer" && b > before.1, "{value}: the next number is {b_kind} {b}");
            assert_eq!(s.incr(T, "n", Number::Int(1), Some(Number::Int(0)), NOW).unwrap(), Number::Int(2));
        }
        // And without the repair, `clear()` still removes every row.
        for (value, _) in cases {
            let tmp = TempDir::new("check-bad-next-seq-clear");
            let s = store(tmp.path());
            put_big(&s, "k");
            s.set(T, "a", Value::Bytes { mode: MODE_BYTES, data: b"inline" }, None, NOW).unwrap();
            raw(&s, &format!("UPDATE state SET next_seq = {value}"));
            assert_eq!(s.clear(T).unwrap(), 2, "{value}");
            assert_eq!(len(&s), 0, "{value}");
        }
    }

    /// M3: the last number below the ceiling. Deleting its row raises the floor to the ceiling, where
    /// every write fails; `check` says so, and `fix` brings the floor back down.
    #[test]
    fn a_row_at_the_last_store_seq_never_leaves_the_cache_unwritable_after_fix() {
        let top = "4611686018427387903";
        let set = |s: &Store, key: &str| s.set(T, key, Value::Bytes { mode: MODE_BYTES, data: b"x" }, None, NOW);
        // Removed by fix itself, as a damaged row.
        let (_tmp, s, _) = damaged("check-top-seq", "store_seq", top);
        assert!(set(&s, "b").is_err(), "no number is left after the top one");
        run(&s, true);
        assert_eq!(run(&s, false), Vec::new());
        set(&s, "b").unwrap();
        // Removed by an ordinary delete first: only the floor is left damaged.
        let (_tmp, s, _) = damaged("check-top-seq-deleted", "store_seq", top);
        assert!(s.delete(T, "k", NOW).unwrap());
        assert!(set(&s, "b").is_err());
        let found = run(&s, false);
        assert!(found.iter().any(|f| matches!(f, Finding::BadState { column: "next_seq", .. })), "{found:?}");
        run(&s, true);
        assert_eq!(run(&s, false), Vec::new());
        set(&s, "b").unwrap();
    }

    /// M4: the empty name is text, so only the pass by name can find it, and it sorts first.
    #[test]
    fn check_reports_an_empty_filename_and_fix_removes_its_row() {
        let (_tmp, s, _) = damaged("check-empty-name", "filename", "''");
        let found = run(&s, false);
        assert!(found.contains(&Finding::BadFilename { name: String::new(), fixed: false }), "{found:?}");
        let fixed = run(&s, true);
        assert!(fixed.contains(&Finding::BadFilename { name: String::new(), fixed: true }), "{fixed:?}");
        assert_eq!(len(&s), 1);
    }

    /// M4: rows sharing one name (damage) run past a page's end. Paged by name alone, the next
    /// page began after the name and skipped the rest of them.
    #[test]
    fn rows_sharing_a_filename_are_all_visited_across_a_page_boundary() {
        let tmp = TempDir::new("check-shared-name");
        let s = store(tmp.path());
        let file = put_big(&s, "k");
        let size = i64::try_from(std::fs::metadata(&file).unwrap().len()).unwrap();
        let extra = PAGE + 40;
        for n in 0..extra {
            s.set(T, format!("i{n}").as_str(), Value::Bytes { mode: MODE_BYTES, data: b"inline" }, None, NOW).unwrap();
        }
        // Every row names k's file with its true size, except the last, far past the first page.
        raw(
            &s,
            &format!(
                "UPDATE cache SET filename = (SELECT filename FROM cache WHERE key = 'k'), size = {size};
                 UPDATE cache SET size = {size} + 1 WHERE id = (SELECT MAX(id) FROM cache)"
            ),
        );
        let found = run(&s, false);
        assert!(found.iter().any(|f| matches!(f, Finding::WrongSize { fixed: false, .. })), "{found:?}");
    }

    #[test]
    fn the_pass_by_name_reads_the_filename_index_in_order_without_a_sort() {
        let tmp = TempDir::new("check-rows-plan");
        let s = store(tmp.path());
        let plan: Vec<String> = s
            .read(T, |c| {
                c.prepare(&format!("EXPLAIN QUERY PLAN {CHECK_ROWS_SQL}"))
                    .and_then(|mut stmt| stmt.query_map((TextBytes(b""), i64::MIN, PAGE), |r| r.get(3))?.collect())
                    .map_err(|e| Error::from_sqlite(e, T))
            })
            .unwrap();
        assert!(plan.iter().any(|line| line.contains("USING INDEX cache_filename")), "{plan:?}");
        assert!(!plan.iter().any(|line| line.contains("TEMP B-TREE")), "{plan:?}");
    }
}
