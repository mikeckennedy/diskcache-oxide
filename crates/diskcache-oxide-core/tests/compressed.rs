//! Compressed value files (modes 9 to 13, plan 36 step 4) through the store's public calls: what the
//! writer decides, what each read path gives back, and what damage looks like.
//!
//! Not under Miri, which can't run the C library.
// Tests set up and inspect directories directly; the plan 37 bans are for the library.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]
#![cfg(not(miri))]
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
// Values here are megabytes long: `assert!(a == b)` keeps a failure from printing both, and the
// lengths are small constants, so the casts between them can't wrap.
#![allow(clippy::manual_assert_eq, clippy::cast_possible_wrap, clippy::cast_possible_truncation)]
// `see` has the signature the store's reads take a decoder in.
#![allow(clippy::unnecessary_wraps)]

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use diskcache_oxide_core::check::Finding;
use diskcache_oxide_core::compress::{DEFAULT_LEVEL, HOLD, MAX_LEVEL, MIN_LEVEL};
use diskcache_oxide_core::open::{Requested, Role};
use diskcache_oxide_core::ops::{Decode, Pop, Value};
use diskcache_oxide_core::schema::{
    DEFAULT_SIZE_LIMIT, MODE_BYTES, MODE_MSGPACK, MODE_PACKED, MODE_STR, packed, unpacked,
};

/// `bytes`, compressed.
const MODE_ZSTD_BYTES: i64 = MODE_PACKED | MODE_BYTES;
use diskcache_oxide_core::spill::{Encoding, Inflated, OpenedFile, StreamWriter, Streamed, StreamedFile, THRESHOLD};
use diskcache_oxide_core::store::{
    DEFAULT_CACHE_PAGES, DEFAULT_MAX_CONNECTIONS, DEFAULT_WAL_SIZE_LIMIT, OpenOptions, Store,
};
use diskcache_oxide_core::{Error, Result, ValueRef};

const T: Duration = Duration::from_secs(5);
const NOW: f64 = 1_000_000.0;

/// A fresh directory under the system temp dir, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("dco-compressed-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir); // A crashed earlier run with this pid.
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn open(dir: &Scratch) -> Arc<Store> {
    Store::open(&OpenOptions {
        directory: dir.0.clone(),
        timeout: T,
        requested: Requested::default(),
        max_connections: DEFAULT_MAX_CONNECTIONS,
        cache_pages: DEFAULT_CACHE_PAGES,
        wal_size_limit: DEFAULT_WAL_SIZE_LIMIT,
        auto_checkpoint: false,
        role: Role::Plain,
        default_size_limit: DEFAULT_SIZE_LIMIT,
        maintenance: diskcache_oxide_core::background::Maintenance::OFF,
    })
    .unwrap()
}

/// Text-like bytes that zstd shrinks several times over, different at every offset.
fn text(len: usize) -> Vec<u8> {
    let mut out = Vec::with_capacity(len + 64);
    let mut n = 0u64;
    while out.len() < len {
        n += 1;
        out.extend_from_slice(format!("{{\"id\": {n}, \"name\": \"item-{}\", \"ok\": true}}\n", n * 7919).as_bytes());
    }
    out.truncate(len);
    out
}

fn random(len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    getrandom::getrandom(&mut out).unwrap();
    out
}

fn stream(dir: &Path, data: &[u8], level: Option<i32>, chunk: usize) -> Streamed {
    let mut writer = StreamWriter::new(dir, level);
    for piece in data.chunks(chunk.max(1)) {
        writer.write(piece).unwrap();
    }
    writer.finish().unwrap()
}

fn file(streamed: Streamed) -> StreamedFile {
    match streamed {
        Streamed::File(file) => file,
        Streamed::Inline(bytes) => panic!("{} bytes should have gone to a file", bytes.len()),
    }
}

/// `(mode, size, typeof(value), value as an integer, filename)` of `key`'s row.
fn row(store: &Store, key: &str) -> (i64, i64, String, Option<i64>, Option<String>) {
    store
        .read(T, |conn| {
            conn.query_row(
                "SELECT mode, size, typeof(value), CASE WHEN typeof(value) = 'integer' THEN value END, filename
                 FROM cache WHERE key = ?1",
                [key],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
            )
            .map_err(|e| Error::from_sqlite(e, T))
        })
        .unwrap()
}

