//! `Store`: the process-wide state for one database file, shared by every cache handle on it.
//!
//! A handle (the Python `Cache` object) is a thin reference to a `Store`, so extra handles on the
//! same directory are cheap and share one connection pool, one in-process write lock and one set of
//! cached settings (04-design.md section 7; 05-phase-2-core-cache.md, "Concurrency rules").
//!
//! # Locking
//!
//! Every operation follows one order: the **write lock** (writes only), then the **gate** in shared
//! mode, then a **pool connection**. No blocking wait happens while the gate is held. A write waits
//! for the write lock, and any operation waits for a connection slot, *before* entering the gate,
//! with the interpreter released. The gate wait itself is bounded by the same deadline, so a stuck
//! fork costs an operation its `timeout`, not a hang. At gate depth > 0 (a nested operation inside a held
//! transaction), both are `try_*` only: the write lock falls back to SQLite's busy path, and the
//! pool opens a connection over the cap. That busy path's backoff keeps the caller's gate levels, so
//! a pending fork waits for it, up to the write's `timeout` (see the gate's rules).
//!
//! # Registry
//!
//! Stores are found by the database file's `(st_dev, st_ino)`. Each `Store` keeps one fd open on
//! its database file while it has handles (through an idle SQLite connection, see `open_pin`), so
//! that inode can't be reused by a file recreated in the same process. When its last handle closes
//! it is *retired*: it releases that fd, and is only handed out again (revived) to a handle on the
//! same directory and the same file. Handles are registered and the last release is decided under
//! the registry mutex, so an open never joins a store that's being retired, and a file never has
//! two live stores. The registry holds `Weak` references; dead entries are pruned when a store is
//! inserted, never in `Drop`. The registry mutex is only taken under the gate, so a child never
//! inherits it locked. Across `fork()`, the `Store` is reset in place: its pool, write lock and
//! slot counter all recognize the new [process generation](crate::gate::generation).
// Plan 37: every filesystem call here goes through `crate::fsio` (clippy.toml lists the rest).
#![deny(clippy::disallowed_methods, clippy::disallowed_types)]

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicIsize, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::thread::ThreadId;
use std::time::{Duration, Instant};

use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};

use crate::gate::{self, GATE, HeldShare, SharedGuard};
use crate::genlock::{Slots, WriteLock};
use crate::open::{self, Limits, Requested, Role};
use crate::poison::HoldGuard;
use crate::pool::{Pool, PooledConn};
use crate::rows::{Removed, RowWriter};
use crate::stack::TakeAllStack;
use crate::{Error, Result, lockwait, spill, sqlite};

/// Default `max_connections` (04-design.md section 2).
pub const DEFAULT_MAX_CONNECTIONS: u64 = 8;

/// Default page-cache size of each connection, in pages (`PRAGMA cache_size`). With
/// [`DEFAULT_MAX_CONNECTIONS`] this bounds a store's page caches at `8 × pages × page_size`.
pub const DEFAULT_CACHE_PAGES: u64 = 256;

/// Default `wal_size_limit` in bytes (see [`crate::wal`]).
pub const DEFAULT_WAL_SIZE_LIMIT: u64 = crate::wal::DEFAULT_SIZE_LIMIT;

use crate::poison::FileId;

static REGISTRY: Mutex<Vec<Weak<Store>>> = Mutex::new(Vec::new());

/// The registry. Only called with the gate held shared (the `_gate` argument is the proof).
fn registry(_gate: &SharedGuard<'_>) -> MutexGuard<'static, Vec<Weak<Store>>> {
    REGISTRY.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Checks that the registry is free at fork time. Called by the before-fork hook after it took the
/// gate exclusively; see `pool::quiesce_all` for the reasoning.
pub(crate) fn quiesce_registry() {
    let busy = matches!(REGISTRY.try_lock(), Err(std::sync::TryLockError::WouldBlock));
    debug_assert!(!busy, "the store registry was locked at fork time");
    if busy {
        drop(REGISTRY.lock());
    }
}

/// The stores with a release deferred behind a fork, one entry per release, so a store stays in the
/// registry for its drain after its last other `Arc` has gone. Pushed with no gate level, since a
/// deferrer has none, so a fork can land in the middle of a push. The stack holds no lock for it to
/// land on: a push a fork cut off in a thread that's gone loses only that entry, whose store then
/// keeps its memory in the child (its release still runs), and the child's own deferrals still go in.
static DEFERRED_OWNERS: TakeAllStack<Arc<Store>> = TakeAllStack::new();

/// Held transactions whose end couldn't get in behind a fork (see [`HeldTransaction::park`]), for
/// the drain at the end of that fork to roll back. A lock-free stack for the same reason as
/// [`DEFERRED_OWNERS`]: it's pushed with no gate level. Each entry keeps its store alive.
static DEFERRED_ENDS: TakeAllStack<HeldTransaction> = TakeAllStack::new();

/// How many stores have a held transaction (`pinned_active` set) in this process, on any thread.
/// Zero proves no thread holds one anywhere, so [`Store::any_held_in_process`] lets a caller skip
/// [`Store::held_by_this_thread`] with one relaxed load. Changed only with `pinned_active`, under
/// the store's slot mutex, so it's exact; a thread's own changes are always visible to its own
/// later loads, which is all a "held by this thread" question needs.
///
/// While any transaction is open anywhere in the process (one long `Cache.transact()` on any
/// thread is enough), every caller takes the slow path: still cheap, since `held_by_this_thread`
/// returns early on a store whose `pinned_active` is clear, but a gate entry and a slot-mutex lock
/// per held store it's asked about.
///
/// Scoped to the process generation: a forked child starts from zero ([`reset_held_in_child`]),
/// whatever its parent had open, and a transaction it inherited never changes the count again
/// (`set_pinned_active` compares generations). The inherited slots stay as they are, `pinned_active`
/// set, on databases the child can't use anyway.
static HELD_STORES: AtomicUsize = AtomicUsize::new(0);

/// The after-fork hook in the child: no transaction of this process is open yet. Call it only while
/// the calling thread is the only one.
pub(crate) fn reset_held_in_child() {
    HELD_STORES.store(0, Ordering::Relaxed);
}

#[cfg(test)]
thread_local! {
    /// Tests only: the row the next background PASSIVE checkpoint on this thread reports, in place
    /// of SQLite's (it still runs). A real holder of the checkpoint lock makes the TRUNCATE that
    /// the old logic went on to busy as well, so only a row put in by hand tells the two apart.
    pub(crate) static PASSIVE_ROW: Cell<Option<(i64, i64, i64)>> = const { Cell::new(None) };
}

/// Counts `HeldTransaction::abandon` calls, so a test can tell that path ran.
#[cfg(test)]
static ABANDONS: AtomicUsize = AtomicUsize::new(0);

// `DEFERRED_ENDS` is a static, which needs `Sync`, and its entries move between threads:
// `TakeAllStack` is `Sync` (and `Send`) exactly when its values are `Send`.
const _: () = {
    const fn send<T: Send>() {}
    send::<HeldTransaction>();
};

/// How a handle wants its store opened.
#[derive(Debug, Clone)]
pub struct OpenOptions {
    pub directory: PathBuf,
    pub timeout: Duration,
    pub requested: Requested,
    pub max_connections: u64,
    /// Page-cache size of each connection, in pages (`sqlite_cache_size`).
    pub cache_pages: u64,
    /// The WAL file's size limit in bytes (`wal_size_limit`, see [`crate::wal`]).
    pub wal_size_limit: u64,
    /// Run forced checkpoints after writes once the WAL is over the limit (`wal_checkpoint="auto"`).
    /// Off by default: checkpoints run on [`Store::checkpoint`] and, without waiting, on close.
    pub auto_checkpoint: bool,
    /// A plain cache's database or a `FanoutCache` shard (see [`Role`]). Checked against the
    /// database's stamp on every open, the fast path included.
    pub role: Role,
    /// The `size_limit` a database this open creates gets when `requested` names none:
    /// [`crate::schema::DEFAULT_SIZE_LIMIT`] for a plain cache, a shard's share of it for a
    /// `FanoutCache` (plan 13, section 4). An existing database keeps what it stores.
    pub default_size_limit: i64,
    /// What this handle asks of background maintenance (plan 28).
    pub maintenance: crate::background::Maintenance,
}

/// One database file's shared state. See the module docs.
#[derive(Debug)]
pub struct Store {
    directory: PathBuf,
    /// `directory` resolved (symlinks, `..`, relative paths), for matching a retired store to a
    /// later open of the same directory however it's spelled. Falls back to `directory`.
    canonical: PathBuf,
    file_id: FileId,
    /// This database's hit and miss counters in this process (`stats()`), shared with every later
    /// store on the same file.
    stats: Arc<crate::stats::Stats>,
    /// Held open so the inode stays reserved while any handle is open (see [`open_pin`]). Released
    /// when the last handle closes (D-018: nothing left open); the store is then `retired`, and the
    /// registry only revives it for the same directory, since the inode number may since have been
    /// reused.
    pin: Mutex<Option<FilePin>>,
    retired: AtomicBool,
    pool: Pool,
    write_lock: WriteLock,
    slots: Slots,
    /// The largest `max_connections` any handle on this store asked for.
    max_connections: AtomicU64,
    /// The largest `cache_pages` any handle on this store asked for. Each leased connection is
    /// brought up to it.
    cache_pages: AtomicU64,
    /// The largest `wal_size_limit` any handle on this store asked for (see [`crate::wal`]).
    wal_size_limit: AtomicU64,
    wal: crate::wal::WalState,
    /// Whether any handle asked for `wal_checkpoint="auto"`.
    auto_checkpoint: AtomicBool,
    /// The `-wal` file, computed once: the WAL check runs after every write.
    wal_path: PathBuf,
    /// Open handles. The pool drains when the last one closes. Signed: see [`Store::count_handle`].
    handles: AtomicIsize,
    /// Handles closed behind a stuck fork, still counted in `handles`, for the drain to release (see
    /// [`Store::release_handle`]).
    deferred_releases: AtomicUsize,
    /// Background maintenance's state on this store (plan 28): the turns in flight and the claims.
    upkeep: crate::background::Upkeep,
    /// This store's unlinks: the deleter's tickets, and the value files an unlink couldn't remove,
    /// even after retrying a Windows sharing violation (plan 25, R-M7), each left with no row, outside
    /// the totals, until `check(fix=True)` (plan 37, `crate::deleter`).
    deletes: Arc<crate::deleter::Deletes>,
    /// Cached copies of the persisted settings.
    limits: CachedLimits,
    /// A write transaction held across calls (`transact()`): its owner thread's operations run on
    /// the pinned connection. Locked only under
    /// the gate, and only for a moment: an operation borrows the connection (see
    /// [`Store::on_pinned`]) rather than keeping the mutex. `pinned_active` keeps the common
    /// no-hold path to one relaxed load.
    pinned: Mutex<PinnedSlot>,
    pinned_active: AtomicBool,
    /// The process generation `pinned_active` was last set in, so a transaction inherited across
    /// `fork()` never takes itself off the child's [`HELD_STORES`]. Written with the slot mutex held.
    pinned_generation: AtomicU64,
    /// What the database's stamp says it is, checked by `open::prepare` when the store was created.
    /// A handle that joins a live store skips `prepare`, so [`Store::join`] compares against this.
    role: Role,
}

/// A background maintenance turn in progress on a store (see [`Store::begin_background_turn`]).
/// Its reads and writes never wait (plan 28, decision 9) and refuse on a retired store. Dropping it
/// ends the turn: field order drops the store reference last, and every lease the turn took has
/// already gone back by then.
#[derive(Debug)]
pub(crate) struct BackgroundTurn<'a> {
    store: &'a Store,
    _turn: crate::genlock::SlotPermit<'a>,
}

impl BackgroundTurn<'_> {
    /// Runs `read` on a pooled connection only if that needs no waiting at all: a free slot, no fork
    /// pending, a live store, and no busy wait inside SQLite. None means it didn't run, or ran into
    /// a lock; any other failure (a lease that can't open, a read error) comes back as an error, so
    /// the turn can count it (decision 16).
    pub(crate) fn read<T>(&self, read: impl FnOnce(&Connection) -> Result<T>) -> Option<Result<T>> {
        let store = self.store;
        debug_assert_eq!(GATE.own_depth(), 0, "a background turn holds no gate level");
        if GATE.own_depth() > 0 {
            return None;
        }
        let _permit = store.slots.try_acquire(store.max_connections.load(Ordering::Acquire))?;
        let gate = GATE.try_enter_shared()?;
        if store.is_retired() {
            return None;
        }
        let lease = match store.lease(&gate, Duration::ZERO) {
            Ok(lease) => lease,
            // A store a fork made unusable is skipped, like one that's busy.
            Err(Error::Timeout { .. } | Error::Unusable) => return None,
            Err(error) => return Some(Err(error)),
        };
        match read(lease.conn()) {
            Err(Error::Timeout { .. }) => None,
            done => Some(done),
        }
    }

    /// Runs `write` in one write transaction only if that needs no waiting at all: this process's
    /// write lock free, a free slot, no fork pending, a live store, and SQLite's lock free too. The
    /// value files `write` returns in its [`Changed`] are unlinked after the commit, with every lock
    /// let go, as [`Store::write_files`] does. None means it didn't run, or ran into a lock (a busy
    /// `COMMIT` included); a store a fork left unusable (D-020) is skipped too.
    /// Other failures come back as errors. No WAL check follows, unlike `write_unpinned`: the turn's
    /// own checkpoint task runs after its deletes, and SQLite's auto-checkpoint still runs on commit.
    pub(crate) fn write_files<T>(
        &self,
        write: impl FnOnce(&RowWriter<'_>, &Connection) -> Result<Changed<T>>,
    ) -> Option<Result<T>> {
        let store = self.store;
        debug_assert_eq!(GATE.own_depth(), 0, "a background turn holds no gate level");
        let changed = {
            if crate::poison::check_usable(store.file_id).is_err() || GATE.own_depth() > 0 {
                return None;
            }
            let _token = store.write_lock.try_lock()?;
            let _permit = store.slots.try_acquire(store.max_connections.load(Ordering::Acquire))?;
            let gate = GATE.try_enter_shared()?;
            if store.is_retired() {
                return None;
            }
            let lease = match store.lease(&gate, Duration::ZERO) {
                Ok(lease) => lease,
                Err(Error::Timeout { .. } | Error::Unusable) => return None,
                Err(error) => return Some(Err(error)),
            };
            // No AttachedWindow is open, so the busy handler gives up at once.
            let tx = match WriteTx::begin(lease.conn(), Duration::ZERO) {
                Ok(tx) => tx,
                Err(Error::Timeout { .. }) => return None,
                Err(error) => return Some(Err(error)),
            };
            let written = write(&RowWriter::new(lease.conn(), Duration::ZERO), lease.conn());
            match written.and_then(|changed| tx.commit().map(|()| changed)) {
                Err(Error::Timeout { .. }) => return None,
                done => done,
            }
        };
        Some(changed.map(|changed| {
            debug_assert!(changed.created.is_none(), "a background write only deletes");
            store.unlink(changed.removed);
            changed.value
        }))
    }
}

/// What [`Store::release_under`] decided. A release that retired the store must wait for the
/// background turns on it to end, after letting go of its gate level, or say why it doesn't: so no
/// caller can drop the obligation by accident.
#[derive(Debug)]
#[must_use = "a retiring release waits for background turns, or says why it doesn't"]
pub(crate) struct Retirement<'a>(Option<&'a Store>);

/// The least a retiring release waits for the store's queued unlinks (plan 37), whatever is left of
/// its budget: enough for the deleter's one unlink in hand on a healthy volume.
pub(crate) const RELEASE_DELETES_FLOOR: Duration = Duration::from_millis(100);

impl Retirement<'_> {
    /// Waits, with no gate level held, until `deadline` (but at least [`TURN_DRAIN_FLOOR`]) for
    /// background turns on a store this release retired. Returns whether it retired the store.
    pub(crate) fn wait_for_turns(self, deadline: Instant) -> bool {
        self.0.inspect(|store| store.wait_for_background_turns(deadline)).is_some()
    }

    /// No wait: for a caller that holds a gate level or has no budget left. Every connection a turn
    /// leases after this is discarded when it's given back, since the store is retired, so the most
    /// that's open after the close is one turn's connection for one chunk. Returns whether it
    /// retired the store.
    pub(crate) fn without_waiting(self) -> bool {
        self.0.is_some()
    }
}

/// The connection of a held write transaction, already inside `BEGIN IMMEDIATE`.
#[derive(Debug)]
struct Pinned {
    owner: ThreadId,
    generation: u64,
    conn: PooledConn,
    /// Value files its writes replaced or created, settled when it ends (see [`Store::write_files`]).
    files: RefCell<HeldFiles>,
    /// It can't continue (see [`Error::TransactionAborted`]): later writes fail at once, and ending
    /// it rolls back.
    doomed: Cell<bool>,
}

/// A held transaction's value files, relative to the cache directory. The ones it replaced or
/// deleted are unlinked once it commits; the ones it created, once it rolls back (both through
/// [`Store::unlink`], so on a Python thread by the deleter).
#[derive(Debug, Default)]
struct HeldFiles {
    removed: Vec<String>,
    created: Vec<String>,
}

impl HeldFiles {
    /// How much is recorded, for [`HeldFiles::rewind`].
    fn mark(&self) -> (usize, usize) {
        (self.removed.len(), self.created.len())
    }

    /// Forgets what was recorded since `mark`, after a `ROLLBACK TO` undid those writes (nested
    /// operations' writes inside a failed one): their replaced rows are back, so those files stay,
    /// and returns the files they created, which no row refers to any more.
    fn rewind(&mut self, (removed, created): (usize, usize)) -> Vec<String> {
        self.removed.truncate(removed);
        self.created.split_off(created)
    }
}

/// What a write returns through [`Store::write_files`]: its result, and the value files (relative
/// to the cache directory) it replaced or deleted, and pointed a row at.
#[derive(Debug)]
pub(crate) struct Changed<T> {
    value: T,
    removed: Vec<String>,
    created: Option<String>,
}

impl<T> Changed<T> {
    /// A write that touched no value file.
    pub fn unchanged(value: T) -> Self {
        Self { value, removed: Vec::new(), created: None }
    }

    /// A write that replaced or deleted the rows in `removed`.
    pub fn removing(value: T, removed: impl IntoIterator<Item = Removed>) -> Self {
        Self { value, removed: removed.into_iter().filter_map(|r| r.filename).collect(), created: None }
    }

    /// And pointed a row at the value file `created`.
    pub fn creating(self, created: Option<String>) -> Self {
        Self { created, ..self }
    }
}

/// A store's copies of the persisted settings, as this process last read or wrote them.
#[derive(Debug)]
struct CachedLimits {
    /// For the attribute getters only: write paths read the current values inside their transaction.
    size_limit: AtomicI64,
    cull_limit: AtomicI64,
    /// The stored eviction policy's code, for the attribute only: write paths read it inside their
    /// transaction (plan 24, release 3, H2).
    eviction_policy: AtomicI64,
    /// The compression settings. A write chooses by these, before it takes any lock, so another
    /// process's `reset` reaches this store when it next reads the settings.
    compress: AtomicI64,
    compress_all: AtomicBool,
}

impl CachedLimits {
    fn new(limits: Limits) -> Self {
        Self {
            size_limit: AtomicI64::new(limits.size_limit),
            cull_limit: AtomicI64::new(limits.cull_limit),
            eviction_policy: AtomicI64::new(limits.eviction_policy.code()),
            compress: AtomicI64::new(i64::from(limits.compress)),
            compress_all: AtomicBool::new(limits.compress_all),
        }
    }

    fn load(&self) -> Limits {
        Limits {
            size_limit: self.size_limit.load(Ordering::Acquire),
            cull_limit: self.cull_limit.load(Ordering::Acquire),
            eviction_policy: crate::schema::EvictionPolicy::try_from(self.eviction_policy.load(Ordering::Acquire))
                .unwrap_or_default(),
            compress: i32::try_from(self.compress.load(Ordering::Acquire)).unwrap_or(0),
            compress_all: self.compress_all.load(Ordering::Acquire),
        }
    }

    fn store(&self, limits: Limits) {
        self.size_limit.store(limits.size_limit, Ordering::Release);
        self.cull_limit.store(limits.cull_limit, Ordering::Release);
        self.eviction_policy.store(limits.eviction_policy.code(), Ordering::Release);
        self.compress.store(i64::from(limits.compress), Ordering::Release);
        self.compress_all.store(limits.compress_all, Ordering::Release);
    }
}

/// How a write takes the write lock.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LockPriority {
    Normal,
    /// A maintenance loop that just stepped aside for waiting writers between chunks takes it back
    /// with priority (see [`WriteLock::lock_until_with_priority`]).
    AfterYield,
}

/// Where a held transaction's connection is.
#[derive(Debug)]
enum PinnedSlot {
    Empty,
    /// In the store, between operations.
    Here(Pinned),
    /// Lent to an operation running on its owner thread ([`Store::on_pinned`]). `abandoned` is set
    /// when the transaction was dropped inside one of its own operations (a GC finalizer, say),
    /// where it can't get the connection back: the operation rolls it back when it returns it.
    Lent {
        owner: ThreadId,
        generation: u64,
        abandoned: Option<Abandoned>,
    },
}

impl PinnedSlot {
    /// Whether `thread` holds a transaction here that this process can use.
    fn held_by(&self, thread: ThreadId) -> bool {
        match self {
            Self::Empty => false,
            Self::Here(p) => p.owner == thread && p.generation == gate::generation(),
            Self::Lent { owner, generation, .. } => *owner == thread && *generation == gate::generation(),
        }
    }
}

/// What a held transaction dropped inside one of its own operations still holds, released once
/// that operation has rolled it back.
#[derive(Debug)]
struct Abandoned {
    write_word: u64,
    hold: Option<HoldGuard<'static>>,
    share: Option<HeldShare<'static>>,
}

/// How long releasing a handle (`close()`, `del`) waits behind a pending fork before it defers. A
/// flat budget of its own: `min(timeout, 1 s)` would defer on ordinary forks with small timeouts, and
/// sharing the checkpoint's budget could leave the release nothing. An ordinary fork ends well inside
/// it, so `close()` waits it out and D-018 holds when it returns.
const RELEASE_BUDGET: Duration = Duration::from_secs(1);

/// The least a retiring release waits for a background turn on the store, however late its gate
/// entry was: about one turn's budget, so a turn mid-chunk can end. The wait otherwise shares the
/// release's own deadline. A turn refuses every chunk once the store retires, so a chunk in progress
/// is all it waits for, except a turn inside a WAL checkpoint (a PASSIVE copy took up to 1.4 s in the
/// soak) or closing the process's last connection on a large WAL, which can outlast it: the close
/// then returns with that one connection still open, briefly.
const TURN_DRAIN_FLOOR: Duration = Duration::from_millis(50);

/// How often that wait checks the count: like the gate's waits, a sleep-poll, with nothing to wake.
const TURN_DRAIN_POLL: Duration = Duration::from_micros(200);

