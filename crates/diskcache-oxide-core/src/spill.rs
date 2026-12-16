//! Value files: values of [`THRESHOLD`] bytes or more live in their own file (04-design.md section 4).
//!
//! **Layout:** one level deep, `aa/<32 random hex>.val`, where `aa` is the name's first two
//! characters, so a store never has more than 256 value directories (plan 17). Nothing removes a
//! directory when a file in it goes; [`sweep`] removes the empty ones when a store's last handle is
//! released and after `clear()`.
//!
//! **Write:** the value goes to `aa/<hex>.tmp` with no lock or connection held. Inside the write
//! transaction the temp file is renamed to `.val` and the row is upserted pointing at it; the
//! replaced version's file is unlinked only after the commit (on a caller's thread, queued for the
//! deleter thread: `crate::deleter`). Names are never reused. A sweep can
//! remove `aa` between the write's `mkdir` and its `create_new`, so the write retries that step
//! (see [`PendingFile::write`]); once the `.tmp` exists the directory isn't empty and can't go.
//!
//! **Read:** read the row, then the file, with no transaction held. The file's length must equal the
//! row's `size` (no fsync, so a crash can leave a short file). A missing or short file means the
//! value was just overwritten (retry with the new row) or is truly gone (a miss, and the D-013
//! compare-and-delete). After [`OPTIMISTIC_ATTEMPTS`] tries a reader takes the row under the write
//! lock, opening its file or copying an inline value, so it can't keep losing to a fast writer
//! (D-016).
//!
//! **Names from the database** are checked before they become paths ([`value_path`]): a damaged row
//! reads as a miss and unlinks nothing, instead of reaching outside the cache directory.
// Plan 37: every filesystem call here goes through `crate::fsio` (clippy.toml lists the rest).
#![deny(clippy::disallowed_methods, clippy::disallowed_types)]

use std::ffi::OsString;
use std::fs::File;
use std::fs::Metadata;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io::{ErrorKind, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime};

use crate::{Error, Result, compress, fsio, gate};

/// Values this size or larger are stored in a value file (the conformance adapter's
/// `spill_threshold`).
pub const THRESHOLD: usize = 64 * 1024;

/// Optimistic read attempts before the locked fallback.
pub const OPTIMISTIC_ATTEMPTS: usize = 8;

/// Rounds of "make `aa`, create the temp file" before a write gives up on a directory that keeps
/// vanishing. Only a sweep removes one, and a sweep visits each directory once, so a writer loses a
/// round or two at most; the bound is for a pathological loop, not for traffic.
const CREATE_ROUNDS: usize = 64;

/// How old a value directory must be before the sweep on close may remove it. A directory's mtime
/// changes whenever an entry is added or removed, so this leaves alone any directory a writer or a
/// delete touched recently: no churn on hot directories (Michael, 2026-11-06). Not a safety
/// property: the write's retry is.
pub const SWEEP_MIN_AGE: Duration = Duration::from_secs(30);

/// How long a sweep may run. A placeholder until plan 17's step 4 measures how long one really
/// takes; a sweep cut short leaves the rest for the next.
pub const SWEEP_BUDGET: Duration = Duration::from_millis(100);
/// How long a `.tmp` must have gone unwritten before a sweep removes it as a dead writer's leftover
/// (plan 19). A live `.tmp` lasts one operation: the write of the data, then at most one wait for the
/// write lock, bounded by the handle's `timeout`, before `commit_name` renames it. An hour is far past
/// any sensible timeout. The trade: a live writer that goes an hour without touching its file (paused,
/// or waiting past an hour on the lock) loses it, its `commit_name` fails, and its write raises an
/// I/O error with nothing stored.
pub const TMP_MIN_AGE: Duration = Duration::from_secs(3_600);

/// A value file created for a write, not yet committed.
#[derive(Debug)]
pub struct PendingFile {
    /// Relative to the cache directory, as stored in the `filename` column (`aa/<hex>.val`).
    pub relative: String,
    tmp: PathBuf,
    val: PathBuf,
    frame: Option<Frame>,
    /// When the temp file was made, so the commit knows whether its mtime is still fresh.
    made: SystemTime,
}

/// What a value file that holds a zstd frame needs its row to say: the file's length on disk (the
/// row's `size`) and the value's own length (its `value`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Frame {
    pub size: u64,
    pub length: u64,
}

impl PendingFile {
    /// Writes `data` to a new temp file under `directory`, with the interpreter released.
    pub fn write(directory: &Path, data: &[u8]) -> Result<Self> {
        Self::write_named(directory, &random_hex()?, data)
    }

    /// [`PendingFile::write`], compressed at `level` if the start of `data` is worth it (the test a
    /// streamed write makes, by the same writer); otherwise the file holds `data` itself.
    pub fn write_packed(directory: &Path, data: &[u8], level: i32) -> Result<Self> {
        let mut writer = StreamWriter::new(directory, Some(level));
        writer.whole = Some(data.len() as u64);
        for chunk in data.chunks(compress::HOLD) {
            writer.write(chunk)?;
        }
        match writer.finish()? {
            Streamed::File(file) => Ok(file.release()),
            // Only for data under the spill threshold, which no caller passes.
            Streamed::Inline(_) => Self::write(directory, data),
        }
    }

    /// `Some` if the file holds a zstd frame instead of the value's own bytes.
    #[must_use]
    pub fn frame(&self) -> Option<Frame> {
        self.frame
    }

    /// [`PendingFile::write`] with the name given: 32 lowercase hex characters. Tests use it to put
    /// several files in one directory.
    ///
    /// Each round makes `directory/aa` (0700, non-recursive) and then creates the temp file in it.
    /// `AlreadyExists` from the `mkdir` means go on, with no `stat` (one would race a sweep). Its
    /// `NotFound` is terminal: with a non-recursive `mkdir` that means the cache directory itself is
    /// gone, and nothing in oxide removes it, so the write fails instead of re-creating the tree. A
    /// `NotFound` from the create (or macOS's `EINVAL`, [`directory_vanished`]) means a sweep removed
    /// `aa` after the `mkdir`: the round starts
    /// again, up to [`CREATE_ROUNDS`]. A directory this call made is removed again if the write
    /// fails, so a failed create leaves nothing behind (if another file took it meanwhile, the
    /// `rmdir` fails and it stays).
    pub(crate) fn write_named(directory: &Path, hex: &str, data: &[u8]) -> Result<Self> {
        debug_assert!(is_hex(hex, 32), "a value file's name is 32 lowercase hex characters: {hex:?}");
        let dir_name = &hex[0..2];
        let parent = directory.join(dir_name);
        let relative = format!("{dir_name}/{hex}.val");
        let pending = Self {
            relative,
            tmp: parent.join(format!("{hex}.tmp")),
            val: parent.join(format!("{hex}.val")),
            frame: None,
            made: SystemTime::now(),
        };
        let outcome = gate::run_blocking(|| create_in(&parent, &pending.tmp, data, false));
        outcome.map_err(|(path, source)| io_error(&path, source))?;
        Ok(pending)
    }

    /// Renames the temp file into place. Called inside the write transaction (under the write
    /// lock); safe to call again if a retried attempt already did it. Same directory, which the
    /// temp file keeps non-empty, so a sweep can't take it. On Windows a sweep's `rmdir` attempt on
    /// the directory makes the rename a sharing violation for a moment, so that's retried briefly.
    /// Every call here runs with the interpreter released ([`fsio`]), and the usual commit makes
    /// one: a file stalled in the kernel under the write lock holds the lock, but stops no other
    /// thread (plan 37).
    pub fn commit_name(&self) -> Result<()> {
        match fsio::rename(&self.tmp, &self.val) {
            Ok(()) => {
                // A rename keeps the temp file's mtime, so an old one is refreshed: `check()` leaves
                // alone a file no row names until it has been idle for `TMP_MIN_AGE`, and a write in
                // flight for longer than that (a long timeout, a long transaction) must still count
                // as fresh. A file made within `REFRESH_EVERY` is fresh already, and is left alone:
                // one call under the lock instead of three (plan 37, decision 3).
                // Wall-clock time, as the file's mtime is: `Instant` stops while a Mac sleeps.
                if self.made.elapsed().unwrap_or(REFRESH_EVERY) >= REFRESH_EVERY {
                    let _ = fsio::touch_path(&self.val);
                }
                Ok(())
            }
            // Already renamed by an earlier attempt whose commit didn't get through. Refreshed
            // again, since the wait for the write lock since then may have been a long one.
            Err(e) if e.kind() == ErrorKind::NotFound && fsio::exists(&self.val) => {
                let _ = fsio::touch_path(&self.val);
                Ok(())
            }
            Err(e) => Err(io_error(&self.tmp, e)),
        }
    }

    /// Removes both names after a write that didn't commit.
    pub fn discard(&self) {
        // One release for both names.
        let _ = fsio::remove_files(&[&self.tmp, &self.val]);
    }
}