/// One statement inside a write transaction: how a test damages a row.
fn sql(store: &Store, statement: &str) {
    store.write(T, |_, conn| conn.execute(statement, []).map(drop).map_err(|e| Error::from_sqlite(e, T))).unwrap();
}

/// What the closure-taking reads (`get_with`, `peek`, `peekitem`, the locked `pop`) hand a decoder.
#[derive(Debug, PartialEq)]
enum Seen {
    Bytes(i64, Vec<u8>),
    Nothing(i64),
    Other(i64),
}

fn see(mode: i64, value: ValueRef<'_>) -> Result<Seen> {
    Ok(match value {
        ValueRef::Blob(bytes) => Seen::Bytes(mode, bytes.to_vec()),
        ValueRef::Null => Seen::Nothing(mode),
        _ => Seen::Other(mode),
    })
}

fn get(store: &Store, key: &str) -> Option<Seen> {
    store.get_with(T, key, NOW, |_| false, see).unwrap().map(|hit| hit.value)
}

fn value_files(dir: &Path) -> Vec<PathBuf> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().map(|e| e.unwrap()) {
        if entry.path().is_dir() {
            found.extend(std::fs::read_dir(entry.path()).unwrap().map(|e| e.unwrap().path()));
        }
    }
    found.sort();
    found
}

fn check(store: &Store, fix: bool) -> Vec<Finding> {
    let mut found = Vec::new();
    store.check(fix, T, &mut found).unwrap();
    found
}

#[test]
fn a_stream_that_shrinks_is_stored_as_a_frame_and_reads_back_at_every_level() {
    let dir = Scratch::new("levels");
    let store = open(&dir);
    let data = text(3 * HOLD + 123);
    for level in MIN_LEVEL..=MAX_LEVEL {
        let key = format!("k{level}");
        let streamed = file(stream(&dir.0, &data, Some(level), 300_000));
        let frame = streamed.frame().expect("text should have been compressed");
        assert_eq!(frame.length, data.len() as u64);
        assert_eq!(frame.size, streamed.size());
        assert!(frame.size * 3 < frame.length, "level {level}: {} of {}", frame.size, frame.length);
        assert!(store.commit_streamed(T, key.as_str(), &streamed, MODE_BYTES, false, None, None, NOW).unwrap());
        let (mode, size, kind, length, filename) = row(&store, &key);
        assert_eq!((mode, kind.as_str(), length), (MODE_ZSTD_BYTES, "integer", Some(data.len() as i64)));
        let path = dir.0.join(filename.unwrap());
        assert_eq!(std::fs::metadata(&path).unwrap().len(), u64::try_from(size).unwrap(), "size is the file's");
        assert!(get(&store, &key) == Some(Seen::Bytes(MODE_ZSTD_BYTES, data.clone())), "level {level}");
    }
    // What the cache charges is what is on disk.
    let on_disk: u64 = value_files(&dir.0).iter().map(|p| std::fs::metadata(p).unwrap().len()).sum();
    let charged: i64 = store
        .read(T, |c| c.query_row("SELECT size FROM state", [], |r| r.get(0)).map_err(|e| Error::from_sqlite(e, T)))
        .unwrap();
    assert_eq!(u64::try_from(charged).unwrap(), on_disk);
    assert_eq!(check(&store, false), vec![]);
}

