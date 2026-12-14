//! Every filesystem call `spill`, `store` and `ops` make, and the one place they're made (plan 37).
//!
//! A file call can stall in the kernel for seconds when the volume is busy: under a soak's large
//! streamed writes, APFS held `open(O_CREAT)`, `rename` and `unlink` for 1 to 2.2 s, for every
//! process on it. Made with the interpreter attached, such a call stops every other thread in the
//! process for as long: on a GIL build they can't take the GIL back, and on a free-threaded build
//! the stop-the-world before a fork waits for it. So each function here runs its call with the
//! interpreter released, through [`gate::run_blocking`]. Inside a released scope (the Python layer's
//! `detach`, or a `run_blocking` already running) that costs nothing: the call runs directly.
//!
//! Clippy bans the rest of `std::fs`, the option builders and `Path`'s filesystem methods in
//! `spill`, `store` and `ops` (`clippy.toml`, `disallowed-methods` and `disallowed-types`), so a new
//! call can't slip past this module.
//!
//! Each function also takes the delay a test set for its kind of call ([`set_delay`]): the Python
//! test suite stalls these calls on purpose to check that no other thread waits on them.

use std::fs::{File, Metadata, OpenOptions, ReadDir};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime};

use crate::gate;

/// The kinds of call a test can delay ([`set_delay`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Call {
    /// Making a file or a directory.
    Create,
    /// Renaming a temp file into place.
    Rename,
    /// Opening an existing file, to read it or to set its mtime.
    Open,
    /// `stat`, `lstat`, `fstat`, listing a directory, resolving a path.
    Stat,
    /// Setting a file's mtime.
    Touch,
    /// Removing a file or a directory.
    Remove,
    /// Closing a file that was written.
    Close,
}

impl Call {
    /// Every kind of call, in declaration order.
    pub const ALL: [Self; 7] =
        [Self::Create, Self::Rename, Self::Open, Self::Stat, Self::Touch, Self::Remove, Self::Close];

    /// The name the test hook takes.
    #[must_use]
    pub fn name(self) -> &'static str {
        match self {
            Self::Create => "create",
            Self::Rename => "rename",
            Self::Open => "open",
            Self::Stat => "stat",
            Self::Touch => "touch",
            Self::Remove => "remove",
            Self::Close => "close",
        }
    }

    /// The kind of call named `name`, if there is one.
    #[must_use]
    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|call| call.name() == name)
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// Microseconds each kind of call sleeps before it runs, for tests. Zero in normal use: one relaxed
/// load beside a syscall.
static DELAYS: [AtomicU64; 7] = [const { AtomicU64::new(0) }; 7];

/// Test hook: every call of `call`'s kind sleeps `delay` first, with the interpreter released, as a
/// stalled volume would hold it. Zero turns it off. Process-wide.
pub fn set_delay(call: Call, delay: Duration) {
    let micros = u64::try_from(delay.as_micros()).unwrap_or(u64::MAX);
    DELAYS[call.index()].store(micros, Ordering::Relaxed);
}

#[cfg(test)]
crate::sync::thread_local! {
    /// How many calls on this thread had to go through the blocker (were made outside a released
    /// scope), for tests that prove a path detaches once, not once per call.
    static ENTRIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many calls of each kind this thread made, released or not.
    static CALLS: std::cell::Cell<[usize; 7]> = const { std::cell::Cell::new([0; 7]) };
}

/// How many calls on this thread went through the blocker (tests only).
#[cfg(test)]
pub(crate) fn entries() -> usize {
    ENTRIES.with(std::cell::Cell::get)
}

/// How many calls of `call`'s kind this thread made (tests only), so a test can show a code path
/// reaches the filesystem through this module.
#[cfg(test)]
pub(crate) fn calls(call: Call) -> usize {
    CALLS.with(std::cell::Cell::get)[call.index()]
}

/// Runs `work` with the interpreter released and returns what it made.
fn released<T: Send>(call: Call, work: impl FnOnce() -> T + Send) -> T {
    #[cfg(test)]
    CALLS.with(|calls| {
        let mut counts = calls.get();
        counts[call.index()] += 1;
        calls.set(counts);
    });
    let run = move || {
        let micros = DELAYS[call.index()].load(Ordering::Relaxed);
        if micros > 0 {
            std::thread::sleep(Duration::from_micros(micros));
        }
        work()
    };
    if gate::is_released() {
        return run();
    }
    #[cfg(test)]
    ENTRIES.with(|entries| entries.set(entries.get() + 1));
    gate::run_blocking(run)
}