/// The rounds of [`PendingFile::write_named`], handing back the file still open for a writer that
/// has more to add. On failure, the path the error is about. With `confirm`, the new file's name is
/// looked up again before `data` is written, and a name that isn't there counts as a lost round: a
/// streamed write is about to put far more than `data` behind it, and on macOS a create that races a
/// sweep's `rmdir` can succeed in a directory that is already gone.
fn create_in(
    parent: &Path,
    tmp: &Path,
    data: &[u8],
    confirm: bool,
) -> std::result::Result<File, (PathBuf, std::io::Error)> {
    let mut made = false;
    let mut round = 0;
    let outcome = loop {
        round += 1;
        #[cfg(test)]
        hooks::count_round();
        match fsio::create_dir(parent) {
            Ok(()) => made = true,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => {}
            // Windows: `aa` is delete-pending (see `directory_vanished`); it goes when the handle
            // that was open at the `rmdir` closes, so try the round again.
            Err(e) if crate::os_error::is_delete_pending(&e) && round < CREATE_ROUNDS => {
                pause_after_a_lost_round();
                continue;
            }
            Err(e) => break Err((parent.to_path_buf(), e)),
        }
        // Only the create's error can mean a sweep took `aa`; once the file exists the directory
        // isn't empty, so a failed write is terminal (and never rewrites a large value).
        #[cfg(test)]
        let created = hooks::create(parent).unwrap_or_else(|| create_new(tmp));
        #[cfg(not(test))]
        let created = create_new(tmp);
        #[cfg(test)]
        if created.is_ok() {
            hooks::created(tmp);
        }
        match created {
            Ok(_) if confirm && round < CREATE_ROUNDS && !fsio::exists(tmp) => pause_after_a_lost_round(),
            Ok(mut file) => break write_into(&mut file, tmp, data).map(|()| file).map_err(|e| (tmp.to_path_buf(), e)),
            Err(e) if directory_vanished(&e) && round < CREATE_ROUNDS => pause_after_a_lost_round(),
            Err(e) => break Err((tmp.to_path_buf(), e)),
        }
    };
    if outcome.is_err() && made {
        let _ = fsio::remove_dir(parent);
    }
    outcome
}

/// How long a streamed write's file may go without its mtime being set again. Well inside
/// [`TMP_MIN_AGE`], so a sweep never takes the file of a stream that is still delivering. Counted on
/// a clock that stops while the machine sleeps (the file's age doesn't), so a stream that slept for
/// over an hour can lose its file to another process's sweep; it finds out at its next refresh and
/// fails cleanly.
pub const REFRESH_EVERY: Duration = Duration::from_mins(10);

/// The process a streamed write began in. A forked child holds copies of the writer and its file
/// description; it must neither write on (parent and child share one file offset) nor unlink the
/// file, which is the parent's. The pid is checked beside the gate's generation so a fork the
/// hooks missed is still caught.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Born {
    generation: u64,
    pid: u32,
}

impl Born {
    fn now() -> Self {
        Self { generation: gate::generation(), pid: std::process::id() }
    }

    fn here(self) -> bool {
        self == Self::now()
    }

    fn check(self) -> Result<()> {
        if self.here() { Ok(()) } else { Err(Error::StreamForked) }
    }
}

/// Sets `file`'s mtime to now, with the interpreter released ([`fsio::touch`]).
fn touch(file: &File) {
    fsio::touch(file);
}

/// Takes a value of unknown length in chunks. The first bytes stay in memory; a source that ends
/// before [`THRESHOLD`] comes back as bytes ([`Streamed::Inline`]) and no file is ever made. Past
/// the hold the bytes go to a temp file, as [`PendingFile::write`] makes one, with the interpreter
/// released for every write. No lock, connection or gate level is held between chunks.
///
/// With a compression level the hold is [`compress::HOLD`], and what is held decides how the file
/// is written: as one zstd frame if those bytes shrink enough ([`compress::is_worth`]), else as the
/// bytes themselves from the start. A wrong "compress" costs only time (zstd stores what it can't
/// shrink); a wrong "raw" only space.
#[derive(Debug)]
pub struct StreamWriter {
    directory: PathBuf,
    level: Option<i32>,
    hold: usize,
    held: Vec<u8>,
    /// Bytes taken so far: the value's length.
    taken: u64,
    /// The value's length, when it is known before the frame starts: a value passed whole, or a
    /// stream that ended inside the hold.
    whole: Option<u64>,
    spool: Option<Spool>,
    refreshed: Instant,
    refresh_every: Duration,
    born: Born,
    failed: bool,
}

/// A stream that never finished (its source raised, or a write failed) closes its file and discards
/// it with the interpreter released, as every written file is closed (plan 37): a close of a file
/// just written can stall like any metadata call.
impl Drop for StreamWriter {
    fn drop(&mut self) {
        if let Some(spool) = self.spool.take() {
            spool.abandon();
        }
    }
}

/// The temp file a stream is writing, and the frame if it is writing one.
#[derive(Debug)]
struct Spool {
    streamed: StreamedFile,
    file: File,
    deflater: Option<compress::Deflater>,
}

impl Spool {
    /// Closes the file and discards it ([`StreamedFile`]'s drop), in one release.
    fn abandon(self) {
        let Self { streamed, file, .. } = self;
        fsio::batch(|| {
            fsio::close(file);
            drop(streamed);
        });
    }

    /// Adds `chunk` to the file, and says how many bytes that put on disk.
    fn put(&mut self, chunk: &[u8]) -> std::io::Result<u64> {
        let Some(deflater) = &mut self.deflater else {
            self.file.write_all(chunk)?;
            return Ok(chunk.len() as u64);
        };
        let mut written = 0;
        let file = &mut self.file;
        deflater.write(chunk, &mut |piece| {
            written += piece.len() as u64;
            file.write_all(piece)
        })?;
        Ok(written)
    }

    /// Ends the frame, if there is one.
    fn end(&mut self) -> std::io::Result<u64> {
        let Some(deflater) = &mut self.deflater else { return Ok(0) };
        let mut written = 0;
        let file = &mut self.file;
        deflater.finish(&mut |piece| {
            written += piece.len() as u64;
            file.write_all(piece)
        })?;
        Ok(written)
    }
}

/// The start of a frame for `held` at `level`, with the compressor to carry it on, or `None` if
/// those bytes don't shrink enough to be worth a frame.
fn start_frame(level: i32, held: &[u8], whole: Option<u64>) -> std::io::Result<Option<(compress::Deflater, Vec<u8>)>> {
    let mut deflater = compress::Deflater::new(level, whole)?;
    let mut start = Vec::new();
    let mut sink = |piece: &[u8]| {
        start.try_reserve(piece.len()).map_err(|_| std::io::Error::from(ErrorKind::OutOfMemory))?;
        start.extend_from_slice(piece);
        Ok(())
    };
    deflater.write(held, &mut sink)?;
    // Ends the block, so `start` is everything `held` costs. The frame goes on after it.
    deflater.flush(&mut sink)?;
    Ok(compress::is_worth(held.len(), start.len()).then_some((deflater, start)))
}

/// What a [`StreamWriter`] collected.
#[derive(Debug)]
pub enum Streamed {
    /// Fewer bytes than the writer's hold: the value itself.
    Inline(Vec<u8>),
    /// A written temp file, ready for `Store::commit_streamed`.
    File(StreamedFile),
}

/// A temp file a stream finished writing, with its length. Dropping it removes the file (both of
/// its names) unless `Store::commit_streamed` said its commit took it, so every way out of a streamed
/// write that isn't a commit, an exception part-way included, leaves nothing behind. In a forked
/// child the drop removes nothing: the file is the parent's.
#[derive(Debug)]
pub struct StreamedFile {
    pending: PendingFile,
    size: u64,
    born: Born,
    armed: std::sync::atomic::AtomicBool,
}

impl StreamedFile {
    /// The file, for the commit to rename.
    #[must_use]
    pub fn pending(&self) -> &PendingFile {
        &self.pending
    }

    /// Its length on disk, in bytes.
    #[must_use]
    pub fn size(&self) -> u64 {
        self.size
    }

    /// `Some` if the file holds a zstd frame instead of the value's own bytes.
    #[must_use]
    pub fn frame(&self) -> Option<Frame> {
        self.pending.frame
    }

    /// The file as a plain [`PendingFile`], for a write that settles it itself: dropping this no
    /// longer removes anything.
    fn release(mut self) -> PendingFile {
        *self.armed.get_mut() = false;
        PendingFile {
            relative: std::mem::take(&mut self.pending.relative),
            tmp: std::mem::take(&mut self.pending.tmp),
            val: std::mem::take(&mut self.pending.val),
            frame: self.pending.frame,
            made: self.pending.made,
        }
    }

    /// Called at the start of every commit attempt: refuses in a forked child, and sets the file's
    /// mtime again under whichever name it has. A streamed write can't be written again for a
    /// retry, so between attempts its file waits as a `.tmp`, or as a `.val` no row names after a
    /// rename whose commit timed out, and must not age into a sweep's reach.
    pub(crate) fn begin_attempt(&self) -> Result<()> {
        self.born.check()?;
        // One release for both tries.
        fsio::batch(|| {
            for path in [&self.pending.tmp, &self.pending.val] {
                if fsio::touch_path(path) {
                    break;
                }
            }
        });
        Ok(())
    }

    /// Refuses in a forked child. For the commit to call inside its transaction, with the gate held.
    pub(crate) fn check_process(&self) -> Result<()> {
        self.born.check()
    }

    /// The commit took the file: a row names it now, and dropping this removes nothing. Only
    /// `Store::commit_streamed` says so, when its transaction has committed, so no caller can
    /// forget to (and lose a committed value's file) or say it early.
    pub(crate) fn keep(&self) {
        self.armed.store(false, std::sync::atomic::Ordering::Release);
    }