#[test]
fn what_the_first_part_says_decides_and_small_values_are_never_frames() {
    let dir = Scratch::new("decision");
    std::fs::create_dir_all(&dir.0).unwrap();
    // Under the spill threshold: inline, whatever the level.
    for len in [0, 1, THRESHOLD - 1] {
        assert!(matches!(stream(&dir.0, &text(len), Some(3), 1_000), Streamed::Inline(bytes) if bytes == text(len)));
    }
    assert_eq!(value_files(&dir.0), Vec::<PathBuf>::new());
    // From the threshold up, a file: a frame if the data shrinks, the bytes themselves if not.
    for len in [THRESHOLD, THRESHOLD + 1, HOLD - 1, HOLD, HOLD + 1, 2 * HOLD + 5] {
        for chunk in [1_000, 70_000, HOLD, 5 * HOLD] {
            let shrinks = file(stream(&dir.0, &text(len), Some(3), chunk));
            assert_eq!(shrinks.frame().map(|f| f.length), Some(len as u64), "{len} bytes in chunks of {chunk}");
            let noise = file(stream(&dir.0, &random(len), Some(3), chunk));
            assert_eq!(noise.frame(), None, "{len} random bytes in chunks of {chunk}");
            assert_eq!(noise.size(), len as u64);
        }
    }
    // Without a level nothing is compressed.
    assert_eq!(file(stream(&dir.0, &text(2 * HOLD), None, 70_000)).frame(), None);
    // The first part decides for the whole value: noise then text is stored raw, text then noise
    // as a frame (which costs only time: zstd stores what it can't shrink).
    let mut noise_first = random(HOLD);
    noise_first.extend_from_slice(&text(2 * HOLD));
    assert_eq!(file(stream(&dir.0, &noise_first, Some(3), 100_000)).frame(), None);
    let mut text_first = text(HOLD);
    text_first.extend_from_slice(&random(2 * HOLD));
    let mixed = file(stream(&dir.0, &text_first, Some(3), 100_000));
    assert_eq!(mixed.frame().map(|f| f.length), Some(3 * HOLD as u64));
    drop(mixed);
    assert_eq!(value_files(&dir.0), Vec::<PathBuf>::new(), "every dropped stream removed its file");
}

#[test]
fn a_plain_set_compresses_only_when_asked_and_only_what_spills() {
    let dir = Scratch::new("plain");
    let store = open(&dir);
    let big = text(4 * THRESHOLD);
    let small = text(1_000);
    store.set(T, "raw", Value::Bytes { mode: MODE_BYTES, data: &big }, None, NOW).unwrap();
    store.set(T, "packed", Value::Packed { mode: MODE_BYTES, data: &big, level: DEFAULT_LEVEL }, None, NOW).unwrap();
    store.set(T, "small", Value::Packed { mode: MODE_BYTES, data: &small, level: DEFAULT_LEVEL }, None, NOW).unwrap();
    let noise = random(4 * THRESHOLD);
    store.set(T, "noise", Value::Packed { mode: MODE_BYTES, data: &noise, level: DEFAULT_LEVEL }, None, NOW).unwrap();
    assert!(store.add(T, "added", Value::Packed { mode: MODE_BYTES, data: &big, level: 1 }, None, NOW).unwrap());
    assert!(!store.add(T, "added", Value::Packed { mode: MODE_BYTES, data: &big, level: 1 }, None, NOW).unwrap());

    assert_eq!(row(&store, "raw").0, MODE_BYTES);
    let (mode, size, _, length, _) = row(&store, "packed");
    assert_eq!((mode, length), (MODE_ZSTD_BYTES, Some(big.len() as i64)));
    assert!(size * 3 < big.len() as i64);
    let (mode, _, kind, _, filename) = row(&store, "small");
    assert_eq!((mode, kind.as_str(), filename), (MODE_BYTES, "blob", None), "a small value stays inline");
    let (mode, size, kind, _, _) = row(&store, "noise");
    assert_eq!((mode, size, kind.as_str()), (MODE_BYTES, noise.len() as i64, "null"), "noise is stored as it is");
    assert_eq!(row(&store, "added").0, MODE_ZSTD_BYTES);

    assert!(get(&store, "raw") == Some(Seen::Bytes(MODE_BYTES, big.clone())));
    assert!(get(&store, "packed") == Some(Seen::Bytes(MODE_ZSTD_BYTES, big.clone())));
    assert!(get(&store, "small") == Some(Seen::Bytes(MODE_BYTES, small)));
    assert!(get(&store, "noise") == Some(Seen::Bytes(MODE_BYTES, noise)));
    assert_eq!(value_files(&dir.0).len(), 4, "the losing add left no file");
    assert_eq!(check(&store, false), vec![]);

    // An overwrite either way replaces the file and the mode.
    store.set(T, "packed", Value::Bytes { mode: MODE_BYTES, data: &big }, None, NOW).unwrap();
    store.set(T, "raw", Value::Packed { mode: MODE_BYTES, data: &big, level: 9 }, None, NOW).unwrap();
    assert_eq!((row(&store, "packed").0, row(&store, "raw").0), (MODE_BYTES, MODE_ZSTD_BYTES));
    assert_eq!(value_files(&dir.0).len(), 4);
    assert_eq!(check(&store, false), vec![]);
}