/// Enters the gate until `deadline`. The timeout's number is filled in by whoever knows the budget
/// (`lockwait::retry`, `write_unpinned`'s mapping, `Store::open`, `Cache.pop`).
fn enter_until(deadline: Instant) -> Result<SharedGuard<'static>> {
    GATE.enter_shared_until(deadline).ok_or(Error::Timeout { seconds: 0.0 })
}

/// How often ending a held transaction re-checks for its connection while an operation on its
/// owner thread has it.
const LENT_POLL: Duration = Duration::from_micros(50);

thread_local! {
    /// Held transactions' connections lent to operations running on this thread, by store
    /// address. An operation nested inside one (a pickle hook that calls the cache) uses the same
    /// connection, so it runs inside the transaction and never waits for it.
    static LENT: RefCell<Vec<(usize, Rc<Pinned>)>> = const { RefCell::new(Vec::new()) };
}

/// A held transaction's connection lent to an operation on its owner thread. Dropping it hands the
/// connection back to the store, or rolls the transaction back if it was abandoned meanwhile.
struct Lend<'s, 'g> {
    store: &'s Store,
    gate: &'g SharedGuard<'g>,
    pinned: Option<Rc<Pinned>>,
}

impl<'s, 'g> Lend<'s, 'g> {
    fn new(store: &'s Store, gate: &'g SharedGuard<'g>, pinned: Pinned) -> Self {
        let pinned = Rc::new(pinned);
        LENT.with(|lent| lent.borrow_mut().push((store.key(), Rc::clone(&pinned))));
        Self { store, gate, pinned: Some(pinned) }
    }

    fn pinned(&self) -> &Pinned {
        // Always Some until drop.
        self.pinned.as_deref().unwrap_or_else(|| unreachable!("lend used after drop"))
    }
}

impl Drop for Lend<'_, '_> {
    fn drop(&mut self) {
        let key = self.store.key();
        LENT.with(|lent| {
            let mut lent = lent.borrow_mut();
            if let Some(at) = lent.iter().rposition(|(k, _)| *k == key) {
                lent.remove(at);
            }
        });
        // Nested operations' clones are dropped before they return, so this is the last one.
        let Some(Ok(pinned)) = self.pinned.take().map(Rc::try_unwrap) else {
            unreachable!("a nested operation kept a held transaction's connection");
        };
        let mut slot = self.store.pinned.lock().unwrap_or_else(PoisonError::into_inner);
        match std::mem::replace(&mut *slot, PinnedSlot::Empty) {
            PinnedSlot::Lent { abandoned: Some(abandoned), .. } => {
                self.store.set_pinned_active(false);
                drop(slot);
                let (_, garbage) = close_pinned(self.store, self.gate, pinned, false, Duration::ZERO);
                // In `HeldTransaction::end`'s order: the write lock, the D-020 hold, then the gate level.
                let Abandoned { write_word, hold, share } = abandoned;
                self.store.write_lock.release_raw(write_word);
                drop(hold);
                drop(share);
                // This operation's own gate level is still held, but not the write lock.
                self.store.unlink(garbage);
            }
            _ => *slot = PinnedSlot::Here(pinned),
        }
    }
}

impl Store {
    /// Opens (or joins) the store for `options.directory` and registers one more handle on it.
    pub fn open(options: &OpenOptions) -> Result<Arc<Self>> {
        // One deadline for the lookup, the open sequence and a joining handle's write.
        let deadline = lockwait::deadline_after(Instant::now(), options.timeout);
        Self::open_until(options, deadline).map_err(|error| match error {
            Error::Timeout { .. } => Error::Timeout { seconds: options.timeout.as_secs_f64() },
            other => other,
        })
    }

    /// [`Store::open`] for a plain `Cache`, in `options.directory` or, when that holds a cache in
    /// another format, its versioned subdirectory ([`crate::layout::resolve`], plan 26). The result
    /// says which, and why.
    pub fn open_resolving(options: &OpenOptions) -> Result<crate::layout::Resolved<Arc<Self>>> {
        debug_assert_eq!(options.role, Role::Plain, "a shard never redirects");
        let deadline = lockwait::deadline_after(Instant::now(), options.timeout);
        crate::layout::resolve(
            &options.directory,
            crate::layout::Kind::Plain,
            options.timeout,
            deadline,
            |directory| {
                let options = OpenOptions { directory: directory.to_path_buf(), ..options.clone() };
                Self::open_until(&options, deadline)
            },
            |store| store.release_handle(),
        )
        .map_err(|error| match error {
            Error::Timeout { .. } => Error::Timeout { seconds: options.timeout.as_secs_f64() },
            other => other,
        })
    }

    /// [`Store::open`] under a deadline the caller already took, so a `FanoutCache` opens all its
    /// shards under one `timeout`. A timeout's number is left for the caller, who knows the budget.
    ///
    /// A plain cache looks for a `FanoutCache` manifest before its database can be created, so a
    /// mistaken `Cache(root)` leaves nothing behind, and again once it has its store, so a
    /// `FanoutCache` that created its manifest meanwhile is noticed too: of two racing creators at
    /// least one is refused (plan 13, section 1).
    pub fn open_until(options: &OpenOptions, deadline: Instant) -> Result<Arc<Self>> {
        Self::validate(options)?;
        if options.role != Role::Plain {
            // A shard never creates its root: a root deleted mid-open must stay deleted (plan 15, R3).
            open::ensure_shard_directory(&options.directory)?;
            return Self::open_store(options, deadline);
        }
        // Before the directory can be created: a child that can use no cache leaves nothing new
        // behind (a shard's root was refused the same way, in `fanout::open_manifest`).
        crate::poison::refuse_if_nothing_is_usable()?;
        open::ensure_directory(&options.directory)?;
        crate::fanout::refuse_manifest(&options.directory)?;
        let store = Self::open_store(options, deadline)?;
        #[cfg(test)]
        shard_identity::after_open_store(&options.directory);
        if let Err(error) = crate::fanout::refuse_manifest(&options.directory) {
            store.release_now_or_defer();
            return Err(error);
        }
        Ok(store)
    }

    /// Refuses settings no store can honor, before anything touches the disk.
    fn validate(options: &OpenOptions) -> Result<()> {
        if options.max_connections == 0 {
            return Err(Error::InvalidSetting("max_connections must be at least 1".into()));
        }
        if options.cache_pages == 0 {
            return Err(Error::InvalidSetting("sqlite_cache_size must be at least 1 page".into()));
        }
        if options.wal_size_limit < crate::wal::MIN_SIZE_LIMIT {
            return Err(Error::InvalidSetting(format!(
                "wal_size_limit must be at least {} bytes",
                crate::wal::MIN_SIZE_LIMIT
            )));
        }
        if options.default_size_limit < crate::schema::MIN_SIZE_LIMIT {
            return Err(Error::InvalidSetting(format!(
                "a new database's size_limit must be at least {} bytes, got {}",
                crate::schema::MIN_SIZE_LIMIT,
                options.default_size_limit
            )));
        }
        options.requested.validate()?;
        options.role.validate()
    }

    /// Finds or opens the store and registers a handle on it; see [`Store::open_until`].
    fn open_store(options: &OpenOptions, deadline: Instant) -> Result<Arc<Self>> {
        let db_path = open::db_path(&options.directory);
        let left = || deadline.saturating_duration_since(Instant::now());

        // Fast path: another handle in this process already has the store.
        if let Some(store) = Self::lookup(&db_path, deadline, options.maintenance)? {
            store.join(options, left())?;
            return Ok(store);
        }

        // Before the retry, so the gate level below isn't kept across it.
        let canonical = canonical_directory(&options.directory);

        // Open outside the registry lock (the open sequence may wait on other processes). Then, if
        // another thread registered a live store for the file meanwhile (two first opens racing),
        // join it and hand it this connection, before any pin is opened: a connection or pin closed
        // beside its live pool would stay open as a pending descriptor (D-017, plan 20). Otherwise
        // open the pin and insert if absent. One gate level covers the open, the pin and the insert
        // below: they hold `conn` and the pin, which must close under the gate, and the adopted
        // connection's generation must be the one it was opened in.
        let opening = lockwait::retry(left(), |attempt_deadline| {
            let gate = enter_until(attempt_deadline)?;
            // Which file the connection is on (plan 20): taken as X when the path showed X right after
            // the open, and X or nothing (a new cache) right before it. With both reads on X, the
            // connection is on another file only if something outside replaced the path twice around
            // the open; a file replaced once fails the checks below.
            let before = file_id_at(&db_path);
            check_usable_at(&db_path)?; // Under the level: a child's after-fork scan has run.
            let mut conn = open::connect(&options.directory, options.timeout)?;
            let generation = gate::generation();
            let conn_file = file_id_at(&db_path).filter(|opened| before.is_none_or(|b| b == *opened));
            let limits = open::prepare_creating(
                &mut conn,
                options.requested,
                options.role,
                options.default_size_limit,
                options.timeout,
            )?;
            #[cfg(test)]
            open_race::after_prepare(&options.directory);
            if let Some(id) = conn_file {
                let stores = registry(&gate);
                if let Some(store) = Self::claim_live(&stores, id, directory_check(&canonical), options.maintenance) {
                    drop(stores);
                    // The claim is the closure's last fallible step, so `retry` never runs it twice.
                    store.adopt(&gate, conn, generation, options.max_connections);
                    return Ok(Opening::Joined(store));
                }
            }
            let (pin, file_id) = open_pin(&gate, &db_path)?;
            Ok(Opening::Opened { gate, conn, generation, conn_file, limits, pin, file_id })
        })?;
        let (gate, conn, generation, conn_file, limits, pin, file_id) = match opening {
            // No gate level here: `join`'s write enters the gate itself, as on the fast path.
            Opening::Joined(store) => {
                store.join(options, left())?;
                return Ok(store);
            }
            Opening::Opened { gate, conn, generation, conn_file, limits, pin, file_id } => {
                (gate, conn, generation, conn_file, limits, pin, file_id)
            }
        };
        let conn_on_file = conn_file == Some(file_id);

        let mut stores = registry(&gate);
        // A live store for this file, or a retired one that a closed handle still holds: join it
        // (reviving a retired one), so a file never has two stores, and two write locks, at once.
        if let Some(existing) = Self::find(&stores, file_id, &canonical) {
            let (revived, unused) = existing.claim(&stores, Some(pin), options.maintenance);
            if revived {
                existing.cache_limits(limits);
            }
            drop(stores);
            drop(unused);
            if conn_on_file {
                existing.adopt(&gate, conn, generation, options.max_connections);
            } else {
                drop(conn);
            }
            drop(gate);
            existing.join(options, left())?;
            return Ok(existing);
        }
        if !conn_on_file {
            // The file was replaced while it was opened: `prepare_creating` checked the old one's
            // role and format, and its connection would serve the old file's rows.
            drop((stores, conn, pin)); // In that order, then the level they closed under.
            drop(gate);
            let replaced = std::io::Error::other("the database file was replaced while it was being opened");
            return Err(Error::Io { path: db_path, source: replaced });
        }
        let stats = crate::stats::for_file(file_id, &canonical);
        let store = Arc::new(Self {
            directory: options.directory.clone(),
            canonical,
            file_id,
            stats,
            pin: Mutex::new(Some(pin)),
            retired: AtomicBool::new(false),
            pool: Pool::new(&gate, usize::try_from(options.max_connections).unwrap_or(usize::MAX), file_id),
            write_lock: WriteLock::new(),
            slots: Slots::new(),
            max_connections: AtomicU64::new(options.max_connections),
            cache_pages: AtomicU64::new(options.cache_pages),
            wal_size_limit: AtomicU64::new(options.wal_size_limit),
            wal: crate::wal::WalState::new(),
            auto_checkpoint: AtomicBool::new(options.auto_checkpoint),
            wal_path: db_path.with_extension("sqlite-wal"),
            handles: AtomicIsize::new(1),
            deferred_releases: AtomicUsize::new(0),
            upkeep: Self::new_upkeep(&gate, &stores, options.maintenance),
            deletes: Arc::default(),
            limits: CachedLimits::new(limits),
            pinned: Mutex::new(PinnedSlot::Empty),
            pinned_active: AtomicBool::new(false),
            pinned_generation: AtomicU64::new(0),
            // `prepare` just checked the stamp against it.
            role: options.role,
        });
        store.register(&gate, &mut stores);
        drop(stores);
        // Seed the pool with the connection the open sequence used.
        store.adopt(&gate, conn, generation, options.max_connections);
        Ok(store)
    }

    /// Whether a store in this process, live or retired, has `db_path`'s database, so
    /// `remove_old_formats()` never removes one (plan 26, H2). Matched by file id, as an open is. A
    /// retired store's file id may since have been reused; that only ever leaves a file in place.
    pub fn is_open_in_process(db_path: &Path, deadline: Instant) -> Result<bool> {
        let Ok(id) = file_id(db_path) else { return Ok(false) };
        let gate = enter_until(deadline)?;
        let stores = registry(&gate);
        Ok(stores.iter().filter_map(Weak::upgrade).any(|store| store.file_id == id))
    }

    /// A live store for `db_path`, with one more handle registered on it. A retired one is left to
    /// the slow path, which has the pinned file to revive it with. Times out with no handle claimed.
    fn lookup(db_path: &Path, deadline: Instant, asked: crate::background::Maintenance) -> Result<Option<Arc<Self>>> {
        let Ok(id) = file_id(db_path) else { return Ok(None) };
        // Windows matches on the directory too (see `directory_check`).
        #[cfg(windows)]
        let Some(canonical) = db_path.parent().map(canonical_directory) else {
            return Ok(None);
        };
        #[cfg(windows)]
        let directory = Some(canonical.as_path());
        #[cfg(not(windows))]
        let directory = None;
        let gate = enter_until(deadline)?;
        // Under the level, so a child's after-fork scan has run (plan 32): no handle on a file this
        // process inherited a connection to.
        crate::poison::check_usable(id)?;
        let stores = registry(&gate);
        Ok(Self::claim_live(&stores, id, directory, asked))
    }

    /// Whether this store is for the database `id`, in the directory `canonical` when one is given
    /// (see [`directory_check`]).
    fn is_for(&self, id: FileId, canonical: Option<&Path>) -> bool {
        self.file_id == id && canonical.is_none_or(|dir| self.canonical == dir)
    }

    /// The live store for the file `id` (in `canonical`, if given), with one more handle registered
    /// on it, or None. A live store already has its pin, so the claim takes none and hands none back.
    fn claim_live(
        stores: &MutexGuard<'_, Vec<Weak<Self>>>,
        id: FileId,
        canonical: Option<&Path>,
        asked: crate::background::Maintenance,
    ) -> Option<Arc<Self>> {
        let store = stores.iter().filter_map(Weak::upgrade).find(|s| s.is_for(id, canonical) && !s.is_retired())?;
        let (_, unused) = store.claim(stores, None, asked);
        debug_assert!(unused.is_none(), "a live store handed back a pin it was never given");
        Some(store)
    }

    /// Takes a connection the open sequence made into this store's pool (see [`Pool::adopt`]), raising
    /// the pool's idle cap to `max_connections` first so a handle that asks for more keeps its own
    /// (`join` raises it too, afterwards). A retired store doesn't pool: the connection is closed.
    fn adopt(&self, gate: &SharedGuard<'_>, conn: Connection, generation: u64, max_connections: u64) {
        // Raised before `join`, which may still refuse this handle: harmless, since the cap only ever
        // rises, and `join` would raise it the same way.
        self.pool.raise_max_idle(usize::try_from(max_connections).unwrap_or(usize::MAX));
        if self.is_retired() {
            drop(conn);
            return;
        }
        self.pool.adopt(gate, conn, generation);
        // As in `give_back`: a release that retired the store meanwhile cleared the pool before this
        // push (then this clears it) or after (then it already did).
        if self.is_retired() {
            self.pool.clear(gate);
        }
    }

    /// The store for `file_id` in `stores`: a live one (in the same directory too, on Windows; see
    /// [`directory_check`]), else a retired one for the same directory (`canonical`, resolved). A
    /// retired store no longer pins its inode, so a file elsewhere may have reused the number; only
    /// the same directory makes it the same cache.
    fn find(stores: &[Weak<Self>], file_id: FileId, canonical: &Path) -> Option<Arc<Self>> {
        let mut retired = None;
        let live_directory = directory_check(canonical);
        for store in stores.iter().filter_map(Weak::upgrade).filter(|s| s.file_id == file_id) {
            if !store.is_retired() {
                if store.is_for(file_id, live_directory) {
                    return Some(store);
                }
                // Windows only: another directory's file with the same 64-bit index (R-M6).
                continue;
            }
            // Prefer one still in use by path (handles > 0), so it isn't left serving the file
            // beside another.
            let in_use = |s: &Arc<Self>| s.handles.load(Ordering::Acquire) > 0;
            if store.canonical == canonical && !retired.as_ref().is_some_and(in_use) {
                retired = Some(store);
            }
        }
        retired
    }

    /// Registers one more handle (`delta` = 1) or releases one (`delta` = -1), and decides from the
    /// resulting count whether the store is live. Called with the registry locked (`stores` is the
    /// proof), so registering and the last release never interleave.
    ///
    /// The count is signed and the decision depends only on where it lands, so the order of a
    /// handle's own add and release doesn't matter: a Python handle reused on one thread while it's
    /// closed on another may release before it adds (the count dips to -1), and the store still
    /// ends up retired with no handles. A store that goes from no handles to some is revived with
    /// `pin` (its database file, freshly opened), unless another live store already serves that
    /// file (the same directory reached by another path while this one was retired): then it stays
    /// retired and keeps working by path (without pooling: each operation reconnects). With other
    /// handles live, a release that lands first can retire the store for a moment (pin released,
    /// pool cleared) until the matching add revives it. Returns whether it was revived, and a pin for
    /// the caller to close once the registry is released (it's never closed under the registry, which
    /// never waits on I/O): the store's own if it retired, or `pin` if it wasn't needed, which
    /// includes an add that lands at or below zero behind a release that outran it.
    #[must_use = "the pin it returns must be closed after the registry is released"]
    fn count_handle(
        &self,
        stores: &MutexGuard<'_, Vec<Weak<Self>>>,
        delta: isize,
        pin: Option<FilePin>,
        asked: Option<crate::background::Maintenance>,
    ) -> (bool, Option<FilePin>) {
        let after = self.handles.fetch_add(delta, Ordering::AcqRel) + delta;
        let mut slot = self.pin.lock().unwrap_or_else(PoisonError::into_inner);
        if after <= 0 {
            self.retired.store(true, Ordering::Release);
            // `pin` goes back too, never dropped here: a close under the registry is the I/O it
            // must never do (`slot` is empty whenever a caller brings a pin, so at most one is Some).
            return (false, slot.take().or(pin));
        }
        if !self.is_retired() {
            drop(slot);
            if let Some(asked) = asked {
                self.ask_maintenance(stores, asked, false);
            }
            return (false, pin);
        }
        let other_live = stores
            .iter()
            .filter_map(Weak::upgrade)
            .any(|s| !std::ptr::eq(Arc::as_ptr(&s), self) && s.file_id == self.file_id && !s.is_retired());
        if other_live {
            return (false, pin);
        }
        let Some(pin) = pin else {
            return (false, None);
        };
        *slot = Some(pin);
        self.retired.store(false, Ordering::Release);
        drop(slot);
        if let Some(asked) = asked {
            self.ask_maintenance(stores, asked, true);
        }
        (true, None)
    }

    /// Merges a handle's maintenance request into the store's, under the registry and in the same
    /// step that counts the handle (plan 28, decisions 3 and 15): the shortest interval wins, a
    /// handle with its own clock vetoes, and a revive starts over from this handle's ask. Gathers the
    /// other stores' spread only when this store is being placed, and wakes the thread only when its
    /// next turn came earlier, so reopening an open cache stays cheap.
    fn ask_maintenance(
        &self,
        stores: &MutexGuard<'_, Vec<Weak<Self>>>,
        asked: crate::background::Maintenance,
        revived: bool,
    ) {
        if asked == crate::background::Maintenance::OFF && !revived {
            return;
        }
        let others = if self.upkeep.needs_placement(stores, asked) {
            // One store's mutex at a time, and never this store's meanwhile. A temporary `Arc` here
            // can't be a store's last unless that store is retired with its pool cleared and its pin
            // taken, so dropping it frees memory only.
            stores
                .iter()
                .filter_map(Weak::upgrade)
                .filter(|other| !std::ptr::eq(Arc::as_ptr(other), self))
                .filter_map(|other| other.upkeep.spread(stores))
                .collect()
        } else {
            Vec::new()
        };
        if self.upkeep.ask(stores, crate::background::worker::mono_ms(), asked, revived, others) {
            crate::background::worker::ensure_running(stores);
        }
    }

    /// Registers one more handle; see [`Store::count_handle`], whose result it returns.
    #[must_use = "the pin it returns must be closed after the registry is released"]
    fn claim(
        &self,
        stores: &MutexGuard<'_, Vec<Weak<Self>>>,
        pin: Option<FilePin>,
        asked: crate::background::Maintenance,
    ) -> (bool, Option<FilePin>) {
        self.count_handle(stores, 1, pin, Some(asked))
    }

    /// Applies a joining handle's settings (its handle is already registered by [`Store::claim`]):
    /// checks its role against the store's, raises the connection cap if asked, and applies
    /// explicitly requested settings, writing only if they differ from what's stored, within
    /// `timeout`. On failure the handle is released again, with no wait: the open has already used
    /// its whole budget.
    fn join(self: &Arc<Self>, options: &OpenOptions, timeout: Duration) -> Result<()> {
        // First, before anything is raised or written: the fast path (`lookup`) never runs
        // `prepare`, so this is the only stamp check a handle joining a live store gets. The error
        // names the path this caller gave, not the first opener's spelling of it.
        if let Err(error) = open::check_role(&open::db_path(&options.directory), options.role, self.role) {
            self.release_now_or_defer();
            return Err(error);
        }
        self.max_connections.fetch_max(options.max_connections, Ordering::AcqRel);
        self.pool.raise_max_idle(usize::try_from(options.max_connections).unwrap_or(usize::MAX));
        self.cache_pages.fetch_max(options.cache_pages, Ordering::AcqRel);
        self.wal_size_limit.fetch_max(options.wal_size_limit, Ordering::AcqRel);
        if options.auto_checkpoint {
            self.auto_checkpoint.store(true, Ordering::Release);
        }
        if options.requested == Requested::default() {
            return Ok(());
        }
        match self.set_limits(timeout, options.requested) {
            Ok(_) => Ok(()),
            Err(error) => {
                self.release_now_or_defer();
                Err(error)
            }
        }
    }

    /// Persists the limits `requested` names, keeping the others, and returns them all (`reset`,
    /// and a handle that opens with explicit limits). Writes only if they change (D-019).
    ///
    /// # Errors
    ///
    /// An invalid value ([`Requested::validate`]), or the write's errors.
    pub fn set_limits(&self, timeout: Duration, requested: Requested) -> Result<Limits> {
        requested.validate()?;
        // Inside a held transaction the write isn't final: a rollback would leave the cached limits
        // (which this process culls by) wrong.
        if self.held_by_this_thread() {
            return Err(Error::InsideTransaction(
                "reset() can't change a limit inside this thread's transaction on the cache: a rollback \
                 would leave this process culling by the wrong limit",
            ));
        }
        let limits = self.write(timeout, |_writer, tx| {
            let stored = open::read_limits(tx, timeout)?;
            let wanted = requested.over(stored);
            if wanted != stored {
                open::store_limits(tx, wanted, stored, timeout)?;
            }
            Ok(wanted)
        })?;
        self.cache_limits(limits);
        Ok(limits)
    }