    /// Whether `path` is the name the commit gives this file.
    pub(crate) fn is_at(&self, path: &Path) -> bool {
        self.pending.val == path
    }
}

impl Drop for StreamedFile {
    fn drop(&mut self) {
        if *self.armed.get_mut() && self.born.here() {
            self.pending.discard();
        }
    }
}

impl StreamWriter {
    /// A writer for a value going under `directory`, stored as it comes, or with a `level`
    /// ([`compress::MIN_LEVEL`] to [`compress::MAX_LEVEL`]) compressed if it is worth it.
    #[must_use]
    pub fn new(directory: &Path, level: Option<i32>) -> Self {
        Self {
            directory: directory.to_path_buf(),
            level,
            hold: if level.is_some() { compress::HOLD } else { THRESHOLD },
            held: Vec::new(),
            taken: 0,
            whole: None,
            spool: None,
            refreshed: Instant::now(),
            refresh_every: REFRESH_EVERY,
            born: Born::now(),
            failed: false,
        }
    }

    /// Adds `chunk`. An error ends the stream: every later `write` and the `finish` fail too, so a
    /// caller that swallowed the error can't go on to commit a value with a hole in it, and the
    /// temp file, if one was made, is removed when the writer is dropped.
    pub fn write(&mut self, chunk: &[u8]) -> Result<()> {
        self.usable()?;
        let outcome = self.add(chunk);
        self.failed = outcome.is_err();
        outcome
    }

    /// Refuses in a forked child, and after an earlier error.
    fn usable(&self) -> Result<()> {
        self.born.check()?;
        if self.failed {
            return Err(io_error(&self.directory, std::io::Error::other("this streamed write already failed")));
        }
        Ok(())
    }

    fn add(&mut self, mut chunk: &[u8]) -> Result<()> {
        self.taken = self.taken.saturating_add(chunk.len() as u64);
        if self.spool.is_none() {
            // Exactly the hold is held, whatever the chunks' sizes, so what decides between a frame
            // and raw bytes doesn't depend on how the source cut its data.
            let (head, rest) = chunk.split_at(chunk.len().min(self.hold - self.held.len()));
            self.held.try_reserve(head.len()).map_err(|_| io_error(&self.directory, ErrorKind::OutOfMemory.into()))?;
            self.held.extend_from_slice(head);
            if self.held.len() < self.hold {
                return Ok(());
            }
            chunk = rest;
            self.create()?;
        }
        let Some(spool) = &mut self.spool else { return Ok(()) };
        if !chunk.is_empty() {
            let written = gate::run_blocking(|| spool.put(chunk))
                .map_err(|source| io_error(&spool.streamed.pending.tmp, source))?;
            spool.streamed.size = spool.streamed.size.saturating_add(written);
        }
        if self.refreshed.elapsed() >= self.refresh_every {
            self.refreshed = Instant::now();
            // A sweep that took the file anyway (a source silent for over an hour) must stop the
            // stream here, not let it write on into an unlinked file. One release for both calls.
            let (file, tmp) = (&spool.file, &spool.streamed.pending.tmp);
            if let Err(source) = fsio::batch(|| {
                touch(file);
                fsio::symlink_metadata(tmp)
            }) {
                return Err(io_error(&spool.streamed.pending.tmp, source));
            }
        }
        Ok(())
    }

    /// Makes the temp file and moves the held bytes into it: as the start of a frame if the writer
    /// compresses and they are worth it, else as they are.
    fn create(&mut self) -> Result<()> {
        let hex = random_hex()?;
        let dir_name = &hex[0..2];
        let parent = self.directory.join(dir_name);
        let relative = format!("{dir_name}/{hex}.val");
        let pending = PendingFile {
            relative,
            tmp: parent.join(format!("{hex}.tmp")),
            val: parent.join(format!("{hex}.val")),
            frame: None,
            made: SystemTime::now(),
        };
        let held = std::mem::take(&mut self.held);
        let (level, whole) = (self.level, self.whole);
        let tmp = &pending.tmp;
        let made = gate::run_blocking(|| {
            let frame = match level {
                Some(level) => start_frame(level, &held, whole).map_err(|source| (tmp.clone(), source))?,
                None => None,
            };
            match frame {
                Some((deflater, start)) => {
                    create_in(&parent, tmp, &start, true).map(|file| (file, Some(deflater), start.len()))
                }
                None => create_in(&parent, tmp, &held, true).map(|file| (file, None, held.len())),
            }
        });
        let (file, deflater, size) = match made {
            Ok(made) => made,
            Err((path, source)) => return Err(io_error(&path, source)),
        };
        let streamed = StreamedFile { pending, size: size as u64, born: self.born, armed: true.into() };
        self.spool = Some(Spool { streamed, file, deflater });
        self.refreshed = Instant::now();
        Ok(())
    }

    /// Ends the stream: the bytes themselves if there were fewer than [`THRESHOLD`], else the
    /// written file, its frame ended if it holds one and its handle closed (Windows won't rename a
    /// file that is open without delete sharing).
    pub fn finish(mut self) -> Result<Streamed> {
        self.usable()?;
        if self.spool.is_none() {
            if self.held.len() < THRESHOLD {
                return Ok(Streamed::Inline(std::mem::take(&mut self.held)));
            }
            // A compressing writer's hold is past the threshold: the whole value is in hand.
            self.whole = Some(self.held.len() as u64);
            self.create()?;
        }
        let Some(mut spool) = self.spool.take() else {
            return Err(io_error(&self.directory, ErrorKind::Other.into()));
        };
        let written = match gate::run_blocking(|| spool.end()) {
            Ok(written) => written,
            Err(source) => {
                let error = io_error(&spool.streamed.pending.tmp, source);
                spool.abandon();
                return Err(error);
            }
        };
        let Spool { mut streamed, file, deflater } = spool;
        streamed.size = streamed.size.saturating_add(written);
        if deflater.is_some() {
            streamed.pending.frame = Some(Frame { size: streamed.size, length: self.taken });
        }
        fsio::close(file);
        Ok(Streamed::File(streamed))
    }

    /// Tests: a refresh on the next chunk, without waiting ten minutes.
    #[cfg(test)]
    pub(crate) fn refresh_every(&mut self, every: Duration) {
        self.refresh_every = every;
    }
}

/// Nothing on Unix: a lost round there means the directory really went, and the next `mkdir`
/// makes it again at once.
#[cfg(not(windows))]
fn pause_after_a_lost_round() {}

/// 1 ms on Windows, so at most about [`CREATE_ROUNDS`] ms in all: a lost round there usually means
/// `aa` is delete-pending, which lasts until the handle that was open at the `rmdir` closes. When
/// that's another process's (antivirus, the indexer, a sweep elsewhere), immediate retries can
/// spend every round inside the window (seen in `writers_racing_a_sweeper_in_one_directory`).
#[cfg(windows)]
fn pause_after_a_lost_round() {
    std::thread::sleep(Duration::from_millis(1));
}

/// Whether a create in a value directory failed because a sweep removed the directory under it.
/// `ENOENT` on Linux; macOS's APFS can also answer `EINVAL` when the directory goes during the
/// create's lookup (seen in `writers_racing_a_sweeper_in_one_directory_never_fail`). On Windows
/// (plan 25, R-H4) `RemoveDirectoryW` leaves a directory another handle has open delete-pending
/// until that handle closes: its `mkdir` answers `ERROR_ALREADY_EXISTS` and a create inside it
/// `ERROR_PATH_NOT_FOUND`, which is `NotFound` (seen on Windows 10 22H2); `ERROR_ACCESS_DENIED`
/// and `ERROR_DELETE_PENDING` are retried too. Retrying an `EINVAL` or an access denial with
/// another cause costs at most [`CREATE_ROUNDS`] quick failures.
fn directory_vanished(error: &std::io::Error) -> bool {
    error.kind() == ErrorKind::NotFound
        || crate::os_error::is_vanished_directory_code(error)
        || crate::os_error::is_delete_pending(error)
}

/// Creates `path`, which must not exist. A failed create removes nothing, since whatever holds that
/// name isn't this call's.
fn create_new(path: &Path) -> std::io::Result<File> {
    fsio::create_new(path)
}

/// Writes `data` to the file just created at `path`. A write that fails partway removes the file:
/// the caller gets no [`PendingFile`] to discard, and no row or total will ever count it.
fn write_into(file: &mut File, path: &Path, data: &[u8]) -> std::io::Result<()> {
    file.write_all(data).inspect_err(|_| {
        let _ = fsio::remove_file(path);
    })
}

/// Whether `name` is a value or temp file oxide writes in the value directory named `prefix`:
/// `<32 hex>.val` or `<32 hex>.tmp`, starting with `prefix` (the rule [`value_path`] applies).
#[must_use]
pub fn is_value_file_name(name: &str, prefix: &str) -> bool {
    let stem = name.strip_suffix(".val").or_else(|| name.strip_suffix(".tmp"));
    stem.is_some_and(|stem| is_hex(stem, 32) && stem.starts_with(prefix))
}

/// The path of a value file named `relative` in the database, or `None` if the name isn't one this
/// module writes: exactly `aa/<32 hex>.val`, lowercase, with `aa` the hex's first two characters.
/// `Path::join` follows absolute paths and `..`, so a damaged row must never reach it unchecked.
#[must_use]
pub fn value_path(directory: &Path, relative: &str) -> Option<PathBuf> {
    let (dir_name, file_name) = relative.split_once('/')?;
    let hex = file_name.strip_suffix(".val")?;
    (is_hex(dir_name, 2) && is_hex(hex, 32) && hex.starts_with(dir_name))
        .then(|| directory.join(dir_name).join(file_name))
}