#[test]
fn every_opaque_mode_has_a_compressed_form_and_no_other_mode_does() {
    let dir = Scratch::new("modes");
    let store = open(&dir);
    let big = text(4 * THRESHOLD);
    for inner in 1..=5 {
        let key = format!("m{inner}");
        store.set(T, key.as_str(), Value::Packed { mode: inner, data: &big, level: 3 }, None, NOW).unwrap();
        let (mode, size, kind, length, _) = row(&store, &key);
        assert_eq!((mode, kind.as_str(), length), (8 + inner, "integer", Some(big.len() as i64)));
        assert_eq!((packed(inner), unpacked(mode)), (Some(mode), Some(inner)));
        assert!(size * 3 < big.len() as i64);
        // A decoder is told the row's mode and handed the value's own bytes.
        assert!(get(&store, &key) == Some(Seen::Bytes(mode, big.clone())));
        // Small, it is its own mode, inline.
        store.set(T, key.as_str(), Value::Packed { mode: inner, data: b"small", level: 3 }, None, NOW).unwrap();
        assert_eq!(row(&store, &key).0, inner);
    }
    assert_eq!((packed(MODE_STR), packed(MODE_MSGPACK)), (Some(9), Some(11)));
    // No number, and no mode this build doesn't know, is ever a frame: stored as it is.
    for odd in [0, 6, 7, 8, 9, 13, 16, -1] {
        assert_eq!(packed(odd), None, "mode {odd}");
        store.set(T, "odd", Value::Packed { mode: odd, data: &big, level: 3 }, None, NOW).unwrap();
        let (mode, size, kind, _, _) = row(&store, "odd");
        assert_eq!((mode, size, kind.as_str()), (odd, big.len() as i64, "null"), "mode {odd}");
    }
    for plain in [-1, 0, 1, 5, 7, 8, 14, 15, 16, 24, 26] {
        assert_eq!(unpacked(plain), None, "mode {plain}");
    }
    assert_eq!(check(&store, false), vec![]);
}