    /// The limits as stored now (another process may have changed them), refreshing the cached copy.
    ///
    /// # Errors
    ///
    /// The read's errors.
    pub fn read_limits(&self, timeout: Duration) -> Result<Limits> {
        let limits = self.read(timeout, |conn| open::read_limits(conn, timeout))?;
        self.cache_limits(limits);
        Ok(limits)
    }

    /// Releases the handle a failed open registered, with no wait (the open has used its budget):
    /// now if the gate lets it in, else behind the pending fork.
    fn release_now_or_defer(self: &Arc<Self>) {
        match GATE.try_enter_shared() {
            // No sweep, and no wait for background turns: a failed open has used its budget.
            Some(gate) => {
                let _ = self.release_under(&gate).without_waiting();
            }
            None => self.defer_release(),
        }
    }

    /// Registers one more handle if `claim` says this caller should (a closed handle that's used
    /// again rejoins its store: `claim` flips its closed flag). It enters the gate first, so a
    /// timeout leaves the handle closed and nothing counted. A retired store is revived if its
    /// database file is still the one it was opened on; otherwise it stays retired and keeps working
    /// by path, and a new open of the directory gets a new store.
    pub fn add_handle_until(
        &self,
        deadline: Instant,
        asked: crate::background::Maintenance,
        claim: impl FnOnce() -> bool,
    ) -> Result<()> {
        let gate = enter_until(deadline)?;
        // Before the claim: a handle closed in a child that can't use this file stays closed, and
        // no pin is opened on the file (plan 32). Under the level, so the after-fork scan has run.
        crate::poison::check_usable(self.file_id)?;
        if !claim() {
            return Ok(());
        }
        // The usual case: the store is live (another handle kept it so), and needs no pin. Decided
        // under the registry, where retirement can't change (`count_handle`). No speculative pin
        // here: SQLite's unix VFS defers closing a descriptor on the database while any connection
        // in the process holds a lock on it, which every pooled connection does in WAL mode, so a
        // pin opened and closed beside a live pool would stay open as a bare fd on the database
        // until the pool emptied (the next fork, or the last close): one over D-017's budget, as the
        // soak's fd check found when a `set` in flight on one thread met a `close()` on another.
        {
            let stores = registry(&gate);
            if !self.is_retired() {
                let (_, unused) = self.claim(&stores, None, asked);
                drop(stores);
                debug_assert!(unused.is_none(), "a live store handed back a pin it was never given");
                return Ok(());
            }
        }
        // Retired: opened before taking the registry again, which never waits on I/O. Another thread
        // may revive the store meanwhile; then this pin is unused and its close may be deferred as
        // above, once, which is the price of never doing I/O under the registry.
        let db_path = open::db_path(&self.directory);
        let pin = open_pin(&gate, &db_path).ok().filter(|(_, id)| *id == self.file_id).map(|(pin, _)| pin);
        let stores = registry(&gate);
        let (_, unused) = self.claim(&stores, pin, asked);
        drop(stores);
        drop(unused);
        Ok(())
    }

    /// Unregisters a handle. When the last one closes, every pooled connection is closed (D-018),
    /// and the store is retired: it stops pinning its file, and the registry only hands it out
    /// again to a handle on the same directory and file. The store itself stays usable: a later
    /// operation reopens connections.
    ///
    /// Never fails, and returns within about a second whatever a fork does, plus the empty-folder
    /// sweep's budget. A fork that outlasts it leaves the release for the drain at its end. The
    /// release that retires the store waits for background maintenance turns on it within the same
    /// second (at least 50 ms, so a turn mid-chunk can end).
    pub fn release_handle(self: &Arc<Self>) {
        self.release_handle_within(RELEASE_BUDGET);
    }

    fn release_handle_within(self: &Arc<Self>, budget: Duration) {
        let deadline = lockwait::deadline_after(Instant::now(), budget);
        match GATE.enter_shared_until(deadline) {
            Some(gate) => {
                let retirement = self.release_under(&gate);
                drop(gate);
                if retirement.wait_for_turns(deadline) {
                    // The last handle: its files go before `close()` returns (plan 37), so a caller
                    // that removes the directory next doesn't race the deleter.
                    self.settle_deletes(deadline.max(Instant::now() + RELEASE_DELETES_FLOOR));
                    self.sweep_value_dirs(spill::SWEEP_MIN_AGE);
                }
            }
            None => self.defer_release(),
        }
    }

    /// Removes this store's empty value directories (plan 17), after the release that retired it or
    /// after `clear()`: at most [`spill::SWEEP_BUDGET`], with the interpreter released. Skipped while
    /// this thread holds a gate level, a held transaction's included: a walk then would keep a
    /// pending fork waiting. Skipped for a `FanoutCache`'s shards, whose closes would otherwise take one
    /// budget each: background maintenance sweeps them instead, a shard per turn (plan 28). Never fails.
    pub(crate) fn sweep_value_dirs(&self, min_age: Duration) {
        // Nor in a child that can't use this file: the directory is the parent's to tidy (plan 32).
        if self.role != Role::Plain || GATE.own_depth() > 0 || self.is_poisoned() {
            return;
        }
        let deadline = lockwait::deadline_after(Instant::now(), spill::SWEEP_BUDGET);
        let start = spill::sweep_start();
        gate::run_blocking(|| spill::sweep(&self.directory, deadline, min_age, start));
    }

    /// The release itself, on a level the caller holds. Returns whether it retired the store (this
    /// was the last handle), as a [`Retirement`] the caller must act on: decided under the registry,
    /// so of two threads closing the last two handles at once exactly one sees it.
    fn release_under(&self, gate: &SharedGuard<'_>) -> Retirement<'_> {
        // Decided under the registry, like `claim`: an open that finds this store either registers
        // its handle first (and this isn't the last), or finds it retired.
        let stores = registry(gate);
        let (_, unpinned) = self.count_handle(&stores, -1, None, None);
        let retired = self.is_retired();
        drop(stores);
        drop(unpinned);
        if retired {
            self.pool.clear(gate);
        }
        Retirement(retired.then_some(self))
    }

    /// Leaves one handle's release for the drain at the end of the pending fork. Until then the
    /// store just looks like it has one more handle; the count is signed and decided by where it
    /// lands, so a reopen meanwhile balances. An entry in [`DEFERRED_OWNERS`] keeps the store in the
    /// registry even if this was its last other `Arc`, so the drain can close its pin and connections
    /// under the gate, and the drain then drops the entry. A later open of the directory revives the
    /// store if something else still owns it, as with any retired store.
    ///
    /// Counted before the entry goes in: the drain takes the entries before it reads the counts, so it
    /// never drops an entry for a release it won't make. A drain between the two makes the release
    /// while the caller's `Arc` keeps the store alive, and the flag, set after both, gets the entry
    /// dropped by this thread's try or by the pending fork's drain.
    fn defer_release(self: &Arc<Self>) {
        // The drain is process-wide, so it can close another store's last connection on a large WAL:
        // with the interpreter released, wherever this release was running.
        GATE.defer(
            || {
                self.deferred_releases.fetch_add(1, Ordering::SeqCst);
                DEFERRED_OWNERS.push(Arc::clone(self));
            },
            || gate::run_blocking(drain_deferred_releases),
        );
    }

    /// Open handles, deferred releases included (for tests).
    #[must_use]
    pub fn handles(&self) -> isize {
        self.handles.load(Ordering::Acquire)
    }

    /// Open handles net of the releases deferred behind a pending fork: what the count will be once
    /// the fork's drain runs. A test that asserts the count right after a release can run while
    /// another test in the same process holds a simulated fork, which defers that release, so it
    /// asserts this and not [`Store::handles`] unless the deferral is what it tests. During a drain
    /// it reads one high for the instant between the deferred count's reset and each release.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn settled_handles(&self) -> isize {
        self.handles
            .load(Ordering::Acquire)
            .saturating_sub(isize::try_from(self.deferred_releases.load(Ordering::SeqCst)).unwrap_or(isize::MAX))
    }

    /// Returns a leased connection: to the pool, or closed if the store is retired (a lease or a
    /// held transaction that outlived the last handle), so nothing stays open after the last
    /// close (D-018).
    ///
    /// `background::model` rebuilds this protocol for shuttle: keep the two in step.
    fn give_back(&self, gate: &SharedGuard<'_>, pooled: PooledConn) {
        if self.is_retired() {
            self.pool.discard(gate, pooled);
            return;
        }
        // Checked again after the checkin: a release that retired the store in between cleared the
        // pool either before this checkin (then this clears it) or after (then it already did).
        self.pool.checkin(gate, pooled);
        if self.is_retired() {
            self.pool.clear(gate);
        }
    }

    /// A new store's maintenance state, under the registry: its schedule placed among the other
    /// stores' (plan 28, decision 7).
    fn new_upkeep(
        gate: &SharedGuard<'_>,
        stores: &MutexGuard<'_, Vec<Weak<Self>>>,
        asked: crate::background::Maintenance,
    ) -> crate::background::Upkeep {
        use crate::background::schedule::Schedule;
        let others: Vec<_> = if asked.interval_ms == 0 {
            Vec::new()
        } else {
            stores
                .iter()
                .filter_map(Weak::upgrade)
                .filter_map(|other| other.upkeep.tending(gate).schedule.spread())
                .collect()
        };
        let mut schedule = Schedule::new(crate::background::worker::mono_ms(), asked.interval_ms, others);
        if asked.own_clock {
            schedule.veto();
        }
        crate::background::Upkeep::new(schedule)
    }

    /// Adds a new store to the registry, pruning dead entries, and wakes background maintenance if
    /// the store wants it.
    fn register(self: &Arc<Self>, gate: &SharedGuard<'_>, stores: &mut MutexGuard<'_, Vec<Weak<Self>>>) {
        stores.retain(|weak| weak.strong_count() > 0);
        stores.push(Arc::downgrade(self));
        if self.upkeep.tending(gate).schedule.is_on() {
            crate::background::worker::ensure_running(stores);
        }
    }

    /// How background maintenance has gone on this store in this process (plan 28, decision 16). The
    /// counters are always there; the last error is left out behind a pending fork.
    #[must_use]
    pub fn maintenance_health(&self) -> crate::background::Health {
        let mut health = self.upkeep.health();
        // A closed cache gets no turns, whatever its schedule says.
        if self.is_retired() {
            health.interval_ms = 0;
        }
        health
    }

    /// The failure a maintenance turn raised since the last call, if any, for the caller to log once:
    /// one relaxed load when there's none, so the request path can ask every time (decision 16).
    #[must_use]
    pub fn take_maintenance_warning(&self) -> Option<String> {
        if !self.upkeep.take_warning() {
            return None;
        }
        let Some(gate) = GATE.try_enter_shared() else {
            // Behind a fork: ask again on a later call.
            self.upkeep.raise_warning();
            return None;
        };
        self.upkeep.tending(&gate).last_error.clone()
    }

    /// Every store in the registry, collected under it and returned after it's released, so no
    /// `Arc` is ever dropped under the registry mutex (the caller drops them under its level).
    pub(crate) fn all_in_registry(gate: &SharedGuard<'_>) -> Vec<Arc<Self>> {
        registry(gate).iter().filter_map(Weak::upgrade).collect()
    }