/// Makes the directory `path` as owner-only (0700 on Unix), not its parents.
pub fn create_dir(path: &Path) -> io::Result<()> {
    released(Call::Create, || crate::open::owner_only_dir_builder().create(path))
}

/// Creates `path` for writing, which must not exist. A failed create removes nothing, since whatever
/// holds that name isn't this call's.
pub fn create_new(path: &Path) -> io::Result<File> {
    released(Call::Create, || OpenOptions::new().write(true).create_new(true).open(path))
}

/// Renames `from` to `to`. Windows: retried briefly past a sharing violation (a sweep's `rmdir`
/// attempt on the directory), as [`crate::os_error::retry_sharing_violations`] does.
pub fn rename(from: &Path, to: &Path) -> io::Result<()> {
    released(Call::Rename, || crate::os_error::retry_sharing_violations(|| std::fs::rename(from, to)))
}

/// Opens `path` for reading. Windows: another program holding it without read sharing (a backup
/// tool, some scanners) is waited out for a moment (plan 25, R-M7).
pub fn open_read(path: &Path) -> io::Result<File> {
    released(Call::Open, || crate::os_error::retry_sharing_violations(|| File::open(path)))
}

/// Opens `path` for reading and gives its length too: one release for both (plan 37, decision 2c).
pub fn open_read_len(path: &Path) -> io::Result<(File, u64)> {
    released(Call::Open, || {
        let file = crate::os_error::retry_sharing_violations(|| File::open(path))?;
        let len = file.metadata()?.len();
        Ok((file, len))
    })
}

/// Opens `path` for writing, without creating it.
pub fn open_write(path: &Path) -> io::Result<File> {
    released(Call::Open, || OpenOptions::new().write(true).open(path))
}

/// Sets `file`'s mtime to now. Not under Miri, which can't emulate macOS's `fsetattrlist`.
pub fn touch(file: &File) {
    released(Call::Touch, || {
        #[cfg(not(miri))]
        let _ = file.set_modified(SystemTime::now());
        #[cfg(miri)]
        let _ = file;
    });
}

/// Opens `path` for writing and sets its mtime to now; true if it could open it.
#[must_use]
pub fn touch_path(path: &Path) -> bool {
    released(Call::Touch, || {
        let Ok(file) = OpenOptions::new().write(true).open(path) else { return false };
        // Miri has no `futimens`: the open alone is checked there.
        #[cfg(not(miri))]
        let _ = file.set_modified(SystemTime::now());
        #[cfg(miri)]
        drop(file);
        true
    })
}

/// Closes `file`. A close of a file just written can wait on the volume like any other call.
pub fn close(file: File) {
    released(Call::Close, move || drop(file));
}

/// `fstat`: the open file's metadata.
pub fn metadata(file: &File) -> io::Result<Metadata> {
    released(Call::Stat, || file.metadata())
}

/// `stat`: the metadata of what `path` names, following links.
pub fn path_metadata(path: &Path) -> io::Result<Metadata> {
    released(Call::Stat, || std::fs::metadata(path))
}

/// `lstat`: the metadata of `path` itself.
pub fn symlink_metadata(path: &Path) -> io::Result<Metadata> {
    released(Call::Stat, || std::fs::symlink_metadata(path))
}

/// Whether `path` exists (following links).
#[must_use]
pub fn exists(path: &Path) -> bool {
    released(Call::Stat, || path.exists())
}

/// Lists the directory `path`. The entries themselves are read as the iterator goes, so callers walk
/// it inside a released scope (a sweep runs in one).
pub fn read_dir(path: &Path) -> io::Result<ReadDir> {
    released(Call::Stat, || std::fs::read_dir(path))
}

/// `path` made canonical.
pub fn canonicalize(path: &Path) -> io::Result<PathBuf> {
    released(Call::Stat, || std::fs::canonicalize(path))
}