/// Whether `s` is exactly `len` lowercase hex characters.
pub(crate) fn is_hex(s: &str, len: usize) -> bool {
    s.len() == len && s.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Removes the empty value directories in a store's `directory`, until `deadline`. Visits only
/// entries named exactly two lowercase hex characters, starting at the `start`-th (modulo their
/// count, in name order) and wrapping, so a sweep cut short leaves the rest for a later one with no
/// state kept. With a `min_age`, skips a directory modified less than that long ago (a future
/// mtime, or one it can't read, counts as young). In each directory old enough it first removes the
/// temp files a dead writer left (`<32 hex>.tmp` under its own directory's prefix, a regular file,
/// unwritten for [`TMP_MIN_AGE`]; never a `.val`, and never a young `.tmp`, which may be another
/// process's write in flight), then calls `rmdir`, which removes nothing but an empty directory,
/// never recursively (an old two-level `aa/bb` keeps `aa` non-empty). Never fails; an already-passed
/// `deadline` removes nothing.
///
/// Run by a store's last release and after `clear()`, with no gate level held and the interpreter
/// released (plan 17, 4.2). Not for a `FanoutCache` root: each shard is its own store.
pub fn sweep(directory: &Path, deadline: Instant, min_age: Duration, start: usize) {
    if Instant::now() >= deadline {
        return;
    }
    let Ok(entries) = fsio::read_dir(directory) else { return };
    let mut names: Vec<OsString> = entries
        .filter_map(std::result::Result::ok)
        .map(|entry| entry.file_name())
        .filter(|name| name.to_str().is_some_and(|name| is_hex(name, 2)))
        .collect();
    if names.is_empty() {
        return;
    }
    names.sort_unstable();
    let first = start % names.len();
    let now = SystemTime::now();
    for name in names[first..].iter().chain(&names[..first]) {
        if Instant::now() >= deadline {
            return;
        }
        let path = directory.join(name);
        if !min_age.is_zero() && !old_enough(&path, now, min_age) {
            continue;
        }
        // After the age check, so a young directory costs one `lstat`, and a quiet one holding only
        // a dead temp file goes in this pass (the unlink refreshes its mtime, but the decision is made).
        remove_dead_temp_files(&path, now);
        let _ = fsio::remove_dir(&path);
    }
}

/// Removes the `<32 hex>.tmp` regular files in `dir` that no writer has touched for [`TMP_MIN_AGE`]
/// (plan 19). Nothing else: not a `.val`, not a young `.tmp`, not a link or a directory of that
/// name, and a directory it can't read is left alone.
fn remove_dead_temp_files(dir: &Path, now: SystemTime) {
    let Ok(entries) = fsio::read_dir(dir) else { return };
    let Some(prefix) = dir.file_name().and_then(|name| name.to_str()) else { return };
    for entry in entries.filter_map(std::result::Result::ok) {
        let name = entry.file_name();
        let Some(stem) = name.to_str().and_then(|name| name.strip_suffix(".tmp")) else { continue };
        // The same rule as `value_path`: oxide only ever writes a file under its own prefix.
        if !is_hex(stem, 32) || !stem.starts_with(prefix) {
            continue;
        }
        let path = dir.join(&name);
        let dead = fsio::symlink_metadata(&path)
            .ok()
            .filter(Metadata::is_file)
            .and_then(|meta| meta.modified().ok())
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age >= TMP_MIN_AGE);
        if dead {
            let _ = fsio::remove_file(&path);
        }
    }
}

/// Whether `path` is a directory (not a link to one) last modified at least `min_age` before `now`.
fn old_enough(path: &Path, now: SystemTime, min_age: Duration) -> bool {
    fsio::symlink_metadata(path)
        .ok()
        .filter(Metadata::is_dir)
        .and_then(|meta| meta.modified().ok())
        .and_then(|modified| now.duration_since(modified).ok())
        .is_some_and(|age| age >= min_age)
}

/// A random place for a sweep to start, so successive sweeps cut short cover the whole directory.
#[must_use]
pub fn sweep_start() -> usize {
    // Truncation is fine: any bits will do.
    #[allow(clippy::cast_possible_truncation)]
    let start = RandomState::new().build_hasher().finish() as usize;
    start
}

/// Reads a value file whose row says it holds `size` bytes. `Ok(None)` if it's missing or its
/// length doesn't match (treated alike: the value isn't readable from this file), or if `relative`
/// isn't a name this module writes ([`value_path`]).
pub fn read(directory: &Path, relative: &str, size: i64) -> Result<Option<Vec<u8>>> {
    let Some(path) = value_path(directory, relative) else { return Ok(None) };
    match open_value_file(&path) {
        Ok(file) => read_open(&file, &path, size),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_error(&path, e)),
    }
}

/// Whether a failed [`read`] can mean its file is delete-pending (Windows only, plan 25 R-H4): an
/// overwrite's delete while another handle had the file open. Only the caller can tell that from a
/// real denial, by reading the row again: a changed row means the file was replaced.
#[must_use]
pub fn may_be_delete_pending(error: &Error) -> bool {
    matches!(error, Error::Io { source, .. } if crate::os_error::is_delete_pending(source))
}

/// Opens a value file for reading. Windows: another program holding it without read sharing (a
/// backup tool, some scanners) makes the open a sharing violation for a moment, which is waited out
/// with the interpreter released (plan 25, R-M7).
fn open_value_file(path: &Path) -> std::io::Result<File> {
    fsio::open_read(path)
}

/// Opens a value file (for the locked fallback, which reads it after releasing the lock).
pub fn open(directory: &Path, relative: &str) -> Result<Option<(File, PathBuf)>> {
    let Some(path) = value_path(directory, relative) else { return Ok(None) };
    match open_value_file(&path) {
        Ok(file) => Ok(Some((file, path))),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_error(&path, e)),
    }
}

/// A value file a read opened and hasn't read yet, with the length its row gives it. The length is
/// unchecked until one of the methods compares it with the file: the row is untrusted.
#[derive(Debug)]
pub struct OpenedFile {
    file: File,
    path: PathBuf,
    size: i64,
    encoding: Encoding,
    /// The file's length when it was opened. Value files are never written after their commit, so
    /// this is its length for good: taken in the open's own release (plan 37, decision 2c).
    on_disk: u64,
}

/// How a value file holds its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Encoding {
    /// The value's own bytes.
    Raw,
    /// One zstd frame, with the value's length as its row records it: `None` if the row's `value`
    /// column isn't a length, which makes the row damaged, not the file missing.
    Zstd(Option<u64>),
}

/// A whole value read from its file ([`OpenedFile::read_value`]).
#[derive(Debug, PartialEq, Eq)]
pub enum Whole {
    Bytes(Vec<u8>),
    /// The file doesn't have the length its row gives it: replaced, or never completed. A read
    /// treats that as a file that is missing (D-013).
    Short,
    /// The file has its length but isn't the frame its row describes.
    Damaged,
}

/// How inflating part of a frame went ([`OpenedFile::inflate`], [`OpenedFile::inflate_into`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Inflated {
    /// The buffer is full of the value's bytes.
    Filled,
    /// As [`Whole::Short`].
    Short,
    /// As [`Whole::Damaged`]. Bytes already handed out from this frame can't be trusted: the
    /// checksum is only checked at its end.
    Damaged,
}

impl OpenedFile {
    /// Opens the value file a row names. `Ok(None)` if it's missing or `relative` isn't a name this
    /// module writes ([`value_path`]).
    pub fn open(directory: &Path, relative: &str, size: i64, encoding: Encoding) -> Result<Option<Self>> {
        let Some(path) = value_path(directory, relative) else { return Ok(None) };
        match fsio::open_read_len(&path) {
            Ok((file, on_disk)) => Ok(Some(Self { file, path, size, encoding, on_disk })),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
            Err(e) => Err(io_error(&path, e)),
        }
    }

    /// How the file holds its value.
    #[must_use]
    pub fn encoding(&self) -> Encoding {
        self.encoding
    }

    /// The value, whole and in memory, inflated if the file holds a frame: into a buffer that grows
    /// with the data and never past the recorded length, so nothing is allocated on a row's word.
    pub fn read_value(&self) -> Result<Whole> {
        let length = match self.encoding {
            Encoding::Raw => return Ok(self.read()?.map_or(Whole::Short, Whole::Bytes)),
            Encoding::Zstd(length) => length,
        };
        let Some(size) = self.len()? else { return Ok(Whole::Short) };
        let Some(length) = length else { return Ok(Whole::Damaged) };
        match gate::run_blocking(|| compress::inflate_growing(&self.file, size, length)) {
            Ok(value) => Ok(Whole::Bytes(value)),
            Err(error) => self.inflated(error).map(|outcome| match outcome {
                Inflated::Short => Whole::Short,
                Inflated::Filled | Inflated::Damaged => Whole::Damaged,
            }),
        }
    }