    /// Runs `f` under the registry.
    pub(crate) fn with_registry<T>(gate: &SharedGuard<'_>, f: impl FnOnce(&MutexGuard<'_, Vec<Weak<Self>>>) -> T) -> T {
        f(&registry(gate))
    }

    pub(crate) fn is_retired(&self) -> bool {
        self.retired.load(Ordering::Acquire)
    }

    /// Starts a background maintenance turn on this store, if it's live and no fork is pending: the
    /// release that retires it then waits for the turn to end, so nothing the turn opened is still
    /// open when the last `close()` returns (D-018). The turn holds no gate level while it runs;
    /// each read and write enters on its own and refuses once the store has retired. None means no
    /// turn: retired, or behind a fork. Called with no gate level held.
    pub(crate) fn begin_background_turn(&self) -> Option<BackgroundTurn<'_>> {
        debug_assert_eq!(GATE.own_depth(), 0, "a background turn begins with no gate level held");
        let gate = GATE.try_enter_shared()?;
        let stores = registry(&gate);
        if self.is_retired() {
            return None;
        }
        let turn = self.upkeep.turns_in_flight.try_acquire(u64::MAX)?;
        drop(stores);
        Some(BackgroundTurn { store: self, _turn: turn })
    }

    /// After the release that retired this store, with no gate level held: waits, with the
    /// interpreter released, until `deadline` (at least [`TURN_DRAIN_FLOOR`] from now) for background
    /// turns already running on it to end. A turn's leases go back to a retired pool, which closes
    /// them, so once the count is zero nothing of theirs is open. Stops early if the store is revived
    /// meanwhile, since the turns are then a live store's. Skipped at gate depth > 0 (a close inside
    /// this thread's own transaction), which the gate's rules don't allow to sleep.
    fn wait_for_background_turns(&self, deadline: Instant) {
        if self.upkeep.turns_in_flight.in_use() == 0 || GATE.own_depth() > 0 {
            return;
        }
        let deadline = deadline.max(lockwait::deadline_after(Instant::now(), TURN_DRAIN_FLOOR));
        gate::run_blocking(|| {
            while self.upkeep.turns_in_flight.in_use() != 0 && self.is_retired() && Instant::now() < deadline {
                std::thread::sleep(TURN_DRAIN_POLL);
            }
        });
    }

    #[must_use]
    pub fn directory(&self) -> &Path {
        &self.directory
    }

    /// The persisted limits as last seen by this process (for attribute getters).
    #[must_use]
    pub fn cached_limits(&self) -> Limits {
        self.limits.load()
    }

    pub(crate) fn cache_limits(&self, limits: Limits) {
        self.limits.store(limits);
    }

    /// Runs a read. `read` may run several times (each attempt starts from scratch), so it must
    /// have no side effects outside the database.
    #[inline]
    pub fn read<T>(&self, timeout: Duration, read: impl FnMut(&Connection) -> Result<T>) -> Result<T> {
        self.read_with_deadline(timeout, read).map(|(value, _)| value)
    }

    /// [`Store::read`], also returning the deadline its slow path took, or `None` if it took no
    /// deadline, so a caller with more reads to do can charge them to the same budget. No clock read
    /// on the fast path.
    #[inline]
    pub(crate) fn read_with_deadline<T>(
        &self,
        timeout: Duration,
        mut read: impl FnMut(&Connection) -> Result<T>,
    ) -> Result<(T, Option<Instant>)> {
        if let Some(result) = self.on_pinned(|pinned| read(pinned.conn.conn())) {
            return result.map(|value| (value, None));
        }
        if let Some(done) = self.read_now(timeout, &mut read) {
            return done.map(|value| (value, None));
        }
        let mut taken = None;
        let value = lockwait::retry(timeout, |deadline| {
            taken = Some(deadline);
            let _permit = self.reserve_slot(deadline)?;
            let gate = enter_until(deadline)?;
            let lease = self.lease(&gate, timeout)?;
            read(lease.conn())
        })?;
        Ok((value, taken))
    }

    /// A read that waits for nothing: on this thread's held transaction if it has one, else one
    /// attempt on [`Store::read`]'s fast path. `None` when that can't answer at once (a pending fork,
    /// a full pool, a lock, or a level this thread already holds), with no timeout counted anywhere:
    /// for a caller that only wants to know whether it can skip work (plan 37, decision 4).
    /// `timeout` is only for opening a new connection, as on the fast path.
    pub(crate) fn try_read<T>(
        &self,
        timeout: Duration,
        mut read: impl FnMut(&Connection) -> Result<T>,
    ) -> Option<Result<T>> {
        self.on_pinned(|pinned| read(pinned.conn.conn())).or_else(|| self.read_now(timeout, &mut read))
    }

    /// The fast path: one attempt with no busy wait, no deadline and no clock read. WAL readers
    /// almost never meet a lock; if this one does (or the pool is full, or a fork is pending), `None`,
    /// and [`Store::read`] goes on to its full loop. That includes the lease: a new connection reads
    /// the schema when its settings are applied.
    #[inline]
    fn read_now<T>(&self, timeout: Duration, read: &mut impl FnMut(&Connection) -> Result<T>) -> Option<Result<T>> {
        if GATE.own_depth() != 0 {
            return None;
        }
        let _permit = self.slots.try_acquire(self.max_connections.load(Ordering::Acquire))?;
        let gate = GATE.try_enter_shared()?;
        match self.lease(&gate, timeout).and_then(|lease| read(lease.conn())) {
            Err(Error::Timeout { .. }) => None,
            done => Some(done),
        }
    }

    /// Runs `write` inside one `BEGIN IMMEDIATE` transaction and commits it. Like [`Store::read`],
    /// `write` may run several times and must have no side effects outside the transaction; work
    /// such as writing a value file happens before calling this. A write that replaces, deletes or
    /// creates value files goes through `Store::write_files` instead.
    pub fn write<T>(
        &self,
        timeout: Duration,
        mut write: impl FnMut(&RowWriter<'_>, &Connection) -> Result<T>,
    ) -> Result<T> {
        self.write_files(timeout, LockPriority::Normal, |writer, conn| write(writer, conn).map(Changed::unchanged))
    }

    /// [`Store::write`] for a write that replaces, deletes or creates value files: `write`
    /// returns them in a [`Changed`]. Committed on its own, the replaced files are handed to
    /// [`Store::unlink`] at once (the deleter thread's queue on a Python thread, `crate::deleter`).
    /// Inside a held transaction, nothing is final until it ends: they are recorded on it, while
    /// the operation still has its connection, and settled when it commits or rolls back.
    pub(crate) fn write_files<T>(
        &self,
        timeout: Duration,
        priority: LockPriority,
        mut write: impl FnMut(&RowWriter<'_>, &Connection) -> Result<Changed<T>>,
    ) -> Result<T> {
        // 0. In a child that inherited a connection to this file, nothing on it can succeed (D-020):
        // fail before waiting on anything.
        crate::poison::check_usable(self.file_id)?;
        // A thread holding a write transaction writes inside it, on its pinned connection, in a
        // savepoint: an operation that fails partway (a cull error after the row was stored) must
        // leave nothing behind in a transaction that may still commit.
        if let Some(result) = self.on_pinned(|pinned| {
            let conn = pinned.conn.conn();
            // No transaction left (SQLite rolled it back after an error): a SAVEPOINT here would
            // start one of its own and this write would commit by itself.
            if pinned.doomed.get() || conn.is_autocommit() {
                pinned.doomed.set(true);
                return Err(Error::TransactionAborted);
            }
            let mark = pinned.files.borrow().mark();
            let savepoint = OpSavepoint::begin(conn, timeout, &pinned.doomed)?;
            let written =
                write(&RowWriter::new(conn, timeout), conn).and_then(|changed| savepoint.release().map(|()| changed));
            match written {
                Ok(changed) => {
                    let mut files = pinned.files.borrow_mut();
                    files.removed.extend(changed.removed);
                    files.created.extend(changed.created);
                    Ok(changed.value)
                }
                Err(error) => {
                    // The savepoint was undone (or the transaction doomed) when it dropped. Undone,
                    // the files of operations nested in this one are rewound with their rows; doomed,
                    // the end rolls everything back and settles every file the transaction created.
                    if !pinned.doomed.get() {
                        let orphans = pinned.files.borrow_mut().rewind(mark);
                        self.unlink(orphans);
                    }
                    Err(error)
                }
            }
        }) {
            return result;
        }
        let changed = self.write_unpinned(timeout, priority, write)?;
        self.unlink(changed.removed);
        Ok(changed.value)
    }

    /// Unlinks value files, by their path relative to the cache directory. One already gone is fine.
    /// Under Python, a caller's thread only queues them for the deleter ([`crate::deleter`]) and
    /// returns: an unlink can stall in the kernel for seconds on a busy volume, so it must run with
    /// the interpreter released, and winning the interpreter back after even a fast one cost a GIL
    /// build 27 ms behind 4 spinning threads (plan 37). The maintenance thread, and the core's own
    /// tests, unlink inline. [`Store::wait_for_deletes`] waits for them.
    /// A name that isn't one `spill` writes (a damaged row) unlinks nothing ([`spill::value_path`]).
    ///
    /// Windows: another program holding a file for a moment (antivirus, the indexer, a backup) makes
    /// its unlink a sharing violation. Those are tried again, together, within about 50 ms for the
    /// whole call (R-M7). A file still left, there or for any other reason, is counted
    /// ([`Store::left_files`]).
    pub(crate) fn unlink(&self, files: impl IntoIterator<Item = String>) {
        let paths: Vec<PathBuf> =
            files.into_iter().filter_map(|relative| spill::value_path(&self.directory, &relative)).collect();
        if paths.is_empty() {
            return;
        }
        crate::deleter::unlink(paths, &self.deletes);
    }

    /// This store's unlinks (plan 37): the deleter's tickets and the files left.
    pub(crate) fn deletes(&self) -> &crate::deleter::Deletes {
        &self.deletes
    }

    /// Waits until the files this store's earlier calls unlinked are gone (or tried), up to
    /// `deadline`, with the interpreter released. Must be called holding no gate level. Returns
    /// whether they all were. On a thread with nothing queued for this store it returns at once.
    pub fn wait_for_deletes(&self, deadline: Instant) -> bool {
        self.deletes.settled() || crate::deleter::wait(&self.deletes, deadline)
    }

    /// [`Store::wait_for_deletes`] for a call that waits only when it can: never under a gate level
    /// (a held transaction's included, whose deletes go at its commit anyway), where a pending fork
    /// would wait on this wait and the stopped deleter on the fork.
    pub(crate) fn settle_deletes(&self, deadline: Instant) {
        if GATE.own_depth() == 0 {
            let _ = self.wait_for_deletes(deadline);
        }
    }

    /// How many value files this store's unlinks couldn't remove: on Windows, another program still
    /// holding one after about 50 ms of retries (plan 25, R-M7), or any other failed unlink. Each is
    /// left with no row until `check(fix=True)`.
    #[must_use]
    pub fn left_files(&self) -> u64 {
        self.deletes.left()
    }

    /// The write path outside a held transaction, after step 0 of `Store::write_files`.
    fn write_unpinned<T>(
        &self,
        timeout: Duration,
        priority: LockPriority,
        mut write: impl FnMut(&RowWriter<'_>, &Connection) -> Result<T>,
    ) -> Result<T> {
        let start = Instant::now();
        let deadline = lockwait::deadline_after(start, timeout);
        // 1. The write lock, before the gate. At depth > 0 never wait for it (see the module docs).
        let top_level = GATE.own_depth() == 0;
        let token = if top_level {
            let token = if priority == LockPriority::AfterYield {
                self.write_lock.lock_until_with_priority(deadline)
            } else {
                self.write_lock.lock_until(deadline)
            };
            Some(token.ok_or(Error::Timeout { seconds: timeout.as_secs_f64() })?)
        } else {
            self.write_lock.try_lock_nested()
        };
        // 2-3. Slot, gate and connection per attempt; SQLite's lock is then only contended by
        // other processes (and by a nested operation that couldn't take the write lock).
        let result = lockwait::retry(deadline.saturating_duration_since(Instant::now()), |attempt_deadline| {
            let _permit = self.reserve_slot(attempt_deadline)?;
            let gate = enter_until(attempt_deadline)?;
            let lease = self.lease(&gate, timeout)?;
            let tx = WriteTx::begin(lease.conn(), timeout)?;
            let value = write(&RowWriter::new(lease.conn(), timeout), lease.conn())?;
            tx.commit()?;
            Ok(value)
        })
        .map_err(|error| match error {
            Error::Timeout { .. } => Error::Timeout { seconds: timeout.as_secs_f64() },
            other => other,
        });
        // 4. After the retry loop (a checkpoint problem must never replay a committed write), still
        // holding the write lock so our own writers queue rather than meet SQLite's busy handler.
        // Never for a nested write (depth > 0): it may get a token from try_lock_nested, but an outer
        // snapshot on this thread would only make the checkpoint report busy.
        if result.is_ok() && top_level && self.auto_checkpoint.load(Ordering::Relaxed) {
            self.maybe_checkpoint(deadline);
        }
        drop(token);
        result
    }

    /// The WAL check after a committed write; see [`crate::wal`]. Never fails, waits for readers at
    /// most [`crate::wal::TRUNCATE_TRIES`] attached windows and no later than the write's `deadline`
    /// after the first, and only records what happened.
    fn maybe_checkpoint(&self, deadline: Instant) {
        use crate::wal::Decision;
        let limit = self.wal_size_limit.load(Ordering::Relaxed);
        let decision = self.wal.after_commit(limit, || self.wal_bytes());
        if decision == Decision::Checkpoint {
            let outcome = self.checkpoint_once(deadline);
            self.wal.record_outcome(&outcome);
        }
    }

    /// `VACUUM`, then a forced checkpoint, for `check(fix=True)`: rewrites the database without
    /// its free pages. Holds this process's write lock throughout, so its writers queue (within their
    /// timeouts) rather than meet SQLite's lock; other processes' writers wait on SQLite's. A long
    /// single step: a fork waits for it, it writes the whole database through the WAL, and SQLite
    /// builds a full temporary copy in `SQLITE_TMPDIR`, `TMPDIR` or `/tmp`. Never inside a held transaction.
    ///
    /// # Errors
    ///
    /// [`Error::NestedTransaction`] at gate depth > 0; a `Timeout` for the whole `timeout`; SQLite's
    /// errors (a full disk among them).
    pub(crate) fn vacuum(&self, timeout: Duration) -> Result<()> {
        if GATE.own_depth() > 0 {
            return Err(Error::NestedTransaction);
        }
        let deadline = lockwait::deadline_after(Instant::now(), timeout);
        let token = self.write_lock.lock_until(deadline).ok_or(Error::Timeout { seconds: timeout.as_secs_f64() })?;
        let result = lockwait::retry(deadline.saturating_duration_since(Instant::now()), |attempt_deadline| {
            let _permit = self.reserve_slot(attempt_deadline)?;
            let gate = enter_until(attempt_deadline)?;
            let lease = self.lease(&gate, timeout)?;
            lease.conn().execute_batch("VACUUM").map_err(|e| Error::from_sqlite(e, timeout))
        })
        .map_err(|error| match error {
            Error::Timeout { .. } => Error::Timeout { seconds: timeout.as_secs_f64() },
            other => other,
        });
        drop(token);
        result?;
        // What's left of the one budget, not a fresh `timeout`: `check(fix=True)` waited up to twice
        // its timeout otherwise. Past the deadline it still makes one round, as a checkpoint does.
        self.checkpoint_until(deadline).map(drop)
    }

    /// The `-wal` file's size in bytes (0 if it doesn't exist).
    pub(crate) fn wal_bytes(&self) -> u64 {
        crate::fsio::path_metadata(&self.wal_path).map_or(0, |m| m.len())
    }

    /// Checkpoints the WAL and truncates it to zero (D-024): retries busy rounds, waiting with the
    /// interpreter released, until one succeeds or `timeout` runs out. Returns `Ok(true)` if the WAL
    /// was reset, `Ok(false)` if readers or writers in other processes, or a pending fork, kept it
    /// busy the whole time,
    /// and a real error (a full disk, an I/O error) at once. `timeout` bounds the waiting, not a
    /// round already running: copying a large backlog and syncing it, in PASSIVE or in any TRUNCATE
    /// try, can take longer, and the first try always gets one fresh 2 ms window. For
    /// `Cache.checkpoint()`: an app calls it when a pause suits it (at shutdown, in a maintenance
    /// job, after a large `clear()`). Inside the calling thread's own held transaction, or a nested
    /// operation, it returns `Ok(false)` without trying (its own open transaction keeps the WAL busy).
    pub fn checkpoint(&self, timeout: Duration) -> Result<bool> {
        crate::poison::check_usable(self.file_id)?;
        let start = Instant::now();
        self.checkpoint_rounds(start, lockwait::deadline_after(start, timeout))
    }

    /// [`Store::checkpoint`], retrying busy rounds only until `deadline`, which the caller took for
    /// a whole call over every shard of a `FanoutCache`. Past it, it still makes one round, as a
    /// `checkpoint` whose timeout ran out does.
    pub fn checkpoint_until(&self, deadline: Instant) -> Result<bool> {
        crate::poison::check_usable(self.file_id)?;
        self.checkpoint_rounds(Instant::now(), deadline)
    }

    /// The rounds of [`Store::checkpoint`], from `start`, until one isn't busy or `deadline` passes.
    fn checkpoint_rounds(&self, start: Instant, deadline: Instant) -> Result<bool> {
        use crate::wal::Outcome;
        // Inside this thread's own held transaction (held levels count in own_depth) or a nested
        // operation, TRUNCATE can't succeed, and the PASSIVE copy could stall for seconds while
        // holding the gate: don't try. Another thread's held transaction is fine: the loop below
        // waits for it (detached) on the write lock.
        if GATE.own_depth() > 0 {
            return Ok(false);
        }
        let outcome = loop {
            // Holding the in-process write lock keeps this process's writers queued (detached)
            // instead of meeting SQLite's busy handler while the checkpoint resets the WAL.
            let token = self.write_lock.lock_until(deadline);
            let outcome = match token {
                Some(_) => self.checkpoint_once(deadline),
                // Writers queued behind a fork hold the lock: that's the fork, not WAL contention.
                None if GATE.stats().pending => Outcome::ForkPending,
                None => Outcome::Busy,
            };
            drop(token);
            let retry = matches!(outcome, Outcome::Busy | Outcome::NoSlot | Outcome::ForkPending);
            if !retry || Instant::now() >= deadline {
                break outcome;
            }
            lockwait::backoff(start.elapsed());
        };
        // One attempt in the counters, however many rounds it took.
        self.wal.record_outcome(&outcome);
        match outcome {
            Outcome::Done => Ok(true),
            Outcome::Busy | Outcome::NoSlot | Outcome::ForkPending => Ok(false),
            Outcome::Failed(error) => Err(error),
        }
    }

    /// For `Cache.close(checkpoint=True)`: if the WAL is past its trim size (`journal_size_limit`,
    /// half of `wal_size_limit`), checkpoints it, waiting at most `budget` for other processes (a
    /// round already copying can run past it). A small WAL, the usual case, costs one `stat`. Never
    /// fails: close must succeed whatever the WAL's state.
    ///
    /// Only for the process's last handle on this store: others leave it to the last one, so a
    /// handle closed while the cache is in use never holds up this process's writers. And not
    /// again for [`crate::wal::RETRY_AFTER_BUSY`] after an attempt that didn't succeed, so a pattern of
    /// `with Cache(...)` per request doesn't pay the budget on every exit while readers in other
    /// processes keep the WAL busy.
    pub fn checkpoint_on_close(&self, budget: Duration) {
        if self.checkpoint_due_on_close() {
            let _ = self.checkpoint(budget);
        }
    }

    /// Whether a fork left this database unusable in this process, for good (D-020).
    pub(crate) fn is_poisoned(&self) -> bool {
        crate::poison::check_usable(self.file_id).is_err()
    }

    /// What background maintenance keeps between turns.
    pub(crate) fn upkeep(&self) -> &crate::background::Upkeep {
        &self.upkeep
    }

    /// Background maintenance's checkpoint (plan 28, decision 10), on a turn. None if there's nothing
    /// to do or nothing it should try: the WAL is within its trim size, a recent attempt is backing
    /// off, the store has retired or is poisoned by a fork (D-020), or a request writer is waiting.
    ///
    /// Unlike [`Store::checkpoint_once`], the copy never runs under this process's write lock, which
    /// request writers must never queue behind. PASSIVE does the copying, with no write lock held: in
    /// WAL mode it blocks no writer. It copies only up to the oldest snapshot a reader in another
    /// process still uses, and often less (see [`crate::wal`]). Only when it has copied everything
    /// does one short TRUNCATE try follow, under the write lock if it's free and nobody waits for it,
    /// to reset the file; otherwise the copying is left to the next turn rather than done by a
    /// TRUNCATE holding the lock. A WAL fully copied restarts on the next write and is cut back to its
    /// trim size anyway, so the TRUNCATE is a bonus.
    ///
    /// PASSIVE holds a connection slot, and a shared gate level, for its whole copy (up to 1.4 s in
    /// the soak), so it never takes a store's last free slot: a store capped at one connection
    /// (`max_connections=1`, or a small `FanoutCache` shard) never checkpoints in the background, and
    /// a fork may wait for a copy in progress, as for any checkpoint. It records nothing in the WAL's
    /// counters and backoff, which describe the request path's checkpoints: a background attempt that
    /// doesn't succeed must not make the last `close()` skip its own, which waits for readers as this
    /// one doesn't. `maintenance_stats()` reports the background's work.
    pub(crate) fn background_checkpoint(&self, turn: &BackgroundTurn<'_>) -> Option<crate::wal::Outcome> {
        use crate::wal::Outcome;
        if self.is_retired() || self.wal.in_backoff() || crate::poison::check_usable(self.file_id).is_err() {
            return None;
        }
        let trim = crate::wal::journal_size_limit(self.wal_size_limit.load(Ordering::Relaxed));
        if self.wal_bytes() <= trim {
            return None;
        }
        let refused = || if GATE.stats().pending { Outcome::ForkPending } else { Outcome::Busy };
        let cap = self.max_connections.load(Ordering::Acquire);
        if cap < 2 || self.slots.in_use() + 1 >= cap {
            return Some(Outcome::NoSlot);
        }
        let passive = turn.read(|conn| {
            conn.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?, r.get::<_, i64>(2)?))
            })
            .map_err(|e| Error::from_sqlite(e, Duration::ZERO))
        });
        #[cfg(test)]
        let passive = match PASSIVE_ROW.with(Cell::take) {
            Some(row) => passive.map(|done| done.map(|_| row)),
            None => passive,
        };
        let outcome = match passive {
            None => refused(),
            Some(Err(error)) => Outcome::Failed(error),
            // Frames left that a reader's snapshot still pins, or another connection is
            // checkpointing: the copy waits for a later turn, never for a TRUNCATE under the lock.
            Some(Ok((busy, log, copied))) if !crate::wal::passive_copied_everything(busy, log, copied) => Outcome::Busy,
            Some(Ok(_)) if self.write_waiters() > 0 || self.is_retired() => return None,
            Some(Ok(_)) => match self.write_lock.try_lock() {
                None => Outcome::Busy,
                Some(_token) => {
                    let truncate = turn.read(|conn| {
                        // `open` caps the window at ATTACHED_WINDOW: enough for our readers, whose
                        // transactions take microseconds. Little is left to copy: only frames
                        // committed since PASSIVE read the WAL's header.
                        let _window = lockwait::AttachedWindow::open(Instant::now() + Duration::from_secs(1));
                        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get::<_, i64>(0))
                            .map_err(|e| Error::from_sqlite(e, Duration::ZERO))
                    });
                    match truncate {
                        Some(Ok(0)) => Outcome::Done,
                        Some(Ok(_)) => Outcome::Busy,
                        Some(Err(error)) => Outcome::Failed(error),
                        None => refused(),
                    }
                }
            },
        };
        Some(outcome)
    }

    /// Whether the request path's forced checkpoints are backing off (tests only).
    #[cfg(test)]
    pub(crate) fn wal_in_backoff_for_tests(&self) -> bool {
        self.wal.in_backoff()
    }

    /// Whether [`Store::checkpoint_on_close`] would checkpoint: one `stat` at most.
    fn checkpoint_due_on_close(&self) -> bool {
        !self.wal.in_backoff() && self.closing_on_a_large_wal()
    }

    /// Whether closing this handle (with or without [`Store::checkpoint_on_close`]) may have a WAL
    /// to copy: it's the last handle, and the WAL is over its trim size. Then the checkpoint, or
    /// SQLite's own one when [`Store::release_handle`] closes the last connection on the file in
    /// this process, can take a while. One `stat` at most. Lets a caller release the interpreter
    /// only when there's something to wait for.
    #[must_use]
    pub fn closing_on_a_large_wal(&self) -> bool {
        let trim = crate::wal::journal_size_limit(self.wal_size_limit.load(Ordering::Relaxed));
        self.handles.load(Ordering::Acquire) == 1 && self.wal_bytes() > trim
    }

    /// One round of a forced checkpoint: PASSIVE, then TRUNCATE, repeated while it reports busy, each
    /// try in a fresh 2 ms window ([`crate::wal::truncate_tries`]). Records how long it took; the
    /// caller records the outcome. The first window opens after PASSIVE, whatever the time: a window
    /// that PASSIVE's copy had already used up would let TRUNCATE lose to a reader microseconds into
    /// its transaction, after all the copying was done. Later windows end by `deadline`, but `deadline`
    /// bounds only the waiting: a try's copy and syncs can run past it, as [`Store::checkpoint`] says.
    /// Behind a pending fork it doesn't wait, and no later try starts once a fork is pending, because
    /// [`Store::maybe_checkpoint`] holds the write lock here. So a fork that arrives mid-round waits
    /// for the try under way, and one that arrives sooner for the rest of PASSIVE and the first try.
    fn checkpoint_once(&self, deadline: Instant) -> crate::wal::Outcome {
        use crate::wal::Outcome;
        let classify = |error: Error| match error {
            Error::Timeout { .. } => Outcome::Busy,
            other => Outcome::Failed(other),
        };
        let Some(_permit) = self.slots.try_acquire(self.max_connections.load(Ordering::Acquire)) else {
            return Outcome::NoSlot;
        };
        let Some(gate) = GATE.try_enter_shared() else {
            return Outcome::ForkPending;
        };
        let mut lease = match self.lease(&gate, Duration::ZERO) {
            Ok(lease) => lease,
            Err(error) => return classify(error),
        };
        // Two steps. PASSIVE first, with no busy window: it copies whatever frames it can into the
        // database without waiting for anyone. Then TRUNCATE: it waits for readers on older snapshots
        // (ours take microseconds), copies the rest, syncs and truncates the file. A single TRUNCATE
        // spent its whole window copying a large backlog and then reported busy before it could wait
        // for readers (seen on Linux with readers in other processes).
        //
        // PASSIVE can't be relied on to do that copy. It copies only up to the oldest snapshot a reader
        // still uses (SQLite's `mxSafeFrame`), and right after a commit, with readers in other processes,
        // that's often no further than the last checkpoint already copied (`nBackfill`): then it copies
        // nothing. Then the first TRUNCATE does the copy and spends its window on it, and one reader in
        // flight makes it report busy, so sustained writes beside readers in other processes failed
        // most forced checkpoints (plan 09, step 2b). Hence the repeat: SQLite keeps the copy a busy
        // try made, so a later try has little or nothing left to copy and its whole window goes to the
        // readers, and
        // SQLite has released every lock between tries. Busy comes back as a row (busy = 1), not an
        // error; a real error ends the round at once.
        //
        // All of it runs with the interpreter released (through the gate's blocker), although this thread
        // holds the gate: copying a large backlog under a loaded disk took up to 1.4 s in the soak
        // (what was seen, not a bound), and on a GIL build every other thread of the process would have
        // frozen with it. This is the same exception spill-file reads make: work with no waiting on
        // another lock or on the interpreter, so a pending fork waits for it and can't deadlock.
        // The blocker's closure must be `Sync` and a `Connection` isn't, so the closure borrows the
        // lease's connection through a mutex (`&mut PooledConn` is `Send`).
        let mut timings = None;
        {
            let cell = std::sync::Mutex::new((lease.pooled_mut(), &mut timings));
            gate::run_blocking(|| {
                let Ok(mut guard) = cell.lock() else { return };
                let (pooled, out) = &mut *guard;
                let conn = pooled.conn();
                let start = Instant::now();
                let _ = conn.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |r| r.get::<_, i64>(0));
                let passive = start.elapsed();
                let row = crate::wal::truncate_tries(
                    deadline,
                    || GATE.stats().pending,
                    |ends| {
                        // `open` caps the window at ATTACHED_WINDOW from now.
                        let _window = lockwait::AttachedWindow::open(ends);
                        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |r| r.get::<_, i64>(0))
                    },
                );
                **out = Some((row, passive, start.elapsed().saturating_sub(passive)));
            });
        }
        // The lease checks the connection back in on every path, panics included.
        drop(lease);
        // Defensive: unset only if the blocker returned without running the closure.
        let Some((row, passive, truncate)) = timings else {
            return Outcome::Failed(Error::Io {
                path: self.wal_path.clone(),
                source: std::io::Error::other("the blocker returned without running the checkpoint"),
            });
        };
        self.wal.record_pause(passive, truncate);
        match row {
            Ok(0) => Outcome::Done,
            // It may have stopped trying for the fork: that says nothing about the WAL, so no backoff.
            Ok(_) if GATE.stats().pending => Outcome::ForkPending,
            Ok(_) => Outcome::Busy,
            Err(error) => classify(Error::from_sqlite(error, Duration::ZERO)),
        }
    }

    /// What forced WAL checkpoints have done on this store (for tests and debugging).
    #[must_use]
    pub fn wal_stats(&self) -> crate::wal::WalStats {
        self.wal.stats()
    }

    /// This database's `stats()` counters in this process.
    #[must_use]
    pub fn stats(&self) -> &crate::stats::Stats {
        &self.stats
    }

    /// Fails with [`Error::Unusable`] in a process forked while a connection to this file was open
    /// (plan 32, D-020): for a write to fail at once rather than wait for a lock, and for a call
    /// that would otherwise answer without touching the database. Needs no gate level: in a child
    /// whose after-fork hook hasn't run yet (another library's hook got there first), it runs the
    /// child-side reset before answering.
    pub fn check_usable(&self) -> Result<()> {
        gate::catch_up_in_child();
        crate::poison::check_usable(self.file_id)
    }

    /// Tests only: makes this store's database unusable here, as in a child that inherited an open
    /// connection to it, until the guard is dropped.
    #[cfg(test)]
    pub(crate) fn unusable_for_test(&self) -> crate::poison::HoldGuard<'static> {
        crate::poison::unusable_for_test(self.file_id)
    }

    /// Runs `write` in a write transaction only if that needs no waiting at all: the write lock is
    /// free, no fork is pending, and SQLite's lock is free too (no busy wait). Returns `None` if it
    /// didn't run, or ran into a lock. For opportunistic cleanup that must never block a read (D-013).
    pub fn write_nowait<T>(&self, write: impl FnOnce(&RowWriter<'_>) -> Result<T>) -> Option<Result<T>> {
        if crate::poison::check_usable(self.file_id).is_err() || GATE.own_depth() > 0 {
            return None;
        }
        let _token = self.write_lock.try_lock()?;
        let _permit = self.slots.try_acquire(self.max_connections.load(Ordering::Acquire))?;
        let gate = GATE.try_enter_shared()?;
        let lease = self.lease(&gate, Duration::ZERO).ok()?;
        // No AttachedWindow is open, so the busy handler gives up at once.
        let tx = Transaction::new_unchecked(lease.conn(), TransactionBehavior::Immediate).ok()?;
        let result = write(&RowWriter::new(&tx, Duration::ZERO));
        match result {
            Ok(value) => Some(tx.commit().map(|()| value).map_err(|e| Error::from_sqlite(e, Duration::ZERO))),
            Err(Error::Timeout { .. }) => None,
            Err(error) => Some(Err(error)),
        }
    }

    /// Runs `f` on the calling thread's held transaction, if it has one on this store. A hold
    /// inherited across `fork()` is poisoned: it reports [`Error::ForkPoisoned`] and never runs `f`.
    ///
    /// The connection is lent to `f` (moved out of `pinned`), not used under the mutex: `f` may run
    /// Python (a pickle hook) that calls the cache again, and that nested operation must find the
    /// same connection rather than wait for a mutex its own thread holds.
    fn on_pinned<T>(&self, f: impl FnOnce(&Pinned) -> Result<T>) -> Option<Result<T>> {
        if !self.pinned_active.load(Ordering::Relaxed) {
            return None;
        }
        // Refused only behind a pending fork, and only to a thread with no level: an owner has a held
        // level, and a thread inside an operation has depth > 0. So it isn't pinned, and the caller's
        // normal path applies its deadline.
        let gate = GATE.try_enter_shared()?;
        // An inherited hold's file is unusable (plan 32): that error, not the transaction's own,
        // since it's what every other call on the file reports here.
        if let Err(error) = crate::poison::check_usable(self.file_id) {
            return Some(Err(error));
        }
        let key = self.key();
        if let Some(pinned) =
            LENT.with(|lent| lent.borrow().iter().rev().find(|(k, _)| *k == key).map(|(_, p)| Rc::clone(p)))
        {
            // Nested inside an operation already running on it.
            if pinned.generation != gate::generation() {
                return Some(Err(Error::ForkPoisoned));
            }
            return Some(f(&pinned));
        }
        let me = std::thread::current().id();
        let pinned = {
            let mut slot = self.pinned.lock().unwrap_or_else(PoisonError::into_inner);
            let PinnedSlot::Here(held) = &*slot else { return None };
            if held.owner != me {
                return None;
            }
            if held.generation != gate::generation() {
                return Some(Err(Error::ForkPoisoned));
            }
            let lent = PinnedSlot::Lent { owner: me, generation: held.generation, abandoned: None };
            let PinnedSlot::Here(held) = std::mem::replace(&mut *slot, lent) else { unreachable!() };
            held
        };
        let lend = Lend::new(self, &gate, pinned);
        let result = f(lend.pinned());
        drop(lend);
        drop(gate);
        Some(result)
    }

    /// This store's identity within the process, for [`LENT`].
    fn key(&self) -> usize {
        std::ptr::from_ref(self).addr()
    }

    /// False only if no store in this process has a held transaction, on any thread: one relaxed
    /// load, so a caller that must refuse calls made inside a transaction (a `FanoutCache` refusing
    /// other shards' keys) costs nothing on the common path. True means "check": then ask
    /// [`Store::held_by_this_thread`] of the stores that matter. Never false while the calling thread
    /// holds one (its own `begin_hold` set the count, in program order).
    #[inline]
    #[must_use]
    pub fn any_held_in_process() -> bool {
        HELD_STORES.load(Ordering::Relaxed) != 0
    }

    /// The process-wide count of stores with a held transaction, for a test that it returns to zero.
    #[doc(hidden)]
    #[must_use]
    pub fn held_stores_in_process() -> usize {
        HELD_STORES.load(Ordering::Relaxed)
    }

    /// Sets `pinned_active`, keeping [`HELD_STORES`] in step. Called with the slot mutex held.
    ///
    /// A transaction set active in an earlier generation was inherited across `fork()`: the child's
    /// count was reset to zero without it ([`reset_held_in_child`]), so clearing it changes nothing.
    fn set_pinned_active(&self, active: bool) {
        let current = gate::generation();
        if self.pinned_active.swap(active, Ordering::Release) == active {
            return;
        }
        if active {
            self.pinned_generation.store(current, Ordering::Relaxed);
            HELD_STORES.fetch_add(1, Ordering::Relaxed);
        } else if self.pinned_generation.load(Ordering::Relaxed) == current {
            HELD_STORES.fetch_sub(1, Ordering::Relaxed);
        }
    }

    /// Whether the calling thread holds a write transaction on this store that this process can use,
    /// inside one of its operations or between them. A transaction inherited across `fork()` doesn't
    /// count. For a failure's path, not a call's: it takes the slot's mutex.
    #[cold]
    #[must_use]
    pub fn held_by_this_thread(&self) -> bool {
        if !self.pinned_active.load(Ordering::Relaxed) {
            return false;
        }
        // Refused only to a thread with no level, which proves it holds nothing: see `on_pinned`.
        // The one exception is a parked transaction's owner (its share given up) while a fork is
        // pending: it reads false, so a `FanoutCache` doesn't refuse its other shards then. That
        // transaction was already ended elsewhere and rolls back, and its owner's exit raises
        // `TransactionAborted`.
        let Some(gate) = GATE.try_enter_shared() else { return false };
        let held = self.pinned.lock().unwrap_or_else(PoisonError::into_inner).held_by(std::thread::current().id());
        drop(gate);
        held
    }

    /// Starts a write transaction that stays open across calls until [`HeldTransaction::finish`]
    /// (or drop, which rolls back). The calling thread's reads and writes on this store run inside
    /// it. It holds the write lock, a gate level and a pooled connection, and registers the file
    /// for D-020 poisoning: a child forked meanwhile can never use it.
    pub fn begin_hold(self: &Arc<Self>, timeout: Duration) -> Result<HeldTransaction> {
        crate::poison::check_usable(self.file_id)?;
        // Refused only to a thread with no level, which proves it isn't nested: see `on_pinned`.
        if let Some(gate) = GATE.try_enter_shared() {
            let pinned = self.pinned.lock().unwrap_or_else(PoisonError::into_inner);
            if pinned.held_by(std::thread::current().id()) {
                return Err(Error::NestedTransaction);
            }
            drop(pinned);
            drop(gate);
        }
        let deadline = lockwait::deadline_after(Instant::now(), timeout);
        // At gate depth > 0 (a hold started from inside another operation, or while holding a
        // transaction on another cache) never wait for the write lock: rule 1 of the module docs.
        // Take it if it's free, or fail at once with an error that says why.
        let token = if GATE.own_depth() == 0 {
            self.write_lock.lock_until(deadline).ok_or(Error::Timeout { seconds: timeout.as_secs_f64() })?
        } else {
            self.write_lock.try_lock_nested().ok_or(Error::WriteLockBusyInTransaction)?
        };
        let (conn, hold, share) =
            lockwait::retry(deadline.saturating_duration_since(Instant::now()), |attempt_deadline| {
                let gate = enter_until(attempt_deadline)?;
                let lease = self.lease(&gate, timeout)?;
                lease.conn().execute_batch("BEGIN IMMEDIATE").map_err(|e| Error::from_sqlite(e, timeout))?;
                let conn = lease.into_inner();
                let hold = crate::poison::begin_hold(&gate, self.file_id);
                Ok((conn, hold, gate.into_held()))
            })
            .map_err(|error| match error {
                Error::Timeout { .. } => Error::Timeout { seconds: timeout.as_secs_f64() },
                other => other,
            })?;
        {
            // Never refused: this thread holds the level from `into_held`.
            let Some(gate) = GATE.try_enter_shared() else {
                unreachable!("a thread holding a share was refused the gate");
            };
            let mut pinned = self.pinned.lock().unwrap_or_else(PoisonError::into_inner);
            *pinned = PinnedSlot::Here(Pinned {
                owner: std::thread::current().id(),
                generation: gate::generation(),
                conn,
                files: RefCell::default(),
                doomed: Cell::new(false),
            });
            self.set_pinned_active(true);
            drop(pinned);
            drop(gate);
        }
        Ok(HeldTransaction {
            store: Arc::clone(self),
            write_word: Some(token.into_raw()),
            hold: Some(hold),
            share: Some(share),
            timeout,
        })
    }

    /// Threads waiting for the write lock. Maintenance yields between chunks while this is non-zero.
    #[must_use]
    pub fn write_waiters(&self) -> u64 {
        self.write_lock.waiters()
    }

    fn reserve_slot(&self, deadline: Instant) -> Result<Option<crate::genlock::SlotPermit<'_>>> {
        if GATE.own_depth() > 0 {
            return Ok(None);
        }
        let cap = self.max_connections.load(Ordering::Acquire);
        self.slots.acquire_until(cap, deadline).map(Some).ok_or(Error::Timeout { seconds: 0.0 })
    }

    fn lease<'s, 'g>(&'s self, gate: &'g SharedGuard<'g>, timeout: Duration) -> Result<Lease<'s, 'g>> {
        // The one place every read and write gets its connection, and under a level, so in a child
        // the after-fork scan has run: never a connection on a file this process inherited one to
        // (plan 32). The checks a write makes before it waits for a lock only fail sooner.
        crate::poison::check_usable(self.file_id)?;
        let mut pooled = self.pool.checkout(gate, || open::connect(&self.directory, timeout))?;
        // New connections, and older ones after a handle asked for more, get the store's settings.
        // All three are connection settings that write nothing (D-019). `format!` is safe here:
        // they're integers we computed, and PRAGMA values can't be bound as parameters.
        let applied = crate::pool::Applied {
            cache_pages: self.cache_pages.load(Ordering::Relaxed),
            wal_size_limit: self.wal_size_limit.load(Ordering::Relaxed),
        };
        if pooled.applied() != applied {
            let crate::pool::Applied { cache_pages: pages, wal_size_limit: wal_limit } = applied;
            let set = pooled.conn().execute_batch(&format!(
                "PRAGMA cache_size = {pages}; PRAGMA journal_size_limit = {}; PRAGMA wal_autocheckpoint = {};",
                crate::wal::journal_size_limit(wal_limit),
                crate::wal::autocheckpoint_pages(wal_limit),
            ));
            if let Err(error) = set {
                self.give_back(gate, pooled);
                return Err(Error::from_sqlite(error, timeout));
            }
            pooled.set_applied(applied);
        }
        Ok(Lease { store: self, gate, pooled: Some(pooled) })
    }
}

