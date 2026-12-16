//! A child forked in the middle of a streamed write can neither carry the stream on nor remove its
//! file (plan 36, step 1). A source is user code, so it can call `fork()` between two chunks. Parent
//! and child would then share one file offset, and whichever finished first would commit or unlink
//! a file the other still believes is its own. The writer records its process when it is made:
//! in the child every chunk and the finish raise [`Error::StreamForked`], and dropping the writer
//! or a finished file there removes nothing. The parent carries on as if nothing happened.
//!
//! The fork here runs no hook at all, so the gate's generation never moves and only the pid tells
//! the child apart: the weaker of the two signals has to be enough on its own.
//!
//! Its own test binary, like `unhooked_fork.rs` and for the same reasons. One test, so nothing else
//! runs beside the fork.
// Tests set up and inspect directories directly; the plan 37 bans are for the library.
#![allow(clippy::disallowed_methods, clippy::disallowed_types)]
// Windows has no fork().
#![cfg(unix)]
// One raw `fork()`, `waitpid()` and `_exit()`; the library itself denies unsafe code.
#![allow(unsafe_code)]

use std::path::{Path, PathBuf};

use diskcache_oxide_core::Error;
use diskcache_oxide_core::spill::{StreamWriter, Streamed, THRESHOLD};

/// A fresh directory under the system temp dir, removed on drop.
struct Scratch(PathBuf);

impl Scratch {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("dco-streamed-fork-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir); // A crashed earlier run with this pid.
        std::fs::create_dir_all(&dir).expect("the scratch directory");
        Self(dir)
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn files(dir: &Path) -> usize {
    let listing = |dir: &Path| std::fs::read_dir(dir).map_or(0, Iterator::count);
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .map(|path| listing(&path))
        .sum()
}

/// What the child exits with: 0 when every check held, else the first that didn't.
const WRITE_WORKED: i32 = 10;
const FINISH_WORKED: i32 = 11;
const FILE_REMOVED: i32 = 12;
const PANICKED: i32 = 14;

#[test]
#[cfg_attr(miri, ignore = "forks")]
fn a_forked_child_cant_carry_on_a_streamed_write_or_remove_its_file() {
    let dir = Scratch::new();
    let chunk = vec![7_u8; THRESHOLD];

    // One stream part-way through, one finished and waiting for its commit.
    let mut writing = StreamWriter::new(&dir.0, None);
    writing.write(&chunk).unwrap();
    let mut finished = StreamWriter::new(&dir.0, None);
    finished.write(&chunk).unwrap();
    let Streamed::File(finished) = finished.finish().unwrap() else { panic!("stayed inline") };
    assert_eq!(files(&dir.0), 2);

    // SAFETY: the child calls only the writer's own methods, on a single-threaded process (this
    // test binary has one test, and it started no thread), then `_exit`s without unwinding into the
    // test harness.
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0, "fork failed");
    if pid == 0 {
        let directory = dir.0.clone();
        // The writer can hold a zstd context, which makes no promise about unwinding; nothing here
        // uses one after a panic, since the child exits with the code either way.
        let code = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
            let mut writing = writing;
            if !matches!(writing.write(b"more"), Err(Error::StreamForked)) {
                return WRITE_WORKED;
            }
            if !matches!(writing.finish(), Err(Error::StreamForked)) {
                return FINISH_WORKED;
            }
            // `finish` consumed and dropped the writer; the finished file is dropped here.
            drop(finished);
            if files(&directory) == 2 { 0 } else { FILE_REMOVED }
        }))
        .unwrap_or(PANICKED);
        // SAFETY: ends the child at once, with no atexit handlers or destructors.
        unsafe { libc::_exit(code) };
    }

    let mut status = 0;
    // SAFETY: waits for the child forked above.
    let waited = unsafe { libc::waitpid(pid, &raw mut status, 0) };
    assert_eq!(waited, pid);
    assert!(libc::WIFEXITED(status), "the child did not exit normally: status {status}");
    assert_eq!(
        libc::WEXITSTATUS(status),
        0,
        "in the child: 10 a write worked, 11 the finish worked, 12 it removed the parent's file, 14 panic"
    );

    // The parent carries on: both files are still its own, and still removed when it lets go.
    assert_eq!(files(&dir.0), 2);
    writing.write(b"more").unwrap();
    let Streamed::File(written) = writing.finish().unwrap() else { panic!("stayed inline") };
    assert_eq!(written.size(), (THRESHOLD + 4) as u64);
    drop(written);
    drop(finished);
    assert_eq!(files(&dir.0), 0);
}