    /// Inflates the whole frame into `buf`, which the caller made exactly the recorded length long
    /// after [`OpenedFile::len`] agreed with the row. With the interpreter released.
    pub fn inflate_into(&self, buf: &mut [u8]) -> Result<Inflated> {
        let size = u64::try_from(self.size).unwrap_or(0);
        match gate::run_blocking(|| compress::inflate_exact(&self.file, size, buf)) {
            Ok(()) => Ok(Inflated::Filled),
            Err(error) => self.inflated(error),
        }
    }

    /// Whether the file is one sound frame of a value exactly as long as its row says, found by
    /// inflating it and keeping nothing, with the interpreter released. For a caller that will
    /// allocate the recorded length at once ([`OpenedFile::inflate_into`]) when that length is more
    /// than the file's own makes believable: the value is inflated twice, and held once.
    pub fn check_frame(&self) -> Result<Inflated> {
        let Encoding::Zstd(Some(length)) = self.encoding else { return Ok(Inflated::Damaged) };
        let size = u64::try_from(self.size).unwrap_or(0);
        match gate::run_blocking(|| compress::inflate_check(&self.file, size, length)) {
            Ok(()) => Ok(Inflated::Filled),
            Err(error) => self.inflated(error),
        }
    }

    /// A reader for this file's frame, at its start, for [`OpenedFile::inflate`].
    pub fn inflater(&self) -> Result<compress::Inflater> {
        compress::Inflater::new(u64::try_from(self.size).unwrap_or(0)).map_err(|source| io_error(&self.path, source))
    }

    /// The next `buf.len()` bytes of the value, with the interpreter released. With `last`, `buf`
    /// ends the value, and this also checks that the frame ends there, checksum and all.
    pub fn inflate(&self, inflater: &mut compress::Inflater, buf: &mut [u8], last: bool) -> Result<Inflated> {
        let made = gate::run_blocking(|| {
            if inflater.read(&self.file, buf)? != buf.len() {
                return Err(compress::InflateError::Damaged);
            }
            if last { inflater.end(&self.file) } else { Ok(()) }
        });
        match made {
            Ok(()) => Ok(Inflated::Filled),
            Err(error) => self.inflated(error),
        }
    }

    fn inflated(&self, error: compress::InflateError) -> Result<Inflated> {
        match error {
            compress::InflateError::Io(source) => Err(io_error(&self.path, source)),
            compress::InflateError::Short => Ok(Inflated::Short),
            compress::InflateError::Damaged => Ok(Inflated::Damaged),
        }
    }

    /// The whole file, or `Ok(None)` if its length isn't the row's.
    pub fn read(&self) -> Result<Option<Vec<u8>>> {
        read_open(&self.file, &self.path, self.size)
    }

    /// The file's length, or `Ok(None)` if it isn't the row's. For a reader that takes the file in
    /// pieces with [`OpenedFile::read_at`]: nothing may be allocated from the row's length until
    /// the file agrees with it.
    ///
    /// No call of its own: the length was taken by the `fstat` in the open's release, so a reader
    /// that then allocates its object and reads into it gives the interpreter up twice a value, for
    /// the open and the read, not three times (plan 37, decision 2c; plan 36 step 3 measured one
    /// more release at 6% on a 64 KiB `get` with 8 threads).
    pub fn len(&self) -> Result<Option<u64>> {
        let Ok(expected) = u64::try_from(self.size) else { return Ok(None) };
        Ok((self.on_disk == expected).then_some(self.on_disk))
    }

    /// Reads into `buf` from `offset`, with the interpreter released, until `buf` is full or the
    /// file ends, and says how many bytes it read. Positional (`pread`), so the file's own offset
    /// is never used: a handle shared with a forked child or another thread can't be moved under
    /// this reader.
    pub fn read_at(&self, buf: &mut [u8], offset: u64) -> Result<usize> {
        let outcome = gate::run_blocking(|| fill_at(&self.file, buf, offset));
        outcome.map_err(|source| io_error(&self.path, source))
    }

    /// The error for a caller that couldn't allocate the object this file was to be read into: the
    /// one [`OpenedFile::read`] gives for its own buffer, so a value too big for memory is the same
    /// error whichever way it was to be read.
    #[must_use]
    pub fn out_of_memory(&self) -> Error {
        io_error(&self.path, ErrorKind::OutOfMemory.into())
    }
}

/// Inflates a frame already in memory, with the interpreter released: `Ok(None)` if it isn't the
/// frame of a value `length` bytes long (or `length` is itself unusable).
///
/// # Errors
///
/// No memory for the value: the frame may be sound, so this is never reported as damage.
pub fn inflate_bytes(frame: &[u8], length: Option<u64>) -> std::io::Result<Option<Vec<u8>>> {
    let Some(length) = length else { return Ok(None) };
    match gate::run_blocking(|| compress::inflate_bytes(frame, length)) {
        Ok(value) => Ok(Some(value)),
        Err(compress::InflateError::Io(source)) => Err(source),
        Err(_) => Ok(None),
    }
}

/// Positional reads until `buf` is full or the file ends.
pub(crate) fn fill_at(file: &File, buf: &mut [u8], offset: u64) -> std::io::Result<usize> {
    #[cfg(unix)]
    use std::os::unix::fs::FileExt;
    #[cfg(windows)]
    use std::os::windows::fs::FileExt;
    let mut done = 0;
    while done < buf.len() {
        let at = offset.saturating_add(done as u64);
        #[cfg(unix)]
        let read = file.read_at(&mut buf[done..], at);
        #[cfg(windows)]
        let read = file.seek_read(&mut buf[done..], at);
        match read {
            Ok(0) => break,
            Ok(n) => done += n,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(done)
}

/// Reads an open value file, checking its length against `size`.
pub fn read_open(file: &File, path: &Path, size: i64) -> Result<Option<Vec<u8>>> {
    let Ok(expected) = u64::try_from(size) else { return Ok(None) };
    let outcome = gate::run_blocking(|| read_checked(file, expected));
    outcome.map_err(|source| io_error(path, source))
}

/// `expected` comes from the database, so a damaged row can say anything: nothing is allocated from
/// it until the file agrees, and an allocation that fails is an error, not an abort. The read stops
/// one byte past `expected`, which is enough to see the file is longer, even if it grew since the
/// length check.
fn read_checked(file: &File, expected: u64) -> std::io::Result<Option<Vec<u8>>> {
    if fsio::metadata(file)?.len() != expected {
        return Ok(None);
    }
    let limit = expected.saturating_add(1);
    let mut data = Vec::new();
    usize::try_from(limit).ok().and_then(|room| data.try_reserve_exact(room).ok()).ok_or(ErrorKind::OutOfMemory)?;
    file.take(limit).read_to_end(&mut data)?;
    Ok((u64::try_from(data.len()) == Ok(expected)).then_some(data))
}

fn io_error(path: &Path, source: std::io::Error) -> Error {
    if crate::os_error::is_storage_full(&source) {
        Error::DiskFull { source: Box::new(source) }
    } else {
        Error::Io { path: path.to_path_buf(), source }
    }
}

const HEX: &[u8; 16] = b"0123456789abcdef";

/// 128 random bits as 32 lowercase hex characters, from the OS's random source: `getrandom(2)` on
/// Linux (`/dev/urandom` where the kernel lacks it or seccomp blocks it), `CCRandomGenerateBytes` on
/// macOS, `ProcessPrng` on Windows. macOS's is a generator inside the process, which reseeds in a
/// forked child, so parent and child never draw the same names (`test_streaming_hard.py`).
fn random_hex() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes)
        .map_err(|e| Error::Io { path: PathBuf::from("<OS random source>"), source: std::io::Error::from(e) })?;
    Ok(bytes
        .iter()
        .flat_map(|b| [char::from(HEX[usize::from(b >> 4)]), char::from(HEX[usize::from(b & 0xF)])])
        .collect())
}

/// Test-only injection points in [`PendingFile::write_named`]'s create loop, per thread (the write
/// runs on the caller's thread: core tests install no blocker).
#[cfg(test)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types)]
pub(crate) mod hooks {
    use std::cell::Cell;
    use std::fs::File;
    use std::path::Path;

    thread_local! {
        static VANISH: Cell<usize> = const { Cell::new(0) };
        static FAIL: Cell<(usize, i32)> = const { Cell::new((0, 0)) };
        static ROUNDS: Cell<usize> = const { Cell::new(0) };
        static UNLINK: Cell<usize> = const { Cell::new(0) };
    }

    /// The next `n` creates succeed and then lose their file's name, as macOS's `rmdir` race leaves
    /// a create that won in a directory already gone. Resets the round count.
    pub(crate) fn unlink_next_created(n: usize) {
        UNLINK.set(n);
        ROUNDS.set(0);
    }

    pub(super) fn created(tmp: &Path) {
        let left = UNLINK.get();
        if left > 0 {
            UNLINK.set(left - 1);
            std::fs::remove_file(tmp).expect("the injected race unlinks the new file");
        }
    }

    /// The next `n` rounds lose their directory between the `mkdir` and the create, as if a sweep
    /// won the race each time. Resets the round count.
    pub(crate) fn vanish_next(n: usize) {
        VANISH.set(n);
        ROUNDS.set(0);
    }

    /// The next `n` creates fail with OS error `errno` (after their `mkdir`), through the same
    /// classification as a real create's error. Resets the round count.
    pub(crate) fn fail_next_creates(n: usize, errno: i32) {
        FAIL.set((n, errno));
        ROUNDS.set(0);
    }

    /// Rounds started since the last arming.
    pub(crate) fn rounds() -> usize {
        ROUNDS.get()
    }