/// `BEGIN IMMEDIATE` … `COMMIT` with cached statements (rusqlite's `Transaction` re-parses both on
/// every write). Rolls back if dropped without committing.
struct WriteTx<'c> {
    conn: &'c Connection,
    timeout: Duration,
    open: bool,
}

impl<'c> WriteTx<'c> {
    fn begin(conn: &'c Connection, timeout: Duration) -> Result<Self> {
        run_cached(conn, "BEGIN IMMEDIATE", timeout)?;
        Ok(Self { conn, timeout, open: true })
    }

    fn commit(mut self) -> Result<()> {
        self.open = false;
        #[cfg(test)]
        let result = if FAIL_NEXT_COMMITS_BUSY.with(|left| left.replace(left.get().saturating_sub(1))) > 0 {
            // What a busy COMMIT leaves: nothing committed, and the transaction still open.
            Err(Error::Timeout { seconds: self.timeout.as_secs_f64() })
        } else {
            run_cached(self.conn, "COMMIT", self.timeout)
        };
        #[cfg(not(test))]
        let result = run_cached(self.conn, "COMMIT", self.timeout);
        if result.is_err() {
            // A failed COMMIT (e.g. busy) leaves the transaction open: end it before the retry.
            let _ = run_cached(self.conn, "ROLLBACK", self.timeout);
        }
        result
    }
}

impl Drop for WriteTx<'_> {
    fn drop(&mut self) {
        if self.open {
            let _ = run_cached(self.conn, "ROLLBACK", self.timeout);
        }
    }
}

/// One operation's savepoint inside a held transaction (`SAVEPOINT op`), so an operation that fails
/// partway, or panics, leaves nothing behind in a transaction that may still commit. Released on
/// success; otherwise undone on drop with `ROLLBACK TO` and `RELEASE`. If that fails, or SQLite
/// already rolled the whole transaction back (a full disk, an I/O error), the transaction is marked
/// doomed. Savepoints of nested operations share the name: SQLite matches the innermost one.
struct OpSavepoint<'c> {
    conn: &'c Connection,
    timeout: Duration,
    doomed: &'c Cell<bool>,
    open: bool,
}

impl<'c> OpSavepoint<'c> {
    fn begin(conn: &'c Connection, timeout: Duration, doomed: &'c Cell<bool>) -> Result<Self> {
        run_cached(conn, "SAVEPOINT op", timeout)?;
        Ok(Self { conn, timeout, doomed, open: true })
    }

    /// Keeps the operation's writes in the transaction. On an error the savepoint is still open,
    /// and dropping it undoes them.
    fn release(mut self) -> Result<()> {
        run_cached(self.conn, "RELEASE op", self.timeout)?;
        self.open = false;
        Ok(())
    }
}

impl Drop for OpSavepoint<'_> {
    fn drop(&mut self) {
        if self.open {
            let undone = !self.conn.is_autocommit()
                && run_cached(self.conn, "ROLLBACK TO op", self.timeout).is_ok()
                && run_cached(self.conn, "RELEASE op", self.timeout).is_ok();
            if !undone {
                self.doomed.set(true);
            }
        }
    }
}

fn run_cached(conn: &Connection, sql: &str, timeout: Duration) -> Result<()> {
    conn.prepare_cached(sql)
        .and_then(|mut stmt| stmt.execute([]))
        .map(|_| ())
        .map_err(|e| Error::from_sqlite(e, timeout))
}

/// A pooled connection that checks itself back in when dropped, under the gate level it was taken
/// with. With a connection cap, a missed check-in would lose capacity for good.
struct Lease<'s, 'g> {
    store: &'s Store,
    gate: &'g SharedGuard<'g>,
    pooled: Option<PooledConn>,
}

impl Lease<'_, '_> {
    /// Takes the connection out, so it outlives the lease (a held transaction keeps it).
    fn into_inner(mut self) -> PooledConn {
        self.pooled.take().unwrap_or_else(|| unreachable!("lease used after drop"))
    }

    fn pooled_mut(&mut self) -> &mut PooledConn {
        self.pooled.as_mut().unwrap_or_else(|| unreachable!("lease used after drop"))
    }

    fn conn(&self) -> &Connection {
        // Always Some until drop.
        self.pooled.as_ref().map_or_else(|| unreachable!("lease used after drop"), PooledConn::conn)
    }
}

impl Drop for Lease<'_, '_> {
    fn drop(&mut self) {
        if let Some(pooled) = self.pooled.take() {
            self.store.give_back(self.gate, pooled);
        }
    }
}

/// A write transaction held across calls. See [`Store::begin_hold`]. `Send`: it may be finished or
/// dropped on another thread (the GC may drop the Python object holding it anywhere).
///
/// Ending it is bounded. A commit waits up to the transaction's `timeout`; a rollback, or a drop,
/// tries once. An end that couldn't get in behind its owner's fork is *parked* (see
/// `HeldTransaction::park`) and rolled back by the drain at the end of that fork; until then the
/// transaction is still its owner's. A commit from another thread waiting for the owner's operation
/// gives up at its deadline and leaves the rollback to that operation.
#[derive(Debug)]
#[must_use = "dropping a held transaction rolls it back"]
pub struct HeldTransaction {
    store: Arc<Store>,
    write_word: Option<u64>,
    hold: Option<HoldGuard<'static>>,
    share: Option<HeldShare<'static>>,
    timeout: Duration,
}

/// What [`HeldTransaction::end`] did.
#[derive(Debug)]
enum EndOutcome {
    /// It ran, or was left to the owner's operation, or (`Err(EndInsideOperation)`) can't run here.
    Ended(Result<()>),
    /// It couldn't get in by its deadline behind a fork that doesn't wait for it: nothing was
    /// released, and `write_word` is still `Some`. Only this is ever parked: an
    /// `Ended(Err(Timeout))` may be a COMMIT that failed busy after everything was released.
    NotEnded,
}

impl HeldTransaction {
    /// Commits (`commit = true`) or rolls back, and releases everything. In a child forked while
    /// the transaction was held it does neither and reports [`Error::ForkPoisoned`]: the parent
    /// still owns the transaction, and the child forgets its copy of the connection.
    ///
    /// A commit waits up to the transaction's `timeout`, a rollback not at all. One that can't get
    /// in behind its owner's fork by then is parked, to roll back at the end of that fork: a commit
    /// then reports [`Error::Timeout`], a rollback `Ok`.
    pub fn finish(mut self, commit: bool) -> Result<()> {
        let start = Instant::now();
        // The owner thread never waits to get in (it holds the share's level), so only another
        // thread's rollback, which nobody waits on, tries once instead.
        let deadline = if commit { lockwait::deadline_after(start, self.timeout) } else { start };
        match self.end(commit, deadline) {
            EndOutcome::Ended(result) => result,
            EndOutcome::NotEnded => {
                Self::park(self.take_live());
                if commit { Err(Error::Timeout { seconds: self.timeout.as_secs_f64() }) } else { Ok(()) }
            }
        }
    }

    /// Ends the transaction, entering the gate until `deadline`. Inside one of its own operations
    /// (the connection is lent to this thread) it can't, and reports [`Error::EndInsideOperation`]
    /// with nothing released; behind a fork it couldn't get past by `deadline`, it reports
    /// [`EndOutcome::NotEnded`], with nothing released either.
    fn end(&mut self, commit: bool, deadline: Instant) -> EndOutcome {
        let Some(write_word) = self.write_word else { return EndOutcome::Ended(Ok(())) };
        let me = std::thread::current().id();
        // The levels this thread holds outside this transaction (it may be inside an operation of
        // its own when the GC finalizes the transaction here).
        let outer = GATE.own_depth();
        let mut inherited = false;
        let (gate, pinned) = loop {
            // On the transaction's own level: from another thread, a plain entry would wait for a
            // pending fork, which waits for this transaction. A parked transaction has given its
            // share up, and only the drain ends it, on a level of its own, so a plain entry there
            // is reentrant.
            let entered = match self.share.as_ref() {
                Some(share) => share.enter_until(deadline),
                None => GATE.try_enter_shared(),
            };
            let Some(gate) = entered else { return EndOutcome::NotEnded };
            let mut slot = self.store.pinned.lock().unwrap_or_else(PoisonError::into_inner);
            match &mut *slot {
                PinnedSlot::Lent { generation, .. } if *generation != gate::generation() => {
                    // Lent in the parent to an operation on a thread the child doesn't have: never
                    // handed back. Left as it is, like any connection inherited across fork.
                    inherited = true;
                    drop(slot);
                    break (gate, None);
                }
                PinnedSlot::Lent { owner, .. } if *owner == me => {
                    return EndOutcome::Ended(Err(Error::EndInsideOperation));
                }
                PinnedSlot::Lent { abandoned, .. } if !commit || outer > 0 || Instant::now() >= deadline => {
                    // The owner thread is inside an operation on it. A rollback needn't wait for
                    // that operation: it's left to it, as a drop inside it is. A commit from a thread
                    // holding levels of its own can't wait either: a fork from inside that operation
                    // would wait for those levels while this thread waits for the operation. Nor can
                    // one whose deadline has passed. Then it's rolled back the same way, and the
                    // commit reports why.
                    let timed_out = outer == 0 && Instant::now() >= deadline;
                    *abandoned = Some(Abandoned { write_word, hold: self.hold.take(), share: self.share.take() });
                    self.write_word = None;
                    drop(slot);
                    drop(gate);
                    return EndOutcome::Ended(match (commit, timed_out) {
                        (false, _) => Ok(()),
                        (true, true) => Err(Error::Timeout { seconds: self.timeout.as_secs_f64() }),
                        (true, false) => Err(Error::EndInsideOperation),
                    });
                }
                PinnedSlot::Lent { .. } => {
                    // A commit from a thread with no other levels: wait, until its deadline, for the
                    // operation to hand the connection back, with the interpreter released, since that
                    // operation may be running Python (a pickle hook) and need it. The operation is at
                    // gate depth > 0, where every gate wait is bounded, and a fork from it doesn't wait
                    // for this thread, which holds no level while it sleeps. A hook that depends on
                    // this thread never hands the connection back, so at the deadline it's abandoned
                    // (above), never parked: it waits on the operation, not a fork.
                    drop(slot);
                    drop(gate);
                    let left = deadline.saturating_duration_since(Instant::now());
                    gate::run_blocking(|| std::thread::sleep(LENT_POLL.min(left)));
                }
                _ => {
                    self.store.set_pinned_active(false);
                    let pinned = match std::mem::replace(&mut *slot, PinnedSlot::Empty) {
                        PinnedSlot::Here(p) => Some(p),
                        _ => None,
                    };
                    drop(slot);
                    break (gate, pinned);
                }
            }
        };
        self.write_word = None;
        let (result, garbage) = match pinned {
            Some(p) => close_pinned(&self.store, &gate, p, commit, self.timeout),
            None if inherited => (Err(Error::ForkPoisoned), Vec::new()),
            None => (Ok(()), Vec::new()),
        };
        drop(gate);
        // From here to `share.take()` nothing may detach from the interpreter (no `run_blocking`,
        // no Python call): on another thread than the owner's, a fork that landed in between would
        // leave the child a share nothing can drop. The gate makes such a share inert anyway
        // (plan 32, `Gate::reset_in_child`); keeping this stretch attached keeps it unreachable.
        self.store.write_lock.release_raw(write_word);
        self.hold.take();
        self.share.take();
        self.store.unlink(garbage);
        EndOutcome::Ended(result)
    }

    /// Rolls back without waiting, as a drop does, and returns the transaction if it couldn't end,
    /// for the caller to park. Inside one of its own operations it's abandoned to that operation.
    fn end_now(&mut self) -> Option<Self> {
        match self.end(false, Instant::now()) {
            EndOutcome::Ended(Err(Error::EndInsideOperation)) => {
                self.abandon();
                None
            }
            EndOutcome::Ended(_) => None,
            EndOutcome::NotEnded => Some(self.take_live()),
        }
    }

    /// Moves what this transaction still holds into a new one, leaving a husk whose drop does
    /// nothing (`write_word` is `None`).
    fn take_live(&mut self) -> Self {
        Self {
            store: Arc::clone(&self.store),
            write_word: self.write_word.take(),
            hold: self.hold.take(),
            share: self.share.take(),
            timeout: self.timeout,
        }
    }

    /// Leaves an end that couldn't get in behind a fork ([`EndOutcome::NotEnded`]) for the drain at
    /// the end of that fork, which rolls it back (see [`drain_deferred_releases`]). Recorded before
    /// it's flagged, then this thread tries the drain itself, in case that fork has just ended
    /// ([`Gate::defer`](crate::gate::Gate::defer)).
    ///
    /// The share's gate level goes first, so no fork ever waits for a parked end: kept, a fork
    /// claimed after the one it parked behind, by a thread that isn't the owner, would wait for that
    /// level, and only a drain at that fork's end could release it (model 19). The write lock and
    /// the D-020 hold stay, so other writers still wait, and a child forked before the drain is
    /// poisoned for this file. The slot is unchanged too: the owner's operations still run inside
    /// the transaction whenever it can enter the gate (it no longer holds a level of its own, so
    /// behind another thread's fork they wait like anyone's), and roll back with it.
    fn park(mut parked: Self) {
        // First, and before anything that detaches (the drain below does): see the note at the
        // tail of `end`.
        drop(parked.share.take());
        GATE.defer(|| DEFERRED_ENDS.push(parked), || gate::run_blocking(drain_deferred_releases));
    }

    /// Leaves the rollback to the operation the connection is lent to (see [`PinnedSlot::Lent`]),
    /// from inside that operation. Operations still running in it keep writing into a transaction
    /// that will roll back.
    fn abandon(&mut self) {
        let Some(write_word) = self.write_word.take() else { return };
        #[cfg(test)]
        ABANDONS.fetch_add(1, Ordering::SeqCst);
        // `HeldShare::enter` has no deadline, so it may only run where it can't wait: on the owner
        // thread inside its own operation, which holds a level, so the entry is reentrant.
        #[cfg(debug_assertions)]
        {
            let key = self.store.key();
            let lent_here = LENT.with(|lent| lent.borrow().iter().any(|(k, _)| *k == key));
            assert!(lent_here || GATE.guard_depth() > 0, "abandoned a held transaction outside an operation");
        }
        // A parked transaction has no share; it's only abandoned by the drain, on its own level.
        let gate = match self.share.as_ref() {
            Some(share) => share.enter(),
            None => GATE.try_enter_shared().unwrap_or_else(|| unreachable!("the drain was refused the gate")),
        };
        let mut slot = self.store.pinned.lock().unwrap_or_else(PoisonError::into_inner);
        if let PinnedSlot::Lent { abandoned, .. } = &mut *slot {
            *abandoned = Some(Abandoned { write_word, hold: self.hold.take(), share: self.share.take() });
            return;
        }
        // Only called inside one of its operations, so the slot is lent; never leak the lock if not.
        debug_assert!(false, "abandoned a held transaction that isn't lent");
        drop(slot);
        drop(gate);
        self.store.write_lock.release_raw(write_word);
        self.hold.take();
        self.share.take();
    }
}

impl Drop for HeldTransaction {
    fn drop(&mut self) {
        // A GC finalizer: nobody needs the outcome, so it tries once and parks rather than block.
        if let Some(parked) = self.end_now() {
            Self::park(parked);
        }
    }
}

/// Commits or rolls back a held transaction's connection and returns it to the pool, with the value
/// files that are now garbage, for the caller to unlink once it has released the write lock (a held
/// `clear()` can leave many; no row refers to them any more, and names are never reused). `end`
/// unlinks them with none of the transaction's own gate levels held (the caller may hold levels of
/// its own); an abandoned transaction's operation, with its level still held. The gate allows both
/// for unlinks. One inherited across `fork()` is forgotten instead, files and all: the parent still owns
/// that transaction.
fn close_pinned(
    store: &Store,
    gate: &SharedGuard<'_>,
    pinned: Pinned,
    commit: bool,
    timeout: Duration,
) -> (Result<()>, Vec<String>) {
    if pinned.generation != gate::generation() {
        pinned.conn.forget();
        return (Err(Error::ForkPoisoned), Vec::new());
    }
    let conn = pinned.conn.conn();
    // Doomed by a write, or ended by SQLite itself during a read (an I/O error, out of memory),
    // which no write saw.
    let outcome = if pinned.doomed.get() || conn.is_autocommit() {
        // Rolled back whatever was asked; a commit that can't happen is an error.
        if !conn.is_autocommit() {
            let _ = conn.execute_batch("ROLLBACK");
        }
        if commit { Err(Error::TransactionAborted) } else { Ok(()) }
    } else {
        let sql = if commit { "COMMIT" } else { "ROLLBACK" };
        let outcome = run_end(conn, sql, timeout);
        if outcome.is_err() && !conn.is_autocommit() {
            // Leave no half-open transaction on a pooled connection.
            let _ = conn.execute_batch("ROLLBACK");
        }
        outcome
    };
    let committed = commit && outcome.is_ok();
    store.give_back(gate, pinned.conn);
    // Only now is it final which version of each row stands. A failed COMMIT didn't commit (SQLite
    // reports an error only then), and the ROLLBACK above ended it.
    let files = pinned.files.into_inner();
    let garbage = if committed { files.removed } else { files.created };
    (outcome, garbage)
}