#[test]
fn every_read_path_inflates_and_pop_does_it_after_the_row_is_gone() {
    let dir = Scratch::new("paths");
    let store = open(&dir);
    let data = text(5 * THRESHOLD);
    let put = |key: &str| {
        store.set(T, key, Value::Packed { mode: MODE_BYTES, data: &data, level: 3 }, None, NOW + 1.0).unwrap()
    };
    put("a");
    let whole = Seen::Bytes(MODE_ZSTD_BYTES, data.clone());
    assert!(
        store.peekitem(T, true, NOW + 2.0, false, |_| false, see).unwrap().map(|hit| hit.value).as_ref()
            == Some(&whole)
    );
    assert!(
        store.peekitem(T, false, NOW + 2.0, false, |_| false, see).unwrap().map(|hit| hit.value).as_ref()
            == Some(&whole)
    );
    // The locked pop: the frame is read under the lock and inflated after it.
    match store.pop(T, "a", NOW + 2.0, |_| false).unwrap() {
        Pop::Removed(popped) => {
            assert_eq!(popped.mode, MODE_ZSTD_BYTES);
            assert!(popped.value_ref() == ValueRef::Blob(&data));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(value_files(&dir.0), Vec::<PathBuf>::new());
    assert!(matches!(store.pop(T, "a", NOW + 2.0, |_| false).unwrap(), Pop::Missing));
    // A refused mode is left alone, frame and all.
    put("b");
    assert!(matches!(store.pop(T, "b", NOW + 2.0, |mode| mode == MODE_ZSTD_BYTES).unwrap(), Pop::Refused { mode: 10 }));
    assert_eq!(
        store.get_with(T, "b", NOW + 2.0, |mode| mode == MODE_ZSTD_BYTES, see).unwrap().map(|h| h.value),
        Some(Seen::Nothing(MODE_ZSTD_BYTES))
    );
    assert_eq!(value_files(&dir.0).len(), 1);
    // Expiry, delete and clear treat it as any file row.
    assert!(get(&store, "b").is_some());
    assert!(store.delete(T, "b", NOW + 2.0).unwrap());
    assert_eq!(value_files(&dir.0), Vec::<PathBuf>::new());
    assert_eq!(check(&store, false), vec![]);
}

/// A decoder that takes the file itself, as the Python layer's does.
struct Direct;

impl Decode<(i64, Encoding, Option<Vec<u8>>)> for Direct {
    fn value(&mut self, mode: i64, _: ValueRef<'_>) -> Result<(i64, Encoding, Option<Vec<u8>>)> {
        Ok((mode, Encoding::Raw, None))
    }

    fn file(&mut self, mode: i64, file: OpenedFile) -> Result<Option<(i64, Encoding, Option<Vec<u8>>)>> {
        let Encoding::Zstd(Some(length)) = file.encoding() else { return Ok(Some((mode, file.encoding(), None))) };
        if file.len()?.is_none() {
            return Ok(None);
        }
        // In pieces, as a reader takes it, then the rest in one.
        let mut inflater = file.inflater()?;
        let mut value = vec![0u8; usize::try_from(length).unwrap()];
        let (first, rest) = value.split_at_mut(12_345);
        assert_eq!(file.inflate(&mut inflater, first, false)?, Inflated::Filled);
        assert_eq!(file.inflate(&mut inflater, rest, true)?, Inflated::Filled);
        // And whole.
        let mut again = vec![0u8; value.len()];
        assert_eq!(file.inflate_into(&mut again)?, Inflated::Filled);
        assert!(again == value);
        Ok(Some((mode, file.encoding(), Some(value))))
    }
}

#[test]
fn a_decoder_gets_the_open_file_with_its_recorded_length() {
    let dir = Scratch::new("direct");
    let store = open(&dir);
    let data = text(HOLD + 999);
    store.set(T, "k", Value::Packed { mode: MODE_BYTES, data: &data, level: 3 }, None, NOW).unwrap();
    let hit = store.get_decoded(T, "k", NOW, false, |_| false, Direct).unwrap().unwrap();
    assert_eq!(hit.value.0, MODE_ZSTD_BYTES);
    assert_eq!(hit.value.1, Encoding::Zstd(Some(data.len() as u64)));
    assert!(hit.value.2.as_deref() == Some(&data[..]));
    store.set(T, "raw", Value::Bytes { mode: MODE_BYTES, data: &data }, None, NOW).unwrap();
    let hit = store.get_decoded(T, "raw", NOW, false, |_| false, Direct).unwrap().unwrap();
    assert_eq!((hit.value.0, hit.value.1), (MODE_BYTES, Encoding::Raw));
}

#[test]
fn damage_is_a_value_that_cant_be_decoded_never_a_wrong_value_or_a_big_allocation() {
    let dir = Scratch::new("damage");
    let store = open(&dir);
    let data = text(4 * THRESHOLD);
    let reset = || {
        store.set(T, "k", Value::Packed { mode: MODE_BYTES, data: &data, level: 3 }, None, NOW).unwrap();
        let (_, size, _, _, filename) = row(&store, "k");
        (size, dir.0.join(filename.unwrap()))
    };
    let nothing = Some(Seen::Nothing(MODE_ZSTD_BYTES));

    // A recorded length that lies: too small, too big, huge, negative, or not an integer at all.
    for lie in
        ["0", "1", "262143", "262145", "1099511627776", "9223372036854775807", "-1", "'262144'", "X'00'", "1.5", "NULL"]
    {
        reset();
        sql(&store, &format!("UPDATE cache SET value = {lie} WHERE key = 'k'"));
        assert_eq!(get(&store, "k"), nothing, "value = {lie}");
        let seen = store.peekitem(T, true, NOW, false, |_| false, see).unwrap().map(|hit| hit.value);
        assert_eq!(seen, nothing, "peekitem, value = {lie}");
        match store.pop(T, "k", NOW, |_| false).unwrap() {
            Pop::Removed(popped) => assert!(popped.value_ref() == ValueRef::Null, "pop, value = {lie}"),
            other => panic!("pop, value = {lie}: {other:?}"),
        }
    }

    // A frame that is damaged, at the file's recorded size: the checksum, or zstd itself, says so.
    let (size, path) = reset();
    let packed = std::fs::read(&path).unwrap();
    for at in [0, 6, packed.len() / 2, packed.len() - 1] {
        let mut bad = packed.clone();
        bad[at] ^= 0x04;
        std::fs::write(&path, &bad).unwrap();
        assert_eq!(get(&store, "k"), nothing, "a flipped bit at {at}");
    }
    // Raw bytes where a frame should be.
    std::fs::write(&path, &data[..usize::try_from(size).unwrap()]).unwrap();
    assert_eq!(get(&store, "k"), nothing);
    // check() doesn't inflate: the file is there at its size, so it has nothing to say.
    assert_eq!(check(&store, false), vec![]);

    // A file of the wrong size is a missing file, as for any value (D-013): a miss, and the row goes.
    std::fs::write(&path, &packed[..packed.len() - 1]).unwrap();
    assert_eq!(get(&store, "k"), None);
    assert!(!store.contains(T, "k", NOW).unwrap(), "the row of a short file is removed");

    // A compressed row with no file, whatever its value column holds.
    reset();
    sql(&store, "UPDATE cache SET filename = NULL, value = X'0102' WHERE key = 'k'");
    assert_eq!(get(&store, "k"), nothing);
    assert_eq!(store.peekitem(T, true, NOW, false, |_| false, see).unwrap().map(|hit| hit.value), nothing);
    match store.pop(T, "k", NOW, |_| false).unwrap() {
        Pop::Removed(popped) => assert!(popped.value_ref() == ValueRef::Null),
        other => panic!("{other:?}"),
    }
}

#[test]
fn check_reports_a_compressed_row_that_isnt_one_and_fix_removes_it() {
    let dir = Scratch::new("check");
    let store = open(&dir);
    let data = text(4 * THRESHOLD);
    for key in ["good", "text", "negative", "nofile"] {
        store.set(T, key, Value::Packed { mode: MODE_BYTES, data: &data, level: 3 }, None, NOW).unwrap();
    }
    store.set(T, "plain", Value::Bytes { mode: MODE_BYTES, data: &data }, None, NOW).unwrap();
    store.set(T, "inline", Value::Bytes { mode: MODE_BYTES, data: b"small" }, None, NOW).unwrap();
    assert_eq!(check(&store, false), vec![]);

    sql(&store, "UPDATE cache SET value = 'long' WHERE key = 'text'");
    sql(&store, "UPDATE cache SET value = -5 WHERE key = 'negative'");
    sql(&store, "UPDATE cache SET filename = NULL WHERE key = 'nofile'");
    let found = check(&store, false);
    let columns: Vec<(&str, &str)> = found
        .iter()
        .filter_map(|f| match f {
            Finding::BadColumn { column, found, fixed: false, .. } => Some((*column, found.as_str())),
            _ => None,
        })
        .collect();
    assert!(columns.contains(&("value", "text")), "{found:?}");
    assert!(columns.contains(&("value", "a negative length")), "{found:?}");
    assert!(columns.contains(&("filename", "null, for a compressed value")), "{found:?}");
    assert_eq!(columns.len(), 3, "{found:?}");

    let fixed = check(&store, true);
    assert!(fixed.iter().filter(|f| matches!(f, Finding::BadColumn { fixed: true, .. })).count() == 3, "{fixed:?}");
    assert_eq!(check(&store, false), vec![]);
    for (key, live) in
        [("good", true), ("plain", true), ("inline", true), ("text", false), ("negative", false), ("nofile", false)]
    {
        assert_eq!(store.contains(T, key, NOW).unwrap(), live, "{key}");
    }
    // The file the edited row stopped naming is an unknown file, which `check` leaves alone while it
    // is young enough to belong to a write in flight.
    assert_eq!(value_files(&dir.0).len(), 3);
}