    pub(super) fn count_round() {
        ROUNDS.set(ROUNDS.get() + 1);
    }

    /// An injected result for this round's create, or `None` to make the real one.
    pub(super) fn create(parent: &Path) -> Option<std::io::Result<File>> {
        let (left, errno) = FAIL.get();
        if left > 0 {
            FAIL.set((left - 1, errno));
            return Some(Err(crate::os_error::from_code(errno)));
        }
        let vanish = VANISH.get();
        if vanish > 0 {
            VANISH.set(vanish - 1);
            std::fs::remove_dir(parent).expect("the injected sweep removes an empty directory");
        }
        None
    }
}

#[cfg(test)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types)]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    #[test]
    fn write_commit_read_and_discard() {
        let tmp = TempDir::new("spill");
        let data = vec![7u8; THRESHOLD + 1];
        let pending = PendingFile::write(tmp.path(), &data).unwrap();
        assert!(pending.tmp.exists() && !pending.val.exists());
        pending.commit_name().unwrap();
        pending.commit_name().unwrap(); // A retried attempt is harmless.
        let size = i64::try_from(data.len()).unwrap();
        assert_eq!(read(tmp.path(), &pending.relative, size).unwrap(), Some(data));
        assert_eq!(read(tmp.path(), &pending.relative, size + 1).unwrap(), None, "a length mismatch reads as missing");
        pending.discard();
        assert_eq!(read(tmp.path(), &pending.relative, size).unwrap(), None);
    }

    #[test]
    fn a_file_cut_short_after_it_was_opened_reads_short() {
        // What a reader that allocates from the checked length relies on: the read says how much it
        // got, so the caller treats the file as missing instead of returning zeros for the rest.
        let tmp = TempDir::new("spill-cut-short");
        let data = vec![7u8; THRESHOLD + 10];
        let pending = PendingFile::write(tmp.path(), &data).unwrap();
        pending.commit_name().unwrap();
        let size = i64::try_from(data.len()).unwrap();
        let file = OpenedFile::open(tmp.path(), &pending.relative, size, Encoding::Raw).unwrap().unwrap();
        assert_eq!(file.len().unwrap(), Some(data.len() as u64));
        std::fs::OpenOptions::new().write(true).open(&pending.val).unwrap().set_len(100).unwrap();
        let mut buf = vec![0u8; data.len()];
        assert_eq!(file.read_at(&mut buf, 0).unwrap(), 100);
        // The length is the open's (plan 37, decision 2c): value files are never written after their
        // commit, so only a hand like this one can cut one short, and the short read is what says so.
        assert_eq!(file.len().unwrap(), Some(data.len() as u64));
        assert!(file.out_of_memory().is_out_of_memory());
    }

    #[test]
    fn a_size_the_file_doesnt_match_reads_as_missing_without_allocating_it() {
        let tmp = TempDir::new("spill-corrupt-size");
        let pending = PendingFile::write(tmp.path(), b"x").unwrap();
        pending.commit_name().unwrap();
        // Allocating any of these up front aborts the process, or takes all its memory.
        for size in [i64::MAX, 1 << 62, 1 << 40, -1, 0, 2] {
            assert_eq!(read(tmp.path(), &pending.relative, size).unwrap(), None, "size {size}");
        }
    }

    #[test]
    fn a_file_longer_than_its_size_reads_as_missing() {
        let tmp = TempDir::new("spill-long");
        let pending = PendingFile::write(tmp.path(), &vec![7u8; THRESHOLD + 1]).unwrap();
        pending.commit_name().unwrap();
        let size = i64::try_from(THRESHOLD).unwrap();
        assert_eq!(read(tmp.path(), &pending.relative, size).unwrap(), None);
    }

    #[test]
    fn a_size_too_big_to_allocate_is_out_of_memory() {
        // Under Rosetta (`scripts/linux-check.sh --platform linux/amd64` on an arm64 Mac) the failed
        // allocation kills the process ("rosetta error: could not find free space") instead of
        // returning an error, so there's nothing to learn there. Real x86-64 runs it.
        if std::env::var_os("DCO_EMULATED").is_some() {
            eprintln!("skipped: DCO_EMULATED is set");
            return;
        }
        let tmp = TempDir::new("spill-huge");
        let pending = PendingFile::write(tmp.path(), b"x").unwrap();
        pending.commit_name().unwrap();
        // A sparse file that agrees with its row, past any address space. Not every filesystem
        // allows one, and there's nothing to check on those.
        let size = 1i64 << 54;
        let file = std::fs::OpenOptions::new().write(true).open(&pending.val).unwrap();
        if file.set_len(size.unsigned_abs()).is_err() {
            return;
        }
        let error = read(tmp.path(), &pending.relative, size).unwrap_err();
        assert!(error.is_out_of_memory(), "{error:?}");
        assert!(!error.is_operational(), "{error:?}");
    }

    #[test]
    fn a_name_already_taken_is_an_error_and_keeps_that_file() {
        let tmp = TempDir::new("spill-collision");
        let path = tmp.path().join("taken.tmp");
        std::fs::write(&path, b"someone else's").unwrap();
        let error = create_new(&path).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::AlreadyExists);
        assert_eq!(std::fs::read(&path).unwrap(), b"someone else's");
    }

    #[test]
    fn names_are_unique_and_directories_owner_only() {
        let tmp = TempDir::new("spill-names");
        let a = PendingFile::write(tmp.path(), b"x").unwrap();
        let b = PendingFile::write(tmp.path(), b"x").unwrap();
        assert_ne!(a.relative, b.relative);
        crate::testutil::assert_dir_mode(a.tmp.parent().unwrap(), 0o700);
    }

    /// The value directories (two lowercase hex characters) directly under `dir`, sorted.
    fn value_dirs(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(dir)
            .unwrap()
            .map(Result::unwrap)
            .filter(|e| e.file_type().unwrap().is_dir())
            .map(|e| e.file_name().into_string().unwrap())
            .filter(|n| is_hex(n, 2))
            .collect();
        names.sort();
        names
    }

    fn hex_with_prefix(prefix: &str, n: usize) -> String {
        format!("{prefix}{n:030x}")
    }

    #[test]
    fn files_live_one_level_deep() {
        let tmp = TempDir::new("spill-flat");
        let pending = PendingFile::write(tmp.path(), b"x").unwrap();
        let (dir, name) = pending.relative.split_once('/').unwrap();
        assert!(is_hex(dir, 2) && name.strip_suffix(".val").is_some_and(|hex| is_hex(hex, 32)), "{}", pending.relative);
        assert_eq!(pending.tmp.parent().unwrap(), tmp.path().join(dir));
        assert!(value_path(tmp.path(), &pending.relative).is_some());
    }

    #[test]
    fn a_write_retries_a_directory_that_vanishes_and_recreates_it_owner_only() {
        let tmp = TempDir::new("spill-vanish");
        for n in [1, 63] {
            hooks::vanish_next(n);
            let pending = PendingFile::write(tmp.path(), b"x").unwrap();
            assert_eq!(hooks::rounds(), n + 1, "{n} lost rounds, then one that succeeds");
            crate::testutil::assert_dir_mode(pending.tmp.parent().unwrap(), 0o700);
            assert!(pending.tmp.exists());
            pending.discard();
        }
    }

    #[test]
    fn a_write_that_keeps_losing_its_directory_fails_and_leaves_none() {
        let tmp = TempDir::new("spill-vanish-64");
        hooks::vanish_next(CREATE_ROUNDS);
        let error = PendingFile::write_named(tmp.path(), &hex_with_prefix("ab", 1), b"x").unwrap_err();
        assert_eq!(hooks::rounds(), CREATE_ROUNDS);
        match &error {
            Error::Io { path, source } => {
                assert_eq!(source.kind(), ErrorKind::NotFound, "{error:?}");
                assert!(path.starts_with(tmp.path().join("ab")), "{error:?}");
            }
            other => panic!("expected an Io error, got {other:?}"),
        }
        assert_eq!(value_dirs(tmp.path()), Vec::<String>::new());
    }

    #[test]
    fn a_write_into_a_deleted_cache_directory_fails_at_once_and_creates_nothing() {
        let tmp = TempDir::new("spill-deleted-root");
        let root = tmp.path().join("cache");
        std::fs::create_dir(&root).unwrap();
        std::fs::remove_dir(&root).unwrap();
        hooks::vanish_next(0);
        let error = PendingFile::write(&root, b"x").unwrap_err();
        assert_eq!(hooks::rounds(), 1, "no retry when the root itself is gone");
        assert!(matches!(&error, Error::Io { source, .. } if source.kind() == ErrorKind::NotFound), "{error:?}");
        assert!(!root.exists(), "the root must not be re-created");
    }

    use crate::os_error::CREATE_REFUSED;

    /// The codes besides `NotFound` a create can get when a sweep took its directory: macOS's
    /// `EINVAL`, and Windows's access denial and `ERROR_DELETE_PENDING` for a delete-pending one.
    #[cfg(unix)]
    const VANISHED_CODES: &[i32] = &[crate::os_error::EINVAL];
    #[cfg(windows)]
    const VANISHED_CODES: &[i32] = &[5, 303];

    #[test]
    fn a_vanished_directory_code_from_the_create_is_retried_like_not_found() {
        let tmp = TempDir::new("spill-einval");
        for &code in VANISHED_CODES {
            hooks::fail_next_creates(5, code);
            let pending = PendingFile::write(tmp.path(), b"x").unwrap();
            assert_eq!(hooks::rounds(), 6, "five rounds failing with {code}, then one that succeeds");
            assert!(pending.tmp.exists());
            pending.discard();
        }
    }

    #[test]
    fn a_failed_create_removes_the_directory_it_made() {
        let tmp = TempDir::new("spill-failed-create");
        hooks::fail_next_creates(1, CREATE_REFUSED);
        let error = PendingFile::write_named(tmp.path(), &hex_with_prefix("cd", 1), b"x").unwrap_err();
        assert_eq!(hooks::rounds(), 1, "a create error that isn't a vanished directory is terminal");
        let refused = crate::os_error::from_code(CREATE_REFUSED).kind();
        assert!(matches!(&error, Error::Io { source, .. } if source.kind() == refused), "{error:?}");
        assert_eq!(value_dirs(tmp.path()), Vec::<String>::new());
        // One it didn't make stays: another file lives there.
        let other = PendingFile::write_named(tmp.path(), &hex_with_prefix("cd", 2), b"x").unwrap();
        hooks::fail_next_creates(1, CREATE_REFUSED);
        PendingFile::write_named(tmp.path(), &hex_with_prefix("cd", 3), b"x").unwrap_err();
        assert!(other.tmp.exists());
        assert_eq!(value_dirs(tmp.path()), ["cd"]);
    }

    #[test]
    fn names_from_the_database_are_checked() {
        let dir = Path::new("/c");
        let good = format!("ab/{}.val", hex_with_prefix("ab", 7));
        assert_eq!(value_path(dir, &good), Some(dir.join(&good)));
        let bad = [
            format!("/tmp/{}.val", hex_with_prefix("ab", 7)),
            format!("../{}.val", hex_with_prefix("ab", 7)),
            format!("ab/../{}.val", hex_with_prefix("ab", 7)),
            format!("AB/{}.val", hex_with_prefix("AB", 7)),
            format!("ab/{}.val", hex_with_prefix("AB", 7)),
            format!("ab/{}.val", hex_with_prefix("cd", 7)),
            format!("ab/{}.tmp", hex_with_prefix("ab", 7)),
            format!("ab/{}0.val", hex_with_prefix("ab", 7)),
            format!("a/{}.val", hex_with_prefix("ab", 7)),
            format!("ab/cd/{}.val", hex_with_prefix("ab", 7)),
            "ab/x.val".to_string(),
            String::new(),
        ];
        for name in &bad {
            assert_eq!(value_path(dir, name), None, "{name:?}");
        }
        let tmp = TempDir::new("spill-bad-name");
        let outside = tmp.path().join("outside.val");
        std::fs::write(&outside, b"x").unwrap();
        let absolute = outside.to_str().unwrap();
        assert_eq!(read(tmp.path(), absolute, 1).unwrap(), None);
        assert!(open(tmp.path(), absolute).unwrap().is_none());
    }

    fn far() -> Instant {
        Instant::now() + Duration::from_secs(60)
    }

    #[test]
    fn a_sweep_removes_only_empty_value_directories() {
        let tmp = TempDir::new("spill-sweep");
        let root = tmp.path();
        let kept_val = PendingFile::write_named(root, &hex_with_prefix("01", 1), b"x").unwrap();
        kept_val.commit_name().unwrap();
        let kept_tmp = PendingFile::write_named(root, &hex_with_prefix("02", 1), b"x").unwrap();
        for empty in ["03", "fe"] {
            std::fs::create_dir(root.join(empty)).unwrap();
        }
        std::fs::write(root.join("ab"), b"a file").unwrap();
        for other in ["000", "notes", "CD", "a", "abc"] {
            std::fs::create_dir(root.join(other)).unwrap();
        }
        std::fs::create_dir_all(root.join("0c/0d")).unwrap(); // An old two-level tree, `bb` empty.
        std::fs::write(root.join("diskcache-oxide.sqlite"), b"").unwrap();
        sweep(root, far(), Duration::ZERO, 0);
        assert_eq!(value_dirs(root), ["01", "02", "0c"]);
        assert!(root.join("0c/0d").is_dir(), "a sweep never recurses");
        assert!(root.join("ab").is_file() && root.join("diskcache-oxide.sqlite").is_file());
        for other in ["000", "notes", "CD", "a", "abc"] {
            assert!(root.join(other).is_dir(), "{other}");
        }
        assert!(kept_tmp.tmp.exists() && kept_val.val.exists());
    }

    #[test]
    fn a_sweep_wraps_from_its_start_and_stops_at_its_deadline() {
        let tmp = TempDir::new("spill-sweep-wrap");
        let make = || {
            for i in 0..10u8 {
                std::fs::create_dir(tmp.path().join(format!("{i:02x}"))).unwrap();
            }
        };
        make();
        sweep(tmp.path(), Instant::now(), Duration::ZERO, 0);
        assert_eq!(value_dirs(tmp.path()).len(), 10, "an already-passed deadline removes nothing");
        sweep(tmp.path(), far(), Duration::ZERO, 7);
        assert_eq!(value_dirs(tmp.path()), Vec::<String>::new(), "starting at the 7th, it wraps and covers all");
        make();
        sweep(tmp.path(), far(), Duration::ZERO, usize::MAX);
        assert_eq!(value_dirs(tmp.path()), Vec::<String>::new(), "any start is taken modulo the count");
    }

    #[test]
    fn a_sweep_with_a_min_age_skips_young_directories() {
        let tmp = TempDir::new("spill-sweep-age");
        for name in ["10", "11", "12"] {
            std::fs::create_dir(tmp.path().join(name)).unwrap();
        }
        let set_mtime = |name: &str, at: SystemTime| crate::testutil::set_mtime(&tmp.path().join(name), at);
        set_mtime("10", SystemTime::now() - Duration::from_secs(120));
        set_mtime("12", SystemTime::now() + Duration::from_secs(3_600));
        sweep(tmp.path(), far(), SWEEP_MIN_AGE, 0);
        assert_eq!(value_dirs(tmp.path()), ["11", "12"], "fresh and future mtimes count as young");
        sweep(tmp.path(), far(), Duration::ZERO, 0);
        assert_eq!(value_dirs(tmp.path()), Vec::<String>::new());
    }

    #[test]
    fn writers_racing_a_sweeper_in_one_directory_never_fail_except_the_macos_rmdir_race() {
        use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
        type Failure = (String, Error);
        let tmp = TempDir::new("spill-sweep-race");
        let root = tmp.path();
        let stop = AtomicBool::new(false);
        let next = AtomicUsize::new(0);
        let failures: Vec<Failure> = std::thread::scope(|s| {
            s.spawn(|| {
                while !stop.load(Ordering::Relaxed) {
                    sweep(root, far(), Duration::ZERO, 0);
                }
            });
            let writers: Vec<_> = (0..8)
                .map(|_| {
                    s.spawn(|| -> std::result::Result<(), Failure> {
                        for _ in 0..300 {
                            let n = next.fetch_add(1, Ordering::Relaxed);
                            let pending = PendingFile::write_named(root, &hex_with_prefix("ee", n), b"x")
                                .map_err(|e| (format!("write {n}"), e))?;
                            pending.commit_name().map_err(|e| (format!("commit {n}"), e))?;
                            pending.discard();
                        }
                        Ok(())
                    })
                })
                .collect();
            let failures = writers.into_iter().filter_map(|w| w.join().unwrap().err()).collect();
            stop.store(true, Ordering::Relaxed);
            failures
        });
        // On macOS, APFS lets `rmdir` succeed on a directory while a create inside it succeeds too
        // (plan 19's probe: 2 orphaned files in 54,353 creates racing a tight rmdir loop, with no
        // oxide code involved), so a write there can lose its file after the create: the data
        // write or the rename then fails with ENOENT or EINVAL. No retry in user space can prevent
        // that, so this test tolerates exactly that shape on macOS, a few times in 2,400 writes
        // (about 2% of runs see one; an 18-core Mac Studio lost 4 in one run of about 60, on
        // 2026-11-09). Linux serializes the two, and stays strict.
        let kernel_race = |(_, error): &Failure| {
            cfg!(target_os = "macos") && matches!(error, Error::Io { source, .. } if directory_vanished(source))
        };
        let (tolerated, real): (Vec<Failure>, Vec<Failure>) = failures.into_iter().partition(kernel_race);
        assert!(real.is_empty(), "{real:?}");
        assert!(tolerated.len() <= 8, "more than a few files lost to the macOS rmdir race: {tolerated:?}");
        sweep(root, far(), Duration::ZERO, 0);
        assert_eq!(value_dirs(root), Vec::<String>::new());
    }

    fn tmp_files(dir: &Path) -> Vec<PathBuf> {
        let mut found = Vec::new();
        for entry in std::fs::read_dir(dir).unwrap().map(std::result::Result::unwrap) {
            if entry.path().is_dir() {
                found.extend(std::fs::read_dir(entry.path()).unwrap().map(|e| e.unwrap().path()));
            }
        }
        found
    }

    #[test]
    fn a_stream_retries_a_directory_that_vanishes_under_its_deferred_create() {
        let tmp = TempDir::new("spill-stream-vanish");
        let mut writer = StreamWriter::new(tmp.path(), None);
        writer.write(&vec![1; THRESHOLD - 1]).unwrap();
        assert!(tmp_files(tmp.path()).is_empty(), "a file before the hold was reached");
        hooks::vanish_next(3);
        writer.write(b"xy").unwrap();
        let Streamed::File(file) = writer.finish().unwrap() else { panic!("stayed inline") };
        assert_eq!(file.size(), (THRESHOLD + 1) as u64);
        assert_eq!(std::fs::metadata(&file.pending().tmp).unwrap().len(), file.size());
        crate::testutil::assert_dir_mode(file.pending().tmp.parent().unwrap(), 0o700);
    }

    /// Miri can't set an mtime, so the refresh itself isn't under it (sanitizer lane A).
    #[cfg(not(miri))]
    #[test]
    fn a_stream_refreshes_its_files_mtime_and_stops_when_the_file_is_gone() {
        let tmp = TempDir::new("spill-stream-refresh");
        let mut writer = StreamWriter::new(tmp.path(), None);
        writer.write(&vec![1; THRESHOLD]).unwrap();
        let path = tmp_files(tmp.path()).pop().unwrap();
        let old = SystemTime::now() - Duration::from_mins(50);
        crate::testutil::set_mtime(&path, old);

        // Not due yet: the mtime is left alone (a plain write moves it, so compare with a chunk
        // of nothing).
        writer.write(b"").unwrap();
        assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), old);

        // Due: refreshed even though the chunk carried nothing.
        writer.refresh_every(Duration::ZERO);
        writer.write(b"").unwrap();
        let age = SystemTime::now().duration_since(std::fs::metadata(&path).unwrap().modified().unwrap()).unwrap();
        assert!(age < Duration::from_secs(60), "the mtime wasn't refreshed: {age:?}");

        // A sweep took the file anyway: the next chunk fails instead of writing into nothing.
        std::fs::remove_file(&path).unwrap();
        let stopped = writer.write(b"more");
        assert!(matches!(stopped, Err(Error::Io { .. })), "{stopped:?}");
    }

    #[cfg(not(miri))]
    #[test]
    fn a_commit_attempt_refreshes_the_file_under_either_name() {
        let tmp = TempDir::new("spill-stream-attempt");
        let mut writer = StreamWriter::new(tmp.path(), None);
        writer.write(&vec![1; THRESHOLD]).unwrap();
        let Streamed::File(file) = writer.finish().unwrap() else { panic!("stayed inline") };
        let old = SystemTime::now() - Duration::from_mins(50);
        let fresh = |path: &Path| {
            let modified = std::fs::metadata(path).unwrap().modified().unwrap();
            SystemTime::now().duration_since(modified).unwrap() < Duration::from_secs(60)
        };

        crate::testutil::set_mtime(&file.pending().tmp, old);
        file.begin_attempt().unwrap();
        assert!(fresh(&file.pending().tmp), "the temp name wasn't refreshed");

        // After a rename whose commit timed out, the file waits as a `.val` no row names.
        file.pending().commit_name().unwrap();
        crate::testutil::set_mtime(&file.pending().val, old);
        file.begin_attempt().unwrap();
        assert!(fresh(&file.pending().val), "the final name wasn't refreshed");

        drop(file);
        assert!(tmp_files(tmp.path()).is_empty(), "a dropped stream left a renamed file");
    }

    #[test]
    fn a_stream_whose_new_file_lost_its_name_makes_another_and_keeps_every_held_byte() {
        let tmp = TempDir::new("spill-stream-confirm");
        let mut writer = StreamWriter::new(tmp.path(), None);
        writer.write(&vec![5; THRESHOLD - 1]).unwrap();
        hooks::unlink_next_created(2);
        writer.write(b"z").unwrap();
        assert_eq!(hooks::rounds(), 3, "two creates whose name was gone, then one that held");
        let Streamed::File(file) = writer.finish().unwrap() else { panic!("stayed inline") };
        let mut expected = vec![5; THRESHOLD - 1];
        expected.push(b'z');
        assert_eq!(std::fs::read(&file.pending().tmp).unwrap(), expected);
        assert_eq!(tmp_files(tmp.path()).len(), 1);
    }

    #[test]
    fn a_stream_that_failed_stays_failed_and_leaves_nothing() {
        let tmp = TempDir::new("spill-stream-failed");
        let mut writer = StreamWriter::new(tmp.path(), None);
        writer.write(&vec![5; THRESHOLD - 1]).unwrap();
        hooks::vanish_next(CREATE_ROUNDS + 1);
        assert!(writer.write(b"z").is_err(), "the create should have run out of rounds");
        hooks::vanish_next(0);
        // The held bytes are gone with the failed create: going on would store a value with a hole.
        assert!(writer.write(b"more").is_err(), "a failed stream took another chunk");
        assert!(writer.finish().is_err(), "a failed stream finished");
        assert_eq!(tmp_files(tmp.path()).len(), 0, "a failed stream left a file");
    }

    #[test]
    fn a_finished_file_from_another_process_is_refused_and_left_alone() {
        let tmp = TempDir::new("spill-stream-foreign");
        let mut writer = StreamWriter::new(tmp.path(), None);
        writer.write(&vec![5; THRESHOLD]).unwrap();
        let Streamed::File(mut file) = writer.finish().unwrap() else { panic!("stayed inline") };
        // As a forked child sees its parent's file: made under another pid.
        file.born.pid = file.born.pid.wrapping_add(1);
        assert!(matches!(file.begin_attempt(), Err(Error::StreamForked)));
        assert!(matches!(file.check_process(), Err(Error::StreamForked)));
        drop(file);
        assert_eq!(tmp_files(tmp.path()).len(), 1, "a child removed its parent's file");
    }

    #[test]
    fn a_kept_stream_leaves_its_file() {
        let tmp = TempDir::new("spill-stream-keep");
        let mut writer = StreamWriter::new(tmp.path(), None);
        writer.write(&vec![1; THRESHOLD]).unwrap();
        let Streamed::File(file) = writer.finish().unwrap() else { panic!("stayed inline") };
        file.keep();
        drop(file);
        assert_eq!(tmp_files(tmp.path()).len(), 1);

        // A writer dropped part-way removes what it wrote.
        let mut abandoned = StreamWriter::new(tmp.path(), None);
        abandoned.write(&vec![2; 2 * THRESHOLD]).unwrap();
        assert_eq!(tmp_files(tmp.path()).len(), 2);
        drop(abandoned);
        assert_eq!(tmp_files(tmp.path()).len(), 1, "an abandoned stream left its temp file");
    }

    fn backdate(path: &Path, by: Duration) {
        crate::testutil::set_mtime(path, SystemTime::now() - by);
    }

    fn names_in(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> =
            std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        names.sort();
        names
    }

    #[test]
    fn a_sweep_removes_only_the_temp_files_a_dead_writer_left() {
        let tmp = TempDir::new("spill-sweep-tmp");
        let root = tmp.path();
        let dir = root.join("ee");
        std::fs::create_dir(&dir).unwrap();
        let two_hours = Duration::from_secs(7_200);
        let old_tmp = dir.join(format!("{}.tmp", hex_with_prefix("ee", 1)));
        let young_tmp = dir.join(format!("{}.tmp", hex_with_prefix("ee", 2)));
        let old_val = dir.join(format!("{}.val", hex_with_prefix("ee", 3)));
        let misnamed = dir.join("not-a-value-name.tmp");
        let tmp_dir = dir.join(format!("{}.tmp", hex_with_prefix("ee", 4)));
        for path in [&old_tmp, &young_tmp, &old_val, &misnamed] {
            std::fs::write(path, b"x").unwrap();
        }
        std::fs::create_dir(&tmp_dir).unwrap();
        for path in [&old_tmp, &old_val, &misnamed, &tmp_dir] {
            backdate(path, two_hours);
        }
        backdate(&dir, two_hours);
        sweep(root, far(), SWEEP_MIN_AGE, 0);
        let mut expected: Vec<String> = [&young_tmp, &old_val, &misnamed, &tmp_dir]
            .map(|p| p.file_name().unwrap().to_str().unwrap().to_owned())
            .into();
        expected.sort();
        assert_eq!(names_in(&dir), expected, "only the old, well-named, regular .tmp went");
        // A dead .tmp under another directory's prefix isn't oxide's: left alone.
        let foreign = dir.join(format!("{}.tmp", hex_with_prefix("ef", 9)));
        std::fs::write(&foreign, b"x").unwrap();
        backdate(&foreign, two_hours);
        backdate(&dir, two_hours);
        sweep(root, far(), SWEEP_MIN_AGE, 0);
        assert!(foreign.exists());
        // Two hours old and alone in a quiet directory: file and directory go in one pass, since the
        // age is decided before the unlink refreshes the directory's mtime. A young directory isn't
        // read at all, so its dead .tmp waits for it to go quiet.
        let lonely = root.join("f0");
        std::fs::create_dir(&lonely).unwrap();
        let leftover = lonely.join(format!("{}.tmp", hex_with_prefix("f0", 1)));
        std::fs::write(&leftover, b"x").unwrap();
        backdate(&leftover, two_hours);
        sweep(root, far(), SWEEP_MIN_AGE, 0);
        assert!(leftover.exists(), "a young directory isn't read");
        backdate(&lonely, two_hours);
        sweep(root, far(), SWEEP_MIN_AGE, 0);
        assert!(!lonely.exists(), "a quiet directory loses its dead .tmp and goes, in one pass");
    }
}