/// Runs a held transaction's `COMMIT` or `ROLLBACK`.
fn run_end(conn: &Connection, sql: &str, timeout: Duration) -> Result<()> {
    #[cfg(test)]
    if FAIL_NEXT_END_BUSY.with(|fail| fail.replace(false)) {
        // What a busy COMMIT leaves: nothing ended, and the transaction still open.
        return Err(Error::Timeout { seconds: timeout.as_secs_f64() });
    }
    conn.execute_batch(sql).map_err(|e| Error::from_sqlite(e, timeout))
}

#[cfg(test)]
thread_local! {
    /// Tests only: the next [`run_end`] on this thread fails busy without running, as a `COMMIT` does
    /// when SQLite reports `SQLITE_BUSY` (the only way to get one on demand).
    static FAIL_NEXT_END_BUSY: Cell<bool> = const { Cell::new(false) };

    /// Tests only: this many of the next [`WriteTx::commit`]s on this thread fail busy without running
    /// the `COMMIT`, so the transaction is really open and the `ROLLBACK` before the retry really runs.
    pub(crate) static FAIL_NEXT_COMMITS_BUSY: Cell<u32> = const { Cell::new(0) };
}

/// What `Store::open_store`'s open sequence ends with: a live store it joined, or what a new or
/// revived store needs. `Joined` carries no gate level, so the join runs without one.
#[expect(clippy::large_enum_variant, reason = "one short-lived value per slow-path open")]
enum Opening {
    Joined(Arc<Store>),
    Opened {
        gate: SharedGuard<'static>,
        conn: Connection,
        generation: u64,
        conn_file: Option<FileId>,
        limits: Limits,
        pin: FilePin,
        file_id: FileId,
    },
}

/// The identity of the file at `path`, the only place a [`FileId`] is made. Unix: `(st_dev,
/// st_ino)`. Windows: the volume serial number and the 64-bit file index from
/// `GetFileInformationByHandle` (std's accessors for them are unstable). On NTFS the index carries
/// a sequence number, so it's stronger than an inode; on `ReFS` it isn't promised unique, which is
/// why Windows also matches a store's directory (see [`directory_check`]).
fn file_id(path: &Path) -> std::io::Result<FileId> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let metadata = crate::fsio::path_metadata(path)?;
        Ok((metadata.dev(), metadata.ino()))
    }
    #[cfg(windows)]
    {
        // Opened as std's `metadata` opens it: no data access, so no sharing conflict with SQLite's
        // handles, and std shares delete, so this never blocks one.
        let file = crate::fsio::open_for_identity(path)?;
        let info = winapi_util::file::information(&file)?;
        Ok((info.volume_serial_number(), info.file_index()))
    }
}

/// The id of the file at `path` now, or None if there's none.
fn file_id_at(path: &Path) -> Option<FileId> {
    file_id(path).ok()
}

/// Fails with [`Error::Unusable`] if the file at `db_path` is one this process inherited an open
/// connection to across `fork()` (see [`crate::poison`]), or if every database in this process is
/// unusable (`all_unusable`). Call it under a gate level, before connecting outside a store. A path
/// with no file passes unless `all_unusable` is set.
pub(crate) fn check_usable_at(db_path: &Path) -> Result<()> {
    crate::poison::check_usable_opt(file_id_at(db_path))
}

/// The directories of the stores this process can't use after a fork, for the after-fork hook's log
/// line. Empty when it can't tell without waiting (the registry was inherited locked).
#[must_use]
pub fn unusable_directories() -> Vec<PathBuf> {
    let stores = match REGISTRY.try_lock() {
        Ok(stores) => stores,
        Err(std::sync::TryLockError::Poisoned(stores)) => stores.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => return Vec::new(),
    };
    let mut directories: Vec<PathBuf> = stores
        .iter()
        .filter_map(Weak::upgrade)
        .filter(|store| crate::poison::check_usable(store.file_id).is_err())
        .map(|store| store.directory.clone())
        .collect();
    drop(stores);
    directories.sort();
    directories.dedup();
    directories
}

/// The directory a live store must also match to serve a database whose file id matches: none on
/// Unix, where a live store pins its inode so the number can't be reused; `canonical` on Windows,
/// since `ReFS` (Dev Drive) doesn't promise the 64-bit file index is unique (R-M6, plan 25). The
/// cost on Windows: a database hard-linked into two directories gets a store per directory, which
/// SQLite's file locks still serialize.
fn directory_check(canonical: &Path) -> Option<&Path> {
    cfg!(windows).then_some(canonical)
}

/// The directory's canonical path, as a store records it and a Windows lookup matches it, or the
/// path as given if it can't be canonicalized (it may not exist yet). Windows falls back to the
/// absolute path first: some filesystems there can't canonicalize at all (some RAM disks, VM shared
/// folders, network redirectors), and a store and its lookups must still agree on one spelling.
fn canonical_directory(directory: &Path) -> PathBuf {
    crate::fsio::canonicalize(directory)
        .or_else(|e| if cfg!(windows) { std::path::absolute(directory) } else { Err(e) })
        .unwrap_or_else(|_| directory.to_path_buf())
}

/// Opens a store's pin on its database file, and the file's id. On Unix the pin must be a SQLite
/// connection that never runs a statement, not a plain `File`: closing any descriptor on a file
/// drops every POSIX lock the process holds on it, SQLite's included. SQLite's own descriptors
/// share its per-file lock record, so it defers closing one while another connection holds a lock;
/// a `File` it doesn't know about would drop them. (Windows locks belong to a handle, so there it
/// just holds the file.) The id is read before and after the open, so it's the file the pin holds.
/// Opened under the gate (`_gate` is the proof), like every connection; a read-only open that runs
/// no statement takes no lock and never waits.
fn open_pin(_gate: &SharedGuard<'_>, db_path: &Path) -> Result<(FilePin, FileId)> {
    let id = || file_id(db_path).map_err(|source| Error::Io { path: db_path.to_path_buf(), source });
    let before = id()?;
    let pin = sqlite::open_with_flags(db_path, OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX)
        .map_err(|e| Error::from_sqlite(e, Duration::ZERO))?;
    let after = id()?;
    if before != after {
        let replaced = std::io::Error::other("the database file was replaced while it was being opened");
        return Err(Error::Io { path: db_path.to_path_buf(), source: replaced });
    }
    Ok((FilePin { conn: Some(pin), generation: gate::generation() }, after))
}

/// A store's pin (see [`open_pin`]). Closed under the gate wherever it's dropped (a store dropped by
/// the GC without a close, a pin that turned out to be for another file), since closing a
/// connection takes SQLite's process-wide locks, which a child forked meanwhile could inherit held.
/// One inherited across `fork()` keeps pinning the file in the child but is forgotten, never
/// closed, like every inherited connection.
#[derive(Debug)]
struct FilePin {
    conn: Option<Connection>,
    generation: u64,
}

impl Drop for FilePin {
    fn drop(&mut self) {
        let Some(conn) = self.conn.take() else { return };
        if self.generation != gate::generation() {
            std::mem::forget(conn);
            return;
        }
        // A pin holds no lock and runs no statement, so never closing it is the safe direction. Only
        // a backstop: `release_under` takes the pin under a level, and a deferred release keeps the
        // store alive until its drain does.
        match GATE.try_enter_shared() {
            Some(gate) => {
                drop(conn);
                drop(gate);
            }
            None => std::mem::forget(conn),
        }
    }
}

/// Rolls back the held transactions parked behind a fork that has now ended, then releases the
/// handles deferred behind it, if the gate can be entered (see
/// [`Gate::drain_deferred`](crate::gate::Gate::drain_deferred)). Run from the after-fork hooks.
/// Closing a last connection can run SQLite's own checkpoint, so call it with the interpreter
/// released. In a child, the connections it inherited are forgotten rather than closed.
pub fn drain_deferred_releases() {
    GATE.drain_deferred(|gate| {
        // Parked ends first, each dropped under this level and outside the registry mutex (it may
        // drop a store's last `Arc`). Dropped, not finished: if the owner forked from inside an
        // operation, this is that thread, and the end is abandoned to the operation.
        for mut parked in DEFERRED_ENDS.take_all() {
            // Unreachable: this thread holds the gate, so the entry is reentrant. A release fallback only:
            // it goes back with a no-op try, never a drain inside a drain.
            if let Some(again) = parked.end_now() {
                debug_assert!(false, "a drained end was refused the gate");
                GATE.defer(|| DEFERRED_ENDS.push(again), || {});
            }
        }
        // Before the counts (see `Store::defer_release`), and kept past the releases. A last `Arc`
        // goes at the end of this closure, under the level and outside the registry mutex.
        let _owners = DEFERRED_OWNERS.take_all();
        // Collected first, so an `Arc` dropped here can never close a pin under the registry mutex.
        let mut deferred: Vec<Arc<Store>> = registry(gate).iter().filter_map(Weak::upgrade).collect();
        deferred.retain(|store| store.deferred_releases.load(Ordering::SeqCst) > 0);
        for store in &deferred {
            // No sweep here: the drain holds the gate. The next release that retires the store sweeps.
            // No wait for background turns either: the drain mustn't sleep under its level, and the
            // close it finishes has already returned. A turn's connection is discarded when it's
            // given back, since the store is retired (plan 28, decision 13).
            for _ in 0..store.deferred_releases.swap(0, Ordering::SeqCst) {
                let _ = store.release_under(gate).without_waiting();
            }
        }
    });
}

mod shards;
pub use shards::split_size_limit;

#[cfg(test)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types)]
mod fork_timeout;

#[cfg(test)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types)]
mod shard_identity;

#[cfg(test)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types)]
mod open_race;

#[cfg(test)]
#[allow(clippy::disallowed_methods, clippy::disallowed_types)]
mod tests {
    use super::*;
    use crate::rows::{NewRow, Stored};
    use crate::testutil::TempDir;

    const T: Duration = Duration::from_secs(5);

    fn options(dir: &Path) -> OpenOptions {
        OpenOptions {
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
        }
    }

    #[test]
    fn a_process_that_can_use_no_cache_creates_no_directory_for_a_new_one() {
        let tmp = TempDir::new("no-dir-when-unusable");
        let dir = tmp.path().join("missing").join("cache");
        crate::poison::PRETEND_NOTHING_IS_USABLE.set(true);
        let refused = Store::open(&options(&dir)).map(|_| ());
        let resolving = Store::open_resolving(&options(&dir)).map(|_| ());
        crate::poison::PRETEND_NOTHING_IS_USABLE.set(false);
        assert!(matches!(refused, Err(Error::Unusable)), "{refused:?}");
        assert!(matches!(resolving, Err(Error::Unusable)), "{resolving:?}");
        assert!(!tmp.path().join("missing").exists(), "the refused open created a directory");
        assert!(Store::open(&options(&dir)).is_ok());
    }

    fn put(store: &Store, key: &str, value: &[u8]) {
        store
            .write(T, |w, _| {
                w.upsert(&NewRow {
                    key: key.into(),
                    mode: 2,
                    value: Stored::Blob(value),
                    size: i64::try_from(value.len()).unwrap(),
                    store_time: 1.0,
                    expire_time: None,
                    tag: None,
                })
            })
            .unwrap();
    }

    // -- plan 28 step 2: the no-wait primitives and background turns -------------------------------

    /// Value files in `dir` named from `seed`, and rows `key0..` pointing at them, as spilled `set`s
    /// leave them.
    fn put_files(store: &Store, dir: &Path, seed: u8, count: usize) -> Vec<PathBuf> {
        (0..count)
            .map(|i| {
                let hex = format!("{seed:02x}{i:030x}");
                let name = format!("{}/{hex}.val", &hex[..2]);
                let path = spill::value_path(dir, &name).unwrap();
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                std::fs::write(&path, b"spilled").unwrap();
                store
                    .write(T, |w, _| {
                        w.upsert(&NewRow {
                            key: format!("key{i}").as_str().into(),
                            mode: 2,
                            value: Stored::File { name: &name, length: None },
                            size: 7,
                            store_time: 1.0,
                            expire_time: None,
                            tag: None,
                        })
                    })
                    .unwrap();
                path
            })
            .collect()
    }

    fn count_rows(conn: &Connection) -> Result<i64> {
        conn.query_row("SELECT COUNT(*) FROM cache", [], |r| r.get(0)).map_err(|e| Error::from_sqlite(e, T))
    }

    fn delete_all(w: &RowWriter<'_>, conn: &Connection) -> Result<Changed<usize>> {
        let keys: Vec<String> = conn
            .prepare("SELECT key FROM cache")
            .and_then(|mut stmt| stmt.query_map([], |r| r.get(0))?.collect())
            .map_err(|e| Error::from_sqlite(e, T))?;
        let mut removed = Vec::new();
        for key in &keys {
            removed.extend(w.delete_key(key.as_str())?);
        }
        Ok(Changed::removing(keys.len(), removed))
    }

    // These take the global fork lock: the fork tests in this binary claim a fork on the real gate,
    // and a background turn's calls rightly refuse while one is pending.

    #[test]
    fn a_background_write_unlinks_the_files_it_deletes_without_the_blocker() {
        let _forks = crate::testutil::one_global_fork_at_a_time();
        let tmp = TempDir::new("store-turn-files");
        let store = Store::open(&options(tmp.path())).unwrap();
        // Every unlink goes through `run_blocking` (plan 37): on the maintenance thread, marked
        // native, it must never reach the installed blocker (plan 28, decision 2).
        let paths = put_files(&store, tmp.path(), 0xab, 10);
        let _ = gate::set_blocker(|work| work());
        std::thread::scope(|s| {
            s.spawn(|| {
                gate::mark_native_thread();
                let turn = store.begin_background_turn().unwrap();
                assert_eq!(turn.write_files(delete_all).unwrap().unwrap(), paths.len());
                assert_eq!(turn.read(count_rows).unwrap().unwrap(), 0);
                assert_eq!(gate::blocker_calls(), 0, "the native thread went through the blocker");
            });
        });
        assert!(paths.iter().all(|p| !p.exists()), "every value file went with its row");
        store.release_handle();
    }

    #[test]
    fn a_background_write_that_fails_rolls_back_and_unlinks_nothing() {
        let _forks = crate::testutil::one_global_fork_at_a_time();
        let tmp = TempDir::new("store-turn-error");
        let store = Store::open(&options(tmp.path())).unwrap();
        let paths = put_files(&store, tmp.path(), 0xcd, 2);
        let turn = store.begin_background_turn().unwrap();
        let failed = turn.write_files(|w, conn| {
            delete_all(w, conn)?;
            Err::<Changed<()>, _>(Error::InvalidSetting("a failing chunk".into()))
        });
        assert!(matches!(failed, Some(Err(Error::InvalidSetting(_)))), "a real failure is reported: {failed:?}");
        assert_eq!(turn.read(count_rows).unwrap().unwrap(), 2, "rolled back");
        assert!(paths.iter().all(|p| p.exists()), "nothing unlinked");
        // A busy chunk is a skip, not a failure.
        assert!(turn.write_files(|_, _| Err::<Changed<()>, _>(Error::Timeout { seconds: 0.0 })).is_none());
        drop(turn);
        store.release_handle();
    }

    #[test]
    fn a_background_turn_refuses_rather_than_waits() {
        let _forks = crate::testutil::one_global_fork_at_a_time();
        let tmp = TempDir::new("store-turn-refuse");
        let store = Store::open(&options(tmp.path())).unwrap();
        put(&store, "k", b"v");
        let turn = store.begin_background_turn().unwrap();
        let noop = |_: &RowWriter<'_>, _: &Connection| Ok(Changed::unchanged(()));
        let started = Instant::now();
        // This process's write lock is taken: the write refuses at once.
        let token = store.write_lock.try_lock().unwrap();
        assert!(turn.write_files(noop).is_none());
        drop(token);
        // Another process holds SQLite's write lock: refused at once, no busy wait.
        let other = open::connect(tmp.path(), T).unwrap();
        other.execute_batch("BEGIN IMMEDIATE").unwrap();
        assert!(turn.write_files(noop).is_none());
        // Reads still go: WAL readers don't wait for a writer.
        assert_eq!(turn.read(count_rows).unwrap().unwrap(), 1);
        other.execute_batch("ROLLBACK").unwrap();
        assert!(started.elapsed() < Duration::from_secs(1), "nothing waited");
        // Every slot taken: the read refuses too.
        let permits: Vec<_> =
            (0..DEFAULT_MAX_CONNECTIONS).map(|_| store.slots.try_acquire(DEFAULT_MAX_CONNECTIONS).unwrap()).collect();
        assert!(turn.read(count_rows).is_none());
        drop(permits);
        drop((turn, other));
        store.release_handle();
    }

    #[test]
    fn a_background_turn_is_refused_on_a_retired_store() {
        let _forks = crate::testutil::one_global_fork_at_a_time();
        let tmp = TempDir::new("store-turn-retired");
        let store = Store::open(&options(tmp.path())).unwrap();
        assert!(store.begin_background_turn().is_some());
        store.release_handle();
        assert!(store.is_retired());
        assert!(store.begin_background_turn().is_none());
    }