/// Windows: opens `path` as std's `metadata` does (no data access, so no sharing conflict with
/// SQLite's handles), to read its file identity.
#[cfg(windows)]
pub fn open_for_identity(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt;
    const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
    released(Call::Open, || OpenOptions::new().access_mode(0).custom_flags(FILE_FLAG_BACKUP_SEMANTICS).open(path))
}

/// Removes the file `path`.
pub fn remove_file(path: &Path) -> io::Result<()> {
    released(Call::Remove, || std::fs::remove_file(path))
}

/// Removes each of `paths`, in one release, and returns each one that failed with its error.
#[must_use]
pub fn remove_files<'p>(paths: &[&'p Path]) -> Vec<(&'p Path, io::Error)> {
    released(Call::Remove, || {
        paths.iter().filter_map(|path| std::fs::remove_file(path).err().map(|e| (*path, e))).collect()
    })
}

/// Removes the empty directory `path`.
pub fn remove_dir(path: &Path) -> io::Result<()> {
    released(Call::Remove, || std::fs::remove_dir(path))
}

/// Runs `work` in one release, for a caller about to make several of this module's calls in a row
/// (each then runs directly). The calls inside still go through this module.
pub fn batch<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    if gate::is_released() {
        return work();
    }
    #[cfg(test)]
    ENTRIES.with(|entries| entries.set(entries.get() + 1));
    gate::run_blocking(work)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Plan 37: `spill`, `store` and `ops` make no filesystem call except through this module. Clippy
    /// enforces it, type-aware, from the lists in `clippy.toml`; this keeps the three modules from
    /// losing the `deny` that turns those lists on (the crate allows them everywhere else).
    #[test]
    fn the_value_file_modules_deny_direct_filesystem_calls() {
        let deny = ["#![deny(clippy::disallowed_methods, ", "clippy::disallowed_types)]"].concat();
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        for module in ["spill.rs", "store.rs", "ops.rs"] {
            let text = std::fs::read_to_string(src.join(module)).unwrap();
            assert!(text.lines().any(|line| line.trim() == deny), "{module} lost its plan 37 deny");
        }
        let toml = std::fs::read_to_string(std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../clippy.toml"));
        let toml = toml.unwrap();
        for banned in ["std::fs::rename", "std::fs::remove_file", "std::fs::File::open", "std::path::Path::exists"] {
            assert!(toml.contains(&format!("\"{banned}\"")), "clippy.toml no longer bans {banned}");
        }
    }

    /// Outside a released scope each call enters the blocker once; inside one, none does.
    #[test]
    fn a_call_enters_the_blocker_only_when_attached() {
        let tmp = crate::testutil::TempDir::new("fsio-entries");
        let path = tmp.path().join("probe");
        let counted = std::thread::spawn(move || {
            let before = entries();
            let file = create_new(&path).unwrap();
            touch(&file);
            close(file);
            remove_file(&path).unwrap();
            let outside = entries() - before;
            let before = entries();
            gate::released(|| {
                let file = create_new(&path).unwrap();
                touch(&file);
                close(file);
                remove_file(&path).unwrap();
            });
            let inside = entries() - before;
            let before = entries();
            batch(|| {
                let file = create_new(&path).unwrap();
                close(file);
                remove_file(&path).unwrap();
            });
            (outside, inside, entries() - before)
        });
        assert_eq!(counted.join().unwrap(), (4, 0, 1));
    }

    #[test]
    fn a_delay_holds_only_its_own_kind_of_call() {
        let tmp = crate::testutil::TempDir::new("fsio-delay");
        let path = tmp.path().join("probe");
        // Process-wide, so restored before any assert can fail.
        set_delay(Call::Touch, Duration::from_millis(60));
        let started = std::time::Instant::now();
        let file = create_new(&path).unwrap();
        let created = started.elapsed();
        touch(&file);
        let touched = started.elapsed();
        set_delay(Call::Touch, Duration::ZERO);
        assert!(touched >= Duration::from_millis(60), "{touched:?}");
        assert!(created < Duration::from_millis(60), "{created:?}");
        assert_eq!(Call::named("touch"), Some(Call::Touch));
        assert_eq!(Call::named("nope"), None);
    }
}