    /// The central race (decision 13): a turn is running when the last handle closes. The close waits
    /// for the turn; the turn's calls refuse once the store has retired, so it opens nothing new; and
    /// when the close returns, nothing is open.
    #[test]
    fn the_last_close_waits_for_a_turn_and_leaves_nothing_open() {
        let _forks = crate::testutil::one_global_fork_at_a_time();
        let tmp = TempDir::new("store-turn-drain");
        let store = Store::open(&options(tmp.path())).unwrap();
        put(&store, "k", b"v");
        let turn = store.begin_background_turn().unwrap();
        assert_eq!(turn.read(count_rows).unwrap().unwrap(), 1);
        let ended = AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                while !store.is_retired() {
                    std::thread::sleep(Duration::from_millis(1));
                }
                // The store retired under the turn: its calls refuse now.
                assert!(turn.read(count_rows).is_none());
                assert!(turn.write_files(|_, _| Ok(Changed::unchanged(()))).is_none());
                std::thread::sleep(Duration::from_millis(30));
                ended.store(true, Ordering::SeqCst);
                drop(turn);
            });
            store.release_handle();
            assert!(ended.load(Ordering::SeqCst), "the close returned before the turn ended");
        });
        let gate = GATE.try_enter_shared().unwrap();
        assert_eq!((store.pool.idle(&gate), store.pool.checked_out(&gate)), (0, 0), "a connection outlived the close");
    }

    #[test]
    fn a_close_never_waits_past_its_budget_for_a_turn() {
        let _forks = crate::testutil::one_global_fork_at_a_time();
        let tmp = TempDir::new("store-turn-budget");
        let store = Store::open(&options(tmp.path())).unwrap();
        let turn = store.begin_background_turn().unwrap();
        let started = Instant::now();
        store.release_handle_within(Duration::from_millis(100));
        let took = started.elapsed();
        assert!(took >= Duration::from_millis(90) && took < Duration::from_millis(600), "{took:?}");
        drop(turn);
    }

    /// R-L10: a directory whose `-wal` path passes Windows's 260-character `MAX_PATH`.    /// R-L10: a directory whose `-wal` path passes Windows's 260-character `MAX_PATH`. A test binary
    /// has no long-path-aware manifest, so this is the default Windows machine's case
    /// (`LongPathsEnabled` off), where only a `\\?\` path reaches past it. 2,000 is past the default
    /// `win32` VFS's own 1,040-byte limit, which `win32-longpath` lifts.
    #[test]
    fn a_store_whose_wal_path_passes_max_path_opens_and_writes() {
        // 2,000 is Windows only: SQLite's unix VFS caps a database path at 512 bytes (its
        // `MAX_PATHNAME`, not configurable), and macOS caps a whole path at 1,024 anyway.
        let lengths: &[usize] = if cfg!(windows) { &[300, 2_000] } else { &[300] };
        for &length in lengths {
            let tmp = TempDir::new("store-long-path");
            let mut dir = tmp.path().to_path_buf();
            while dir.join(crate::schema::DB_FILENAME).as_os_str().len() < length {
                dir.push("a-directory-name-of-forty-characters-xx");
            }
            std::fs::create_dir_all(&dir).unwrap();
            let store = Store::open(&options(&dir)).unwrap();
            put(&store, "k", &[7; 100]);
            assert_eq!(count(&store), 1, "{length}");
            assert!(dir.join(format!("{}-wal", crate::schema::DB_FILENAME)).exists(), "{length}");
            store.release_handle();
        }
    }

    fn add_handle(store: &Store) {
        store.add_handle_until(Instant::now() + T, crate::background::Maintenance::OFF, || true).unwrap();
    }

    fn count(store: &Store) -> i64 {
        store
            .read(T, |c| c.query_row("SELECT count FROM state", [], |r| r.get(0)).map_err(|e| Error::from_sqlite(e, T)))
            .unwrap()
    }

    /// Runs `write` while a helper thread holds the store's write lock for 90% of `timeout` and a
    /// connection of its own holds SQLite's lock throughout, and returns its result and how long it
    /// took. A write that restarted its budget after the write lock would take about 1.9 timeouts.
    fn behind_both_locks<R>(timeout: Duration, write: impl FnOnce(&Arc<Store>) -> R) -> (R, Duration) {
        let tmp = TempDir::new("store-one-deadline");
        let store = Store::open(&options(tmp.path())).unwrap();
        let sqlite = crate::open::connect(tmp.path(), T).unwrap();
        sqlite.execute_batch("BEGIN IMMEDIATE").unwrap();
        let (locked, wait) = std::sync::mpsc::channel();
        let holder = {
            let store = Arc::clone(&store);
            std::thread::spawn(move || {
                // No gate level here: the timed write must be able to enter.
                let token = store.write_lock.lock_until(Instant::now() + T).unwrap();
                locked.send(()).unwrap();
                std::thread::sleep(timeout.mul_f64(0.9));
                drop(token);
            })
        };
        wait.recv().unwrap();
        // Timed from the call, so however late this thread wakes, a correct build reads about 1.0.
        let started = Instant::now();
        let result = write(&store);
        let elapsed = started.elapsed();
        holder.join().unwrap();
        sqlite.execute_batch("ROLLBACK").unwrap();
        (result, elapsed)
    }

    fn assert_one_budget(what: &str, result: Result<()>, elapsed: Duration, timeout: Duration) {
        match result {
            Err(Error::Timeout { seconds }) => {
                assert!((seconds - timeout.as_secs_f64()).abs() < 1e-9, "{what}: {seconds}");
            }
            other => panic!("{what}: expected a timeout, got {other:?}"),
        }
        assert!(elapsed >= timeout.mul_f64(0.95), "{what}: gave up after {elapsed:?}, before its budget");
        assert!(elapsed < timeout.mul_f64(1.45), "{what}: took {elapsed:?}, so the SQLite wait got a fresh budget");
    }

    #[test]
    fn a_write_has_one_deadline_across_the_write_lock_and_sqlites_lock() {
        let timeout = Duration::from_millis(400);
        let (result, elapsed) = behind_both_locks(timeout, |s| s.write(timeout, |_, _| Ok(())));
        assert_one_budget("write", result, elapsed, timeout);
    }

    #[test]
    fn begin_hold_has_one_deadline_across_the_write_lock_and_sqlites_lock() {
        let timeout = Duration::from_millis(400);
        let (result, elapsed) = behind_both_locks(timeout, |s| s.begin_hold(timeout).map(drop));
        assert_one_budget("begin_hold", result, elapsed, timeout);
    }

    #[test]
    fn a_checkpoint_that_cant_take_the_write_lock_in_time_reports_busy() {
        // Busy or ForkPending is decided by the global gate's `pending`: no other test's fork now.
        let _forks = crate::testutil::one_global_fork_at_a_time();
        let tmp = TempDir::new("store-checkpoint-locked");
        let store = Store::open(&options(tmp.path())).unwrap();
        put(&store, "k", b"v");
        let timeout = Duration::from_millis(150);
        let (locked, wait) = std::sync::mpsc::channel();
        let (release, wait_release) = std::sync::mpsc::channel::<()>();
        let writer = {
            let store = Arc::clone(&store);
            std::thread::spawn(move || {
                let token = store.write_lock.lock_until(Instant::now() + T).unwrap();
                locked.send(()).unwrap();
                wait_release.recv().unwrap();
                drop(token);
            })
        };
        wait.recv().unwrap();
        let started = Instant::now();
        let result = store.checkpoint(timeout);
        let elapsed = started.elapsed();
        release.send(()).unwrap();
        writer.join().unwrap();
        assert!(matches!(result, Ok(false)), "{result:?}");
        assert!(elapsed >= timeout.mul_f64(0.95), "gave up after {elapsed:?}");
        let stats = store.wal_stats();
        assert_eq!((stats.attempts, stats.busy, stats.fork_pending), (1, 1, 0), "{stats:?}");
        assert!(store.checkpoint(T).unwrap(), "and succeeds once the lock is free");
    }

    #[test]
    fn a_checkpoint_with_no_free_connection_slot_reports_it() {
        // Its reader holds a gate level for a while: keep other tests' forks from waiting on it.
        let _forks = crate::testutil::one_global_fork_at_a_time();
        let tmp = TempDir::new("store-checkpoint-no-slot");
        let store = Store::open(&OpenOptions { max_connections: 1, ..options(tmp.path()) }).unwrap();
        put(&store, "k", b"v");
        let (reading, wait) = std::sync::mpsc::channel();
        let (release, wait_release) = std::sync::mpsc::channel::<()>();
        let reader = {
            let store = Arc::clone(&store);
            std::thread::spawn(move || {
                // The cache's only connection slot, held for as long as the read runs.
                store
                    .read(T, |_| {
                        reading.send(()).unwrap();
                        wait_release.recv().unwrap();
                        Ok(())
                    })
                    .unwrap();
            })
        };
        wait.recv().unwrap();
        let result = store.checkpoint(Duration::from_millis(100));
        release.send(()).unwrap();
        reader.join().unwrap();
        assert!(matches!(result, Ok(false)), "{result:?}");
        let stats = store.wal_stats();
        assert_eq!((stats.attempts, stats.no_slot, stats.busy), (1, 1, 0), "{stats:?}");
        assert!(store.checkpoint(T).unwrap(), "and succeeds once the slot is free");
    }

    #[test]
    fn handles_on_one_directory_share_a_store() {
        let tmp = TempDir::new("store-share");
        let a = Store::open(&options(tmp.path())).unwrap();
        let b = Store::open(&options(tmp.path())).unwrap();
        assert!(Arc::ptr_eq(&a, &b));
        put(&a, "k", b"v");
        assert_eq!(count(&b), 1);
    }

    #[test]
    fn a_second_handle_applies_explicit_settings_only() {
        let tmp = TempDir::new("store-settings");
        let a = Store::open(&OpenOptions {
            requested: Requested {
                size_limit: Some(5 << 20),
                cull_limit: None,
                eviction_policy: None,
                ..Requested::default()
            },
            ..options(tmp.path())
        })
        .unwrap();
        assert_eq!(a.cached_limits().size_limit, 5 << 20);
        let _b = Store::open(&options(tmp.path())).unwrap();
        assert_eq!(a.cached_limits().size_limit, 5 << 20, "an unspecified setting keeps the stored value");
        let _c = Store::open(&OpenOptions {
            requested: Requested {
                size_limit: Some(7 << 20),
                cull_limit: None,
                eviction_policy: None,
                ..Requested::default()
            },
            ..options(tmp.path())
        })
        .unwrap();
        assert_eq!(a.cached_limits().size_limit, 7 << 20);
    }

    #[test]
    fn many_threads_writing_through_one_store_lose_nothing() {
        let tmp = TempDir::new("store-threads");
        let store = Store::open(&options(tmp.path())).unwrap();
        std::thread::scope(|s| {
            for t in 0..8 {
                let store = &store;
                s.spawn(move || {
                    for i in 0..100 {
                        put(store, &format!("t{t}-{i}"), b"x");
                    }
                });
            }
        });
        assert_eq!(count(&store), 800);
    }

    #[test]
    fn the_connection_cap_holds_under_load() {
        let tmp = TempDir::new("store-cap");
        let store = Store::open(&OpenOptions { max_connections: 2, ..options(tmp.path()) }).unwrap();
        let peak = std::sync::atomic::AtomicUsize::new(0);
        let live = std::sync::atomic::AtomicUsize::new(0);
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for _ in 0..50 {
                        store
                            .read(T, |c| {
                                let now = live.fetch_add(1, Ordering::AcqRel) + 1;
                                peak.fetch_max(now, Ordering::AcqRel);
                                let n: i64 = c
                                    .query_row("SELECT count FROM state", [], |r| r.get(0))
                                    .map_err(|e| Error::from_sqlite(e, T))?;
                                live.fetch_sub(1, Ordering::AcqRel);
                                Ok(n)
                            })
                            .unwrap();
                    }
                });
            }
        });
        assert!(peak.load(Ordering::Acquire) <= 2, "peak {} over the cap", peak.load(Ordering::Acquire));
    }

    /// An empty value directory last modified two minutes ago, past [`spill::SWEEP_MIN_AGE`].
    fn old_empty_dir(dir: &Path, name: &str) {
        let path = dir.join(name);
        std::fs::create_dir(&path).unwrap();
        crate::testutil::set_mtime(&path, std::time::SystemTime::now() - Duration::from_secs(120));
    }

    #[test]
    fn only_the_last_release_sweeps_and_it_leaves_young_directories() {
        let tmp = TempDir::new("store-sweep-last");
        let a = Store::open(&options(tmp.path())).unwrap();
        let b = Store::open(&options(tmp.path())).unwrap();
        old_empty_dir(tmp.path(), "aa");
        std::fs::create_dir(tmp.path().join("bb")).unwrap();
        a.release_handle();
        assert!(tmp.path().join("aa").is_dir(), "not the last handle");
        b.release_handle();
        assert!(!tmp.path().join("aa").exists(), "the last release sweeps");
        assert!(tmp.path().join("bb").is_dir(), "younger than SWEEP_MIN_AGE");
    }

    #[test]
    fn two_threads_closing_the_last_two_handles_sweep() {
        for round in 0..20 {
            let tmp = TempDir::new("store-sweep-race");
            let a = Store::open(&options(tmp.path())).unwrap();
            let b = Store::open(&options(tmp.path())).unwrap();
            old_empty_dir(tmp.path(), "aa");
            let barrier = std::sync::Barrier::new(2);
            std::thread::scope(|s| {
                for store in [&a, &b] {
                    let barrier = &barrier;
                    s.spawn(move || {
                        barrier.wait();
                        store.release_handle();
                    });
                }
            });
            assert!(!tmp.path().join("aa").exists(), "round {round}: one of the two releases retired the store");
        }
    }

    #[test]
    fn a_release_inside_a_held_transaction_doesnt_sweep() {
        let tmp = TempDir::new("store-sweep-held");
        let store = Store::open(&options(tmp.path())).unwrap();
        let other = Store::open(&options(&tmp.path().join("other"))).unwrap();
        old_empty_dir(tmp.path(), "aa");
        let held = other.begin_hold(T).unwrap();
        store.release_handle();
        assert!(tmp.path().join("aa").is_dir(), "a gate level is held: no walk that would hold up a fork");
        held.finish(true).unwrap();
        add_handle(&store);
        store.release_handle();
        assert!(!tmp.path().join("aa").exists());
        other.release_handle();
    }

    #[test]
    fn clear_sweeps_with_no_age_limit_and_not_inside_a_held_transaction() {
        let tmp = TempDir::new("store-sweep-clear");
        let store = Store::open(&options(tmp.path())).unwrap();
        std::fs::create_dir(tmp.path().join("aa")).unwrap();
        let held = store.begin_hold(T).unwrap();
        store.clear(T).unwrap(); // Joins this thread's held transaction.
        assert!(tmp.path().join("aa").is_dir(), "inside a held transaction: its files go at commit");
        held.finish(true).unwrap();
        store.clear(T).unwrap();
        assert!(!tmp.path().join("aa").exists(), "a fresh directory goes too: clear just emptied it");
        store.release_handle();
    }

    #[test]
    fn an_interrupted_clear_doesnt_sweep() {
        let tmp = TempDir::new("store-sweep-interrupted");
        let store = Store::open(&options(tmp.path())).unwrap();
        put(&store, "k", b"v");
        std::fs::create_dir(tmp.path().join("aa")).unwrap();
        let (held_tx, held_rx) = std::sync::mpsc::channel();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        std::thread::scope(|s| {
            let store = &store;
            s.spawn(move || {
                let held = store.begin_hold(T).unwrap();
                held_tx.send(()).unwrap();
                done_rx.recv().unwrap();
                held.finish(false).unwrap();
            });
            held_rx.recv().unwrap();
            let error = store.clear(Duration::from_millis(5)).unwrap_err();
            assert!(matches!(error, Error::Timeout { .. }), "{error:?}");
            assert!(tmp.path().join("aa").is_dir(), "a clear that stopped early doesn't sweep");
            done_tx.send(()).unwrap();
        });
        store.release_handle();
    }

    #[test]
    fn unlink_refuses_names_spill_never_writes() {
        let tmp = TempDir::new("store-unlink-names");
        let cache = tmp.path().join("cache");
        let store = Store::open(&options(&cache)).unwrap();
        let outside = tmp.path().join("outside.val");
        std::fs::write(&outside, b"keep me").unwrap();
        store.unlink([outside.to_str().unwrap().to_string(), "../outside.val".to_string()]);
        assert!(outside.exists(), "a damaged row's name must never reach outside the cache");
        store.release_handle();
    }

    #[test]
    fn a_shard_doesnt_sweep_yet() {
        let tmp = TempDir::new("store-sweep-shard");
        let shard = tmp.path().join("000");
        std::fs::create_dir(&shard).unwrap();
        let store =
            Store::open(&OpenOptions { role: crate::open::Role::Shard { index: 0, count: 1 }, ..options(&shard) })
                .unwrap();
        old_empty_dir(&shard, "aa");
        store.release_handle();
        assert!(shard.join("aa").is_dir(), "plan 17 part 2 sweeps shards together");
    }

    #[test]
    fn closing_the_last_handle_drains_the_pool() {
        // Another test's fork would close the idle connection this looks for.
        let _forks = crate::testutil::one_global_fork_at_a_time();
        let tmp = TempDir::new("store-close");
        let a = Store::open(&options(tmp.path())).unwrap();
        let b = Store::open(&options(tmp.path())).unwrap();
        put(&a, "k", b"v");
        a.release_handle();
        let gate = GATE.enter_shared_blocking();
        assert!(b.pool.idle(&gate) > 0, "one handle is still open");
        drop(gate);
        b.release_handle();
        let gate = GATE.enter_shared_blocking();
        assert_eq!(b.pool.idle(&gate), 0);
        drop(gate);
        // Still usable afterwards: a later operation reopens a connection.
        assert_eq!(count(&b), 1);
    }

    #[test]
    fn a_closed_store_still_held_is_revived_instead_of_duplicated() {
        // A closed Python handle keeps its Arc<Store>. An open of the same directory after the last
        // close must revive that store, not create a second one with its own write lock.
        let tmp = TempDir::new("store-revive");
        let first = Store::open(&options(tmp.path())).unwrap();
        put(&first, "k", b"v");
        first.release_handle();
        assert!(first.is_retired());
        let second = Store::open(&options(tmp.path())).unwrap();
        assert!(Arc::ptr_eq(&first, &second), "a second store for the same file");
        assert!(!first.is_retired());
        // And the closed handle rejoining finds the same store too, and keeps it live.
        second.release_handle();
        add_handle(&first);
        assert!(!first.is_retired(), "a rejoining handle revives its store");
        let third = Store::open(&options(tmp.path())).unwrap();
        assert!(Arc::ptr_eq(&first, &third));
        assert_eq!(first.handles.load(Ordering::Acquire), 2);
        third.release_handle();
        first.release_handle();
    }

    #[test]
    fn a_pin_claim_doesnt_keep_is_handed_back_to_close_outside_the_registry() {
        let tmp = TempDir::new("store-pin-back");
        let store = Store::open(&options(tmp.path())).unwrap();
        let db_path = open::db_path(tmp.path());
        let gate = GATE.enter_shared_blocking();
        // Live: the store keeps its own pin and hands the new one back.
        let (pin, _) = open_pin(&gate, &db_path).unwrap();
        let stores = registry(&gate);
        let (revived, unused) = store.claim(&stores, Some(pin), crate::background::Maintenance::OFF);
        drop(stores);
        assert!(!revived && unused.is_some());
        // A release that lands first (the count dips to 0) retires the store and hands back its pin.
        let stores = registry(&gate);
        let (_, own) = store.count_handle(&stores, -2, None, None);
        drop(stores);
        assert!(store.is_retired() && own.is_some());
        // Retired, a claim with a pin keeps it: nothing comes back.
        let (pin, _) = open_pin(&gate, &db_path).unwrap();
        let stores = registry(&gate);
        let (revived, unused) = store.claim(&stores, Some(pin), crate::background::Maintenance::OFF);
        drop(stores);
        assert!(revived && unused.is_none());
        drop(gate);
        store.release_handle();
    }

    #[test]
    fn a_pin_for_a_file_another_live_store_serves_is_handed_back_too() {
        // The third case: retired, but another store (the same file through a hard link) is live,
        // so the claim can't revive it and must hand the fresh pin back rather than close it.
        let tmp = TempDir::new("store-pin-other-live");
        let (d1, d2) = (tmp.path().join("one"), tmp.path().join("two"));
        let first = Store::open(&options(&d1)).unwrap();
        first.release_handle();
        std::fs::create_dir(&d2).unwrap();
        std::fs::hard_link(open::db_path(&d1), open::db_path(&d2)).unwrap();
        let second = Store::open(&options(&d2)).unwrap();
        let gate = GATE.enter_shared_blocking();
        let (pin, _) = open_pin(&gate, &open::db_path(&d1)).unwrap();
        let stores = registry(&gate);
        let (revived, unused) = first.claim(&stores, Some(pin), crate::background::Maintenance::OFF);
        drop(stores);
        assert!(!revived && unused.is_some());
        assert!(first.is_retired());
        drop(unused);
        drop(gate);
        first.release_handle();
        second.release_handle();
    }

    #[test]
    fn racing_opens_and_closes_never_make_two_stores_for_one_file() {
        let tmp = TempDir::new("store-race");
        let keeper = Store::open(&options(tmp.path())).unwrap();
        keeper.release_handle(); // Retired, but held: every open below must get this store back.
        std::thread::scope(|s| {
            for _ in 0..8 {
                s.spawn(|| {
                    for _ in 0..200 {
                        let store = Store::open(&options(tmp.path())).unwrap();
                        assert!(Arc::ptr_eq(&store, &keeper), "an open got a second store for the file");
                        store.release_handle();
                    }
                });
            }
        });
        assert_eq!(keeper.handles.load(Ordering::Acquire), 0);
        assert!(keeper.is_retired());
        assert!(keeper.pin.lock().unwrap().is_none());
        let gate = GATE.enter_shared_blocking();
        assert_eq!(keeper.pool.idle(&gate), 0);
    }

    #[test]
    fn a_retired_store_is_only_found_for_its_own_directory() {
        let tmp = TempDir::new("store-retired-other");
        let first = Store::open(&options(tmp.path())).unwrap();
        first.release_handle();
        let stores = [Arc::downgrade(&first)];
        let elsewhere = tmp.path().join("elsewhere");
        assert!(Store::find(&stores, first.file_id, &elsewhere).is_none(), "an inode number reused elsewhere");
        assert!(Store::find(&stores, first.file_id, &first.canonical).is_some());
    }

    #[test]
    fn a_live_store_is_found_by_file_id_alone_only_on_unix() {
        // On Windows a 64-bit file index can repeat across directories on ReFS (R-M6, plan 25), so
        // a live store there must be in the same directory too.
        let tmp = TempDir::new("store-live-other");
        let first = Store::open(&options(tmp.path())).unwrap();
        let stores = [Arc::downgrade(&first)];
        let elsewhere = tmp.path().join("elsewhere");
        assert_eq!(Store::find(&stores, first.file_id, &elsewhere).is_some(), cfg!(unix));
        assert!(Store::find(&stores, first.file_id, &first.canonical).is_some());
        first.release_handle();
    }

    #[test]
    fn the_same_directory_by_another_path_revives_the_same_store() {
        let tmp = TempDir::new("store-alias");
        let first = Store::open(&options(tmp.path())).unwrap();
        first.release_handle();
        let alias = tmp.path().join("sub").join("..");
        std::fs::create_dir(tmp.path().join("sub")).unwrap();
        let second = Store::open(&options(&alias)).unwrap();
        assert!(Arc::ptr_eq(&first, &second), "a second store for the same directory under another path");
        second.release_handle();
    }

    #[test]
    fn a_reused_handle_never_revives_its_store_beside_another_live_one() {
        // A hard link gives the same file two directories, so `canonical` can't fold them together:
        // a closed handle on the first must not come back live next to the second's store.
        let tmp = TempDir::new("store-hardlink");
        let (d1, d2) = (tmp.path().join("one"), tmp.path().join("two"));
        let first = Store::open(&options(&d1)).unwrap();
        first.release_handle();
        std::fs::create_dir(&d2).unwrap();
        std::fs::hard_link(open::db_path(&d1), open::db_path(&d2)).unwrap();
        let second = Store::open(&options(&d2)).unwrap();
        assert!(!Arc::ptr_eq(&first, &second));
        add_handle(&first);
        assert!(first.is_retired(), "two live stores for one file");
        assert!(first.pin.lock().unwrap().is_none());
        assert!(!second.is_retired());
        first.release_handle();
        second.release_handle();
    }

    #[test]
    fn a_release_that_lands_before_its_add_still_leaves_the_store_retired() {
        // A Python handle reused on one thread while another closes it: the release can come first.
        let tmp = TempDir::new("store-order");
        let store = Store::open(&options(tmp.path())).unwrap();
        store.release_handle(); // Closed: retired, no handles.
        store.release_handle(); // The racing close's release lands first: -1.
        add_handle(&store); // Then the reuse's add: back to 0.
        assert_eq!(store.handles.load(Ordering::Acquire), 0);
        assert!(store.is_retired(), "revived with no handles");
        assert!(store.pin.lock().unwrap().is_none(), "the file stays pinned with no handles");
        add_handle(&store);
        assert!(!store.is_retired());
        store.release_handle();
    }

    #[test]
    fn a_lease_returned_after_the_last_close_is_closed_not_pooled() {
        let tmp = TempDir::new("store-late-lease");
        let store = Store::open(&options(tmp.path())).unwrap();
        let gate = GATE.enter_shared_blocking();
        let lease = store.lease(&gate, T).unwrap();
        store.release_handle();
        drop(lease);
        assert_eq!(store.pool.idle(&gate), 0, "a connection pooled on a store with no handles (D-018)");
        assert_eq!(store.pool.checked_out(&gate), 0, "the closed connection is still counted as out");
    }

    #[test]
    fn a_recreated_directory_gets_a_new_store() {
        let tmp = TempDir::new("store-recreate");
        let dir = tmp.path().join("cache");
        let first = Store::open(&options(&dir)).unwrap();
        put(&first, "k", b"v");
        drop(first);
        std::fs::remove_dir_all(&dir).unwrap();
        let second = Store::open(&options(&dir)).unwrap();
        // No assertion on `file_id`: ext4 hands the freed inode straight to the new database file,
        // so `(st_dev, st_ino)` can match (seen on talk-python-htz, 2026-11-06). That's safe, since
        // a matching store is only reused for the same directory and reconnects by path (see the
        // `pin` field). What matters is that the recreated directory is an empty, working cache.
        assert_eq!(count(&second), 0);
        put(&second, "k2", b"v2");
        assert_eq!(count(&second), 1);
    }

    #[test]
    fn a_held_transaction_runs_the_holders_ops_and_blocks_other_writers_until_commit() {
        let tmp = TempDir::new("store-hold");
        let store = Store::open(&options(tmp.path())).unwrap();
        let held = store.begin_hold(T).unwrap();
        put(&store, "inside", b"1"); // The holder's own write runs inside the transaction.
        assert_eq!(count(&store), 1, "the holder sees its own uncommitted write");
        let other_done = std::sync::atomic::AtomicBool::new(false);
        std::thread::scope(|s| {
            s.spawn(|| {
                put(&store, "outside", b"2");
                other_done.store(true, Ordering::Release);
            });
            std::thread::sleep(Duration::from_millis(100));
            assert!(!other_done.load(Ordering::Acquire), "another thread's write must wait for the hold");
            held.finish(true).unwrap();
        });
        assert!(other_done.load(Ordering::Acquire));
        assert_eq!(count(&store), 2);
    }

    #[test]
    fn dropping_a_held_transaction_rolls_back() {
        let tmp = TempDir::new("store-hold-drop");
        let store = Store::open(&options(tmp.path())).unwrap();
        let held = store.begin_hold(T).unwrap();
        put(&store, "gone", b"1");
        drop(held);
        assert_eq!(count(&store), 0);
        put(&store, "after", b"1"); // The write lock and connection were released.
        assert_eq!(count(&store), 1);
    }

    #[test]
    fn a_held_transaction_finishes_on_another_thread_while_a_fork_waits_for_it() {
        let _forks = crate::testutil::one_global_fork_at_a_time();
        // The fork waits for the transaction's level; the thread ending it must not wait for the
        // fork. It enters on the transaction's own level instead (review 07, architect).
        let tmp = TempDir::new("store-hold-fork-finish");
        let store = Store::open(&options(tmp.path())).unwrap();
        let held = store.begin_hold(T).unwrap();
        put(&store, "k", b"v");
        let forked = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let fork_thread = {
            let forked = Arc::clone(&forked);
            std::thread::spawn(move || {
                gate::begin_fork(); // Waits until the transaction ends.
                forked.store(true, Ordering::Release);
                gate::end_fork_parent();
            })
        };
        std::thread::sleep(Duration::from_millis(100)); // The fork is now pending.
        assert!(!forked.load(Ordering::Acquire), "the fork must wait for the held transaction");
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || done.send(held.finish(true)).unwrap());
        // On failure the threads stay stuck with the gate claimed, and later tests hang behind it.
        let result =
            finished.recv_timeout(Duration::from_secs(5)).expect("finish waited for the fork that waits for it");
        result.unwrap();
        fork_thread.join().unwrap();
        assert!(forked.load(Ordering::Acquire));
        assert_eq!(count(&store), 1, "committed");
    }

    #[test]
    fn a_read_that_waits_for_nothing_answers_or_steps_aside_uncounted() {
        let _forks = crate::testutil::one_global_fork_at_a_time();
        let tmp = TempDir::new("store-try-read");
        let store = Arc::new(Store::open(&options(tmp.path())).unwrap());
        put(&store, "live", b"v");
        assert_eq!(store.contains_now(T, "live", 0.0), Some(true));
        assert_eq!(store.contains_now(T, "missing", 0.0), Some(false));
        // Behind another thread's held transaction it reads the committed rows; on its own, it sees
        // the transaction's uncommitted writes.
        let held = store.begin_hold(T).unwrap();
        assert!(store.delete(T, "live", 0.0).unwrap());
        assert_eq!(store.contains_now(T, "live", 0.0), Some(false), "its own uncommitted delete");
        let other = Arc::clone(&store);
        let seen = std::thread::spawn(move || other.contains_now(T, "live", 0.0)).join().unwrap();
        assert_eq!(seen, Some(true), "another thread reads the committed row");
        held.finish(false).unwrap();
        // Behind a pending fork: `None` at once, and no fork timeout counted.
        let before = GATE.stats().fork_timeouts;
        gate::begin_fork();
        let other = Arc::clone(&store);
        let (seen, took) = std::thread::spawn(move || {
            let start = Instant::now();
            (other.contains_now(T, "live", 0.0), start.elapsed())
        })
        .join()
        .unwrap();
        gate::end_fork_parent();
        assert_eq!(seen, None);
        if !cfg!(miri) {
            assert!(took < Duration::from_millis(500), "waited {took:?} behind the fork");
        }
        assert_eq!(GATE.stats().fork_timeouts, before, "a read that asked to wait for nothing counted a timeout");
        assert_eq!(store.contains_now(T, "live", 0.0), Some(true));
    }

    #[test]
    fn a_held_transaction_finished_elsewhere_waits_out_its_owners_fork() {
        let _forks = crate::testutil::one_global_fork_at_a_time();
        // That fork counts the transaction's level as the owner's own, so it doesn't wait for it,
        // and the finish must not run its COMMIT while the fork is exclusive.
        let tmp = TempDir::new("store-hold-owner-forks");
        let store = Store::open(&options(tmp.path())).unwrap();
        let held = store.begin_hold(T).unwrap();
        put(&store, "k", b"v");
        gate::begin_fork(); // Returns at once: the only level is this thread's own.
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || done.send(held.finish(true)).unwrap());
        assert!(
            finished.recv_timeout(Duration::from_millis(200)).is_err(),
            "the finish ran while its owner's fork was exclusive"
        );
        gate::end_fork_parent();
        finished.recv_timeout(Duration::from_secs(5)).expect("the finish never ran after the fork").unwrap();
        assert_eq!(count(&store), 1);
    }

    /// Ends `held` on another thread while its owner (this thread) is inside an operation on it,
    /// and returns how long ending took and what it returned. `level`: the ender holds a gate level
    /// of its own (it's inside an operation when the GC finalizes the transaction).
    fn end_mid_operation(
        store: &Arc<Store>,
        held: HeldTransaction,
        commit: bool,
        level: bool,
    ) -> (Duration, Result<()>) {
        let (inside, go) = std::sync::mpsc::channel();
        let (done, ended) = std::sync::mpsc::channel();
        let end_thread = std::thread::spawn(move || {
            // Before the operation starts, and on the transaction's own level: tests run in one
            // process, and behind another test's pending fork a plain entry has no level to give.
            let _level = level.then(|| held.share.as_ref().unwrap().enter());
            go.recv().unwrap();
            let started = Instant::now();
            let result = held.finish(commit);
            done.send((started.elapsed(), result)).unwrap();
        });
        let outcome = store
            .read(T, |_| {
                inside.send(()).unwrap();
                // The ender must not wait for this operation: it reports while the operation runs.
                Ok(ended.recv_timeout(Duration::from_secs(5)).expect("ending waited for the operation"))
            })
            .unwrap();
        end_thread.join().unwrap();
        outcome
    }

    #[test]
    fn a_rollback_from_another_thread_mid_operation_is_left_to_the_operation() {
        let tmp = TempDir::new("store-hold-abandon-elsewhere");
        let store = Store::open(&options(tmp.path())).unwrap();
        let held = store.begin_hold(T).unwrap();
        put(&store, "k", b"v");
        let (took, result) = end_mid_operation(&store, held, false, false);
        result.unwrap();
        assert!(took < Duration::from_secs(1), "the rollback waited {took:?}");
        assert_eq!(count(&store), 0, "rolled back when the operation returned");
        put(&store, "after", b"v"); // The write lock was released.
        assert_eq!(count(&store), 1);
    }

    #[test]
    fn a_commit_from_another_thread_holding_a_level_mid_operation_is_refused() {
        // Waiting there could deadlock with a fork from inside the operation.
        let tmp = TempDir::new("store-hold-commit-elsewhere");
        let store = Store::open(&options(tmp.path())).unwrap();
        let held = store.begin_hold(T).unwrap();
        put(&store, "k", b"v");
        let (took, result) = end_mid_operation(&store, held, true, true);
        assert!(matches!(result, Err(Error::EndInsideOperation)), "{result:?}");
        assert!(took < Duration::from_secs(1), "the commit waited {took:?}");
        assert_eq!(count(&store), 0, "rolled back when the operation returned");
        put(&store, "after", b"v");
        assert_eq!(count(&store), 1);
    }

    #[test]
    fn a_commit_waiting_on_the_owners_operation_times_out_and_is_abandoned_not_parked() {
        // It waits on the owner's operation, not a fork, so at its deadline it's left to that
        // operation, which rolls it back, and reports the timeout.
        let tmp = TempDir::new("store-hold-commit-times-out");
        let store = Store::open(&options(tmp.path())).unwrap();
        let timeout = Duration::from_millis(200);
        // Begun with `T`, since other tests' forks can hold up a begin, then given the short one.
        let mut held = store.begin_hold(T).unwrap();
        held.timeout = timeout;
        put(&store, "k", b"v");
        let (took, result) = end_mid_operation(&store, held, true, false);
        assert!(matches!(result, Err(Error::Timeout { seconds }) if (seconds - 0.2).abs() < 1e-9), "{result:?}");
        assert!(took >= timeout, "gave up after {took:?}, before its deadline");
        assert!(took < timeout + Duration::from_secs(1), "the commit waited {took:?}");
        assert_eq!(Arc::strong_count(&store), 1, "the end was parked");
        assert_eq!(count(&store), 0, "rolled back when the operation returned");
        put(&store, "after", b"v"); // The write lock was released.
        assert_eq!(count(&store), 1);
    }

    #[test]
    fn a_commit_or_rollback_that_fails_busy_is_reported_not_parked() {
        // It ran, and released everything, before it failed: there's nothing to park, and parking
        // a rollback would report it as `Ok`.
        let tmp = TempDir::new("store-hold-end-busy");
        let store = Store::open(&options(tmp.path())).unwrap();
        for commit in [true, false] {
            let held = store.begin_hold(T).unwrap();
            put(&store, "k", b"v");
            FAIL_NEXT_END_BUSY.with(|fail| fail.set(true));
            let result = held.finish(commit);
            assert!(matches!(result, Err(Error::Timeout { .. })), "commit={commit}: {result:?}");
            assert!(store.write_lock.try_lock().is_some(), "commit={commit}: the write lock is still held");
            assert_eq!(GATE.own_depth(), 0, "commit={commit}: the gate level is still held");
            assert_eq!(Arc::strong_count(&store), 1, "commit={commit}: the end was parked");
            assert!(!store.held_by_this_thread(), "commit={commit}: still held");
            assert_eq!(count(&store), 0, "commit={commit}: a failed end committed");
        }
    }

    #[test]
    fn a_held_transaction_sqlite_ended_during_a_read_ends_cleanly() {
        // SQLite can end a transaction on its own during a read (an I/O error), which no write
        // marks as doomed. Ending it must still report that, not a raw "no transaction" error.
        let tmp = TempDir::new("store-hold-ended-in-read");
        let store = Store::open(&options(tmp.path())).unwrap();
        for commit in [false, true] {
            let held = store.begin_hold(T).unwrap();
            put(&store, "k", b"v");
            store.read(T, |conn| conn.execute_batch("ROLLBACK").map_err(|e| Error::from_sqlite(e, T))).unwrap();
            let result = held.finish(commit);
            if commit {
                assert!(matches!(result, Err(Error::TransactionAborted)), "{result:?}");
            } else {
                result.unwrap();
            }
            assert_eq!(count(&store), 0);
        }
    }

    #[test]
    fn holding_twice_on_one_thread_is_refused() {
        let tmp = TempDir::new("store-hold-nested");
        let store = Store::open(&options(tmp.path())).unwrap();
        let held = store.begin_hold(T).unwrap();
        assert!(matches!(store.begin_hold(T), Err(Error::NestedTransaction)));
        held.finish(true).unwrap();
    }

    #[test]
    fn a_held_transaction_can_finish_on_another_thread() {
        let tmp = TempDir::new("store-hold-send");
        let store = Store::open(&options(tmp.path())).unwrap();
        let held = store.begin_hold(T).unwrap();
        put(&store, "k", b"v");
        std::thread::scope(|s| {
            s.spawn(move || held.finish(true).unwrap());
        });
        put(&store, "k2", b"v"); // Not stuck behind a leaked write lock or gate level.
        assert_eq!(count(&store), 2);
    }

    /// Runs `body` on its own thread and fails the test if it hasn't finished within 5 s, so a
    /// deadlock fails instead of hanging the suite.
    fn within_5s(body: impl FnOnce() + Send + 'static) {
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            body();
            let _ = done.send(());
        });
        assert!(finished.recv_timeout(Duration::from_secs(5)).is_ok(), "deadlocked (or panicked)");
    }

    #[test]
    fn an_operation_nested_inside_a_held_transactions_own_operation_runs_inside_it() {
        // As a pickle hook that calls the cache does, from inside a get on the transaction's thread.
        within_5s(|| {
            let tmp = TempDir::new("store-hold-nested");
            let store = Store::open(&options(tmp.path())).unwrap();
            let held = store.begin_hold(T).unwrap();
            let seen = store
                .read(T, |_| {
                    put(&store, "k", b"v");
                    Ok(count(&store))
                })
                .unwrap();
            assert_eq!(seen, 1, "the nested write and read ran inside the transaction");
            held.finish(true).unwrap();
            assert_eq!(count(&store), 1);
        });
    }

    #[test]
    fn ending_a_held_transaction_inside_its_own_operation_rolls_it_back_after() {
        within_5s(|| {
            let tmp = TempDir::new("store-hold-end-inside");
            let store = Store::open(&options(tmp.path())).unwrap();
            put(&store, "before", b"v");
            let held = Mutex::new(Some(store.begin_hold(T).unwrap()));
            put(&store, "in-hold", b"v");
            let ended = store
                .read(T, |_| {
                    let held = held.lock().unwrap().take().expect("read runs once on the held connection");
                    Ok(held.finish(true))
                })
                .unwrap();
            assert!(matches!(ended, Err(Error::EndInsideOperation)));
            assert_eq!(GATE.own_depth(), 0, "the transaction's gate level was released");
            assert_eq!(count(&store), 1, "rolled back once the read returned");
            put(&store, "after", b"v"); // Not stuck behind a leaked write lock.
            store.begin_hold(T).unwrap().finish(true).unwrap();
            assert_eq!(count(&store), 2);
        });
    }

    #[test]
    fn a_hold_inside_the_gate_never_waits_for_the_write_lock() {
        let tmp = TempDir::new("store-hold-depth");
        let store = Store::open(&options(tmp.path())).unwrap();
        let token = store.write_lock.try_lock().unwrap(); // As if another thread were writing.
        let start = Instant::now();
        std::thread::scope(|s| {
            s.spawn(|| {
                let _gate = GATE.enter_shared_blocking(); // Depth > 0, as inside another operation.
                assert!(matches!(store.begin_hold(Duration::from_secs(5)), Err(Error::WriteLockBusyInTransaction)));
            });
        });
        assert!(start.elapsed() < Duration::from_secs(1), "begin_hold waited for the write lock at depth > 0");
        drop(token);
        let held = {
            let _gate = GATE.enter_shared_blocking();
            store.begin_hold(T).expect("a free write lock is taken at depth > 0")
        };
        held.finish(true).unwrap();
    }

    #[test]
    fn connections_get_the_largest_cache_size_any_handle_asked_for() {
        let tmp = TempDir::new("store-cache-size");
        let pages = |store: &Store| {
            store
                .read(T, |c| {
                    c.query_row("PRAGMA cache_size", [], |r| r.get::<_, i64>(0)).map_err(|e| Error::from_sqlite(e, T))
                })
                .unwrap()
        };
        let a = Store::open(&OpenOptions { cache_pages: 100, ..options(tmp.path()) }).unwrap();
        assert_eq!(pages(&a), 100, "the open sequence's own connection gets the size too");
        let _smaller = Store::open(&OpenOptions { cache_pages: 50, ..options(tmp.path()) }).unwrap();
        assert_eq!(pages(&a), 100, "a smaller request never shrinks the store's budget");
        let _larger = Store::open(&OpenOptions { cache_pages: 300, ..options(tmp.path()) }).unwrap();
        assert_eq!(pages(&a), 300, "an idle connection is brought up to a larger request");
        assert!(matches!(
            Store::open(&OpenOptions { cache_pages: 0, ..options(&tmp.path().join("zero")) }),
            Err(Error::InvalidSetting(_))
        ));
    }

    #[test]
    fn a_write_inside_the_gate_never_waits_for_the_write_lock() {
        let tmp = TempDir::new("store-depth");
        let store = Store::open(&options(tmp.path())).unwrap();
        let quick = Duration::from_millis(50);
        let write = |key: &str, timeout: Duration| {
            store.write(timeout, |writer, _| {
                writer.upsert(&NewRow {
                    key: key.into(),
                    mode: 2,
                    value: Stored::Blob(b"v"),
                    size: 1,
                    store_time: 1.0,
                    expire_time: None,
                    tag: None,
                })
            })
        };
        // Another holder of the in-process write lock (standing in for a thread that took it and is
        // about to enter the gate). At depth 0 a write queues behind it and times out.
        let token = store.write_lock.try_lock().unwrap();
        assert!(matches!(write("outside", quick), Err(Error::Timeout { .. })));
        // At depth > 0 (a nested operation) it must not wait for the lock: that holder may be
        // blocked entering the gate behind a pending fork that is waiting for this very level.
        let gate = GATE.enter_shared_blocking();
        let start = Instant::now();
        write("nested", T).unwrap();
        assert!(start.elapsed() < Duration::from_secs(1), "a nested write waited for the write lock");
        drop(gate);
        drop(token);
        assert_eq!(count(&store), 1);
    }

    #[test]
    fn a_write_inside_the_gate_never_waits_for_a_starving_writer() {
        // A starving waiter makes try_lock refuse even when the lock is free. A nested write must
        // still go through promptly, never wait: it takes the free lock anyway (try_lock_nested).
        let tmp = TempDir::new("store-depth-starving");
        let store = Store::open(&options(tmp.path())).unwrap();
        crate::genlock::tests_support::mark_starving(&store.write_lock);
        let gate = GATE.enter_shared_blocking();
        let start = Instant::now();
        put(&store, "nested", b"v");
        assert!(start.elapsed() < Duration::from_secs(1), "a nested write waited behind a starving writer");
        drop(gate);
        assert_eq!(count(&store), 1);
    }

    #[test]
    fn nested_and_nowait_writes_never_check_the_wal() {
        let tmp = TempDir::new("store-wal-nested");
        let store = Store::open(&OpenOptions {
            wal_size_limit: crate::wal::MIN_SIZE_LIMIT,
            auto_checkpoint: true,
            ..options(tmp.path())
        })
        .unwrap();
        let writes = crate::wal::CHECK_EVERY_COMMITS * 2;
        {
            let _gate = GATE.enter_shared_blocking(); // A nested write: depth > 0.
            for i in 0..writes {
                put(&store, &format!("n{i}"), b"v");
            }
        }
        for i in 0..writes {
            let row = NewRow {
                key: "nowait".into(),
                mode: 2,
                value: Stored::Blob(b"v"),
                size: 1,
                store_time: f64::from(u32::try_from(i).unwrap()),
                expire_time: None,
                tag: None,
            };
            // It skips while another test's fork is pending.
            let wrote = (0..5_000).any(|_| {
                let wrote = store.write_nowait(|w| w.upsert(&row)).is_some();
                if !wrote {
                    std::thread::sleep(Duration::from_millis(1));
                }
                wrote
            });
            assert!(wrote, "write_nowait kept skipping");
        }
        assert_eq!(store.wal_stats().checks, 0, "a nested or write_nowait write checked the WAL");
        put(&store, "top", b"v");
        assert_eq!(store.wal_stats().checks, 1, "a top-level write checks");
    }

    #[test]
    fn a_larger_wal_limit_from_a_second_handle_is_applied_to_pooled_connections() {
        let tmp = TempDir::new("store-wal-join");
        let pragmas = |store: &Store| {
            store
                .read(T, |c| {
                    let j: i64 = c
                        .query_row("PRAGMA journal_size_limit", [], |r| r.get(0))
                        .map_err(|e| Error::from_sqlite(e, T))?;
                    let a: i64 = c
                        .query_row("PRAGMA wal_autocheckpoint", [], |r| r.get(0))
                        .map_err(|e| Error::from_sqlite(e, T))?;
                    Ok((j, a))
                })
                .unwrap()
        };
        let small = crate::wal::MIN_SIZE_LIMIT;
        let a = Store::open(&OpenOptions { wal_size_limit: small, ..options(tmp.path()) }).unwrap();
        let expect = |limit: u64| {
            (
                i64::try_from(crate::wal::journal_size_limit(limit)).unwrap(),
                i64::try_from(crate::wal::autocheckpoint_pages(limit)).unwrap(),
            )
        };
        assert_eq!(pragmas(&a), expect(small));
        let large = 16 * small;
        let _b = Store::open(&OpenOptions { wal_size_limit: large, ..options(tmp.path()) }).unwrap();
        assert_eq!(pragmas(&a), expect(large), "an idle pooled connection is brought up to the larger limit");
        assert!(matches!(
            Store::open(&OpenOptions { wal_size_limit: small - 1, ..options(&tmp.path().join("small")) }),
            Err(Error::InvalidSetting(_))
        ));
    }

    #[test]
    fn by_default_writes_never_check_the_wal_and_checkpoint_resets_it() {
        let tmp = TempDir::new("store-wal-manual");
        let store =
            Store::open(&OpenOptions { wal_size_limit: crate::wal::MIN_SIZE_LIMIT, ..options(tmp.path()) }).unwrap();
        for i in 0..crate::wal::CHECK_EVERY_COMMITS * 2 {
            put(&store, &format!("k{i}"), &[7u8; 4096]);
        }
        assert_eq!(store.wal_stats().checks, 0, "manual mode: no WAL checks on the write path");
        assert!(store.wal_bytes() > 0);
        assert!(store.checkpoint(T).unwrap(), "an idle store checkpoints at once");
        assert_eq!(store.wal_bytes(), 0, "TRUNCATE leaves an empty WAL");
        assert_eq!(store.wal_stats().successes, 1);
    }

    #[test]
    fn a_busy_truncate_is_tried_again_in_fresh_windows_until_the_deadline_stops_it() {
        // Another test's fork would end the round early: the gate is process-wide.
        let _forks = crate::testutil::one_global_fork_at_a_time();
        // A peer's open snapshot outlasts every window, so each try waits out its whole window.
        let tmp = TempDir::new("store-wal-tries");
        let store = Store::open(&options(tmp.path())).unwrap();
        put(&store, "k0", b"v");
        let peer = crate::sqlite::open(&open::db_path(tmp.path())).unwrap();
        peer.execute_batch("BEGIN; SELECT count(*) FROM Cache;").unwrap();
        put(&store, "k1", b"v");

        let start = Instant::now();
        let outcome = store.checkpoint_once(start + T);
        let elapsed = start.elapsed();
        assert!(matches!(outcome, crate::wal::Outcome::Busy), "{outcome:?}");
        let all_windows = lockwait::ATTACHED_WINDOW * crate::wal::TRUNCATE_TRIES;
        assert!(elapsed >= all_windows, "{elapsed:?}: it should have waited out {all_windows:?}");

        // Past its deadline a round still gets its one window, and only that one. No upper bound on
        // the time here: a descheduled test would fail it. The count is in wal.rs's tests.
        let outcome = store.checkpoint_once(Instant::now());
        assert!(matches!(outcome, crate::wal::Outcome::Busy), "{outcome:?}");

        peer.execute_batch("ROLLBACK").unwrap();
        assert!(matches!(store.checkpoint_once(Instant::now() + T), crate::wal::Outcome::Done));
        assert_eq!(store.wal_bytes(), 0);
    }

    #[test]
    fn a_read_on_a_new_connection_waits_out_a_lock_instead_of_failing() {
        // A new connection reads the schema when the store applies its settings, so it can meet a
        // lock that an established connection would read past (here a peer in exclusive locking
        // mode; in practice another process's last-close checkpoint). The read must wait for it.
        let tmp = TempDir::new("store-fresh-read");
        let store = Store::open(&options(tmp.path())).unwrap();
        put(&store, "k", b"v");
        store.pool.clear(&GATE.enter_shared_blocking());
        let peer = crate::sqlite::open(&open::db_path(tmp.path())).unwrap();
        peer.execute_batch("PRAGMA locking_mode = EXCLUSIVE; SELECT count(*) FROM Cache;").unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            drop(peer);
        });
        let start = Instant::now();
        assert_eq!(count(&store), 1);
        assert!(start.elapsed() >= Duration::from_millis(150), "the peer held its lock for 200 ms");
        release.join().unwrap();
    }

    #[test]
    fn bad_settings_are_rejected_before_touching_disk() {
        let tmp = TempDir::new("store-bad");
        let dir = tmp.path().join("never");
        assert!(matches!(
            Store::open(&OpenOptions { max_connections: 0, ..options(&dir) }),
            Err(Error::InvalidSetting(_))
        ));
        assert!(!dir.exists());
    }
}
