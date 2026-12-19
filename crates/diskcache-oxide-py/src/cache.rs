//! `diskcache_oxide.Cache`: the frozen pyclass over a shared core `Store` (04-design.md section 2).
//!
//! The class is the public object itself, with no Python wrapper frame (Spike 2). Every operation:
//! validates and encodes its arguments, reads the clock once (`clock=` or the native clock), and
//! only then calls into the store, which takes the write lock, gate and connection. Decoding a
//! small value happens while the connection is held, straight from SQLite's row buffer, and runs
//! no user code.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError, TryLockError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use std::cell::Cell;
use std::collections::{HashSet, VecDeque};

use diskcache_oxide_core::key::{Key, OwnedKey};
use diskcache_oxide_core::layout::{self, Redirect};
use diskcache_oxide_core::maintenance::{Cursor, Interrupted, Order, Snapshot};
use diskcache_oxide_core::open::{Requested, Role};
use diskcache_oxide_core::ops::{Decode, Hit, Number, Pop, Value, Version, VersionDelete};
use diskcache_oxide_core::queue::{QueueRange, Side};
use diskcache_oxide_core::rows::Tag;
use diskcache_oxide_core::schema::{DEFAULT_SIZE_LIMIT, EvictionPolicy, FORMAT_VERSION, MODE_BYTES, unpacked};
use diskcache_oxide_core::store::{
    DEFAULT_CACHE_PAGES, DEFAULT_MAX_CONNECTIONS, DEFAULT_WAL_SIZE_LIMIT, HeldTransaction, OpenOptions, Store,
};
use diskcache_oxide_core::{Error, ValueRef, compress, gate, lockwait, spill};
use pyo3::PyTraverseError;
use pyo3::exceptions::{
    PyException, PyKeyError, PyMemoryError, PyOSError, PyOverflowError, PyRecursionError, PyRuntimeError,
    PyTimeoutError, PyTypeError, PyValueError,
};
use pyo3::gc::PyVisit;
use pyo3::prelude::*;
use pyo3::sync::PyOnceLock;
use pyo3::types::{PyBool, PyBytes, PyFloat, PyInt, PyString, PyTuple};

use crate::codec::{self, Codec, Payload, Serializer, TypeRegistry};
use crate::durable::{Failures, Op};
use crate::to_py_err;

mod fanout;
pub(crate) use fanout::{FanoutCache, open_fanout_keeping_stored};
mod stream;
pub use stream::ValueReader;

/// A disk cache backed by SQLite, shared safely across threads and processes.
#[pyclass(frozen, module = "diskcache_oxide")]
pub(crate) struct Cache {
    handle: StoreHandle,
    config: HandleConfig,
}

/// This handle's membership in one store: the store, its shard index (0 for a plain `Cache`), and
/// whether this handle closed it. A `FanoutCache` holds one per shard.
struct StoreHandle {
    store: Arc<Store>,
    shard: usize,
    closed: AtomicBool,
    /// What this handle asked of background maintenance, asked again if it rejoins after a close.
    maintenance: diskcache_oxide_core::background::Maintenance,
}

/// What a handle applies to every store it operates on: its settings and what it has reported.
/// Embedded by value, so an operation reaches it with no indirection. The operations that run
/// against one store take that store explicitly, so a handle over several stores shares them.
struct HandleConfig {
    /// The directory the cache is in: shown in `repr` and named in failure reports. The directory
    /// passed, or its versioned subdirectory (plan 26).
    directory: String,
    /// The directory as passed: where `remove_old_formats()` looks.
    root: PathBuf,
    timeout: Duration,
    codec: Codec,
    clock: Option<Py<PyAny>>,
    on_decode_error: DecodePolicy,
    /// `durable=True`: what this handle has swallowed. `None` means failures raise.
    failures: Option<Box<Failures>>,
    /// Stored versions already reported under `on_decode_error`, by shard: a `Version` repeats
    /// across a `FanoutCache`'s shards, so one shard's report mustn't silence another's (see
    /// `first_report`).
    reported: Mutex<HashSet<(usize, Version)>>,
    /// What pickling the handle rebuilds it from: the absolute directory and the options the handle
    /// was opened with, as passed (settings persisted in the directory aren't carried).
    reopen: Py<pyo3::types::PyDict>,
}

/// How many reported versions a handle remembers before it forgets them all and starts over.
const REPORTED_VERSIONS: usize = 1024;

#[pymethods]
impl Cache {
    #[new]
    #[pyo3(signature = (
        directory,
        timeout = None,
        *,
        size_limit = None,
        cull_limit = None,
        eviction_policy = None,
        compress = None,
        compress_all = None,
        serializer = "msgpack",
        pickle = false,
        types = None,
        clock = None,
        max_connections = None,
        sqlite_cache_size = None,
        wal_size_limit = None,
        wal_checkpoint = "manual",
        on_decode_error = None,
        durable = false,
        maintenance_interval = None,
    ))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        py: Python<'_>,
        directory: PathBuf,
        timeout: Option<&Bound<'_, PyAny>>,
        size_limit: Option<&Bound<'_, PyAny>>,
        cull_limit: Option<&Bound<'_, PyAny>>,
        eviction_policy: Option<&str>,
        compress: Option<&Bound<'_, PyAny>>,
        compress_all: Option<bool>,
        serializer: &str,
        pickle: bool,
        types: Option<Py<TypeRegistry>>,
        clock: Option<Py<PyAny>>,
        max_connections: Option<&Bound<'_, PyAny>>,
        sqlite_cache_size: Option<&Bound<'_, PyAny>>,
        wal_size_limit: Option<&Bound<'_, PyAny>>,
        wal_checkpoint: &str,
        on_decode_error: Option<DecodePolicy>,
        durable: bool,
        maintenance_interval: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<Self> {
        let reopen = ReopenOptions {
            timeout,
            serializer,
            pickle,
            types: types.as_ref(),
            clock: clock.as_ref(),
            max_connections,
            sqlite_cache_size,
            wal_size_limit,
            wal_checkpoint,
            on_decode_error: on_decode_error.as_ref(),
            durable,
            maintenance_interval,
        }
        .build(py, &directory)?;
        let settings = Settings::parse(
            py,
            timeout,
            size_limit,
            cull_limit,
            eviction_policy,
            compress,
            compress_all,
            serializer,
            max_connections,
            sqlite_cache_size,
            wal_size_limit,
            wal_checkpoint,
            maintenance_interval,
            clock.is_some(),
        )?;
        let max_connections = settings.max_connections.unwrap_or(DEFAULT_MAX_CONNECTIONS);
        let options = settings.options(directory, max_connections, Role::Plain);
        // In the directory, or its versioned subdirectory when that holds another format (plan
        // 26). The pickle keeps the directory as passed (`reopen`), so an unpickled copy resolves
        // afresh.
        let resolved = crate::detach(py, || Store::open_resolving(&options)).map_err(to_py_err)?;
        if let Some(redirect) = &resolved.redirect {
            report_redirect(py, redirect);
        }
        Ok(Self {
            handle: StoreHandle {
                store: resolved.value,
                shard: 0,
                closed: AtomicBool::new(false),
                maintenance: settings.maintenance,
            },
            config: HandleConfig::new(
                &options.directory,
                &resolved.directory,
                &settings,
                pickle,
                types,
                clock,
                on_decode_error,
                durable,
                reopen,
            ),
        })
    }

    // -- attributes ---------------------------------------------------------------------------

    #[getter]
    fn directory(&self) -> &str {
        &self.config.directory
    }

    #[getter]
    fn timeout(&self) -> f64 {
        self.config.timeout.as_secs_f64()
    }

    /// How background maintenance has gone on this cache in this process (plan 28).
    fn maintenance_stats<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, pyo3::types::PyDict>> {
        maintenance_stats(py, [&self.handle.store])
    }

    #[getter]
    fn size_limit(&self) -> i64 {
        self.handle.store.cached_limits().size_limit
    }

    #[getter]
    fn cull_limit(&self) -> i64 {
        self.handle.store.cached_limits().cull_limit
    }

    /// 'least-recently-stored' or 'none', as this handle last saw it stored. Every write reads the
    /// stored one afresh, so another process's `reset('eviction_policy', ...)` takes effect at once.
    #[getter]
    fn eviction_policy(&self) -> &'static str {
        self.handle.store.cached_limits().eviction_policy.name()
    }

    /// The zstd level a value file is compressed at, 0 for none, as this handle last saw it stored.
    #[getter]
    fn compress(&self) -> i32 {
        self.handle.store.cached_limits().compress
    }

    /// Whether a large `bytes` value passed whole is compressed too, not only one stored from a
    /// source, as this handle last saw it stored.
    #[getter]
    fn compress_all(&self) -> bool {
        self.handle.store.cached_limits().compress_all
    }

    /// Always True for a real cache (a `NullCache` is False).
    #[getter]
    #[allow(clippy::unused_self)] // A Python attribute: it needs `self` even though it's constant.
    fn enabled(&self) -> bool {
        true
    }

    /// Test hook: what forced WAL checkpoints have done on this cache's store.
    #[pyo3(name = "_wal_stats")]
    fn wal_stats<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, pyo3::types::PyDict>> {
        let s = self.handle.store.wal_stats();
        let d = pyo3::types::PyDict::new(py);
        for (k, v) in [
            ("checks", s.checks),
            ("attempts", s.attempts),
            ("successes", s.successes),
            ("busy", s.busy),
            ("errors", s.errors),
            ("no_slot", s.no_slot),
            ("fork_pending", s.fork_pending),
            ("max_pause_us", s.max_pause_us),
            ("max_passive_us", s.max_passive_us),
            ("max_truncate_us", s.max_truncate_us),
            ("slow", s.slow),
            ("last_wal_bytes", s.last_wal_bytes),
        ] {
            d.set_item(k, v)?;
        }
        Ok(d)
    }

    /// Every failure `durable=True` has swallowed on this handle: `busy` and `broken` by operation,
    /// and `lost_deletes`, the failed deletes in all. All zero on a handle that isn't durable.
    fn durable_stats<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, pyo3::types::PyDict>> {
        crate::durable::durable_stats(self.config.failures.as_deref(), py)
    }

    /// Test hook: how many open handles this cache's store counts, deferred releases included.
    #[pyo3(name = "_handle_count")]
    fn handle_count(&self) -> isize {
        self.handle.store.handles()
    }

    /// Test hook: value files this cache's store's unlinks couldn't remove (a Windows program
    /// holding one past the retries, plan 25 R-M7). Each stays until `check(fix=True)`.
    #[pyo3(name = "_left_value_files")]
    fn left_value_files(&self) -> u64 {
        self.handle.store.left_files()
    }

    fn __repr__(&self) -> String {
        format!("Cache({:?})", self.config.directory)
    }

    /// Lets the garbage collector see the Python objects this handle holds: a `clock` or an
    /// `on_decode_error` callable that refers back to the cache would otherwise leak both.
    fn __traverse__(&self, visit: PyVisit<'_>) -> Result<(), PyTraverseError> {
        self.config.traverse(&visit)
    }

    /// Pickles as the directory and the options this handle was opened with, so unpickling (in
    /// another process, say) opens the same cache. A `clock` or `on_decode_error` that doesn't
    /// pickle makes the cache not pickle either.
    fn __reduce__(&self, py: Python<'_>) -> PyResult<Reduced> {
        let rebuild = py.import("diskcache_oxide._pickling")?.getattr("rebuild")?.unbind();
        Ok((rebuild, ("Cache", self.config.reopen.bind(py).copy()?.unbind())))
    }

    /// True for a `durable=True` handle.
    #[getter]
    fn durable(&self) -> bool {
        self.config.failures.is_some()
    }

    /// For the recipes: whether this thread holds a transaction on this cache, inside which a recipe
    /// that waited would hold the write lock and could never be released by another process.
    #[pyo3(name = "_in_transaction")]
    fn in_transaction(&self) -> bool {
        self.handle.store.held_by_this_thread()
    }

    /// Checks the database and the value files against each other, as diskcache's `check()`: a list
    /// of `warnings.WarningMessage`. With `fix`, repairs what it can and `VACUUM`s.
    #[pyo3(signature = (fix = false, retry = false))]
    fn check(&self, py: Python<'_>, fix: bool, retry: bool) -> PyResult<Py<pyo3::types::PyList>> {
        let handle = &self.handle;
        // One list across retry rounds, so what an earlier round fixed stays reported, once.
        let mut found = Vec::new();
        loop {
            let started = Instant::now();
            let round = crate::detach(py, || {
                handle.run(self.config.timeout, |timeout| handle.store.check(fix, timeout, &mut found))
            });
            match round {
                Ok(()) => break,
                Err(Error::Timeout { .. }) if retry => pause_before_retry(py, started)?,
                Err(error) => return Err(to_py_err(error)),
            }
        }
        findings_to_warnings(py, found)
    }

    /// Removes the caches an older diskcache-oxide format left in this cache's directory (plan 26).
    fn remove_old_formats(&self, py: Python<'_>) -> PyResult<Vec<String>> {
        // It removes files from the directory: not in a child a fork left unable to use the cache.
        self.handle.store.check_usable().map_err(to_py_err)?;
        remove_old_formats(py, &self.config)
    }

    /// `(hits, misses)` of `get` and `cache[key]` in this process, as they were; then resets them
    /// with `reset`, and turns counting on or off with `enable`, as diskcache's `stats()`.
    #[pyo3(signature = (enable = true, reset = false))]
    fn stats(&self, enable: bool, reset: bool) -> PyResult<(u64, u64)> {
        // In memory, but counts of calls that can only raise mean nothing: a cache a fork made
        // unusable says so here too (plan 32, decision 5).
        self.handle.store.check_usable().map_err(to_py_err)?;
        Ok(self.handle.store.stats().take(enable, reset))
    }

    /// Reads `size_limit`, `cull_limit`, `eviction_policy`, `compress` or `compress_all` as stored
    /// now, or with `value` persists it (validated as the constructor does) and returns it.
    #[pyo3(signature = (key, value = None, update = true))]
    fn reset(&self, py: Python<'_>, key: &str, value: Option<&Bound<'_, PyAny>>, update: bool) -> PyResult<Py<PyAny>> {
        let which = ResetLimit::parse(key, value, update)?;
        let handle = &self.handle;
        let limits = crate::detach(py, || {
            handle.run(self.config.timeout, |timeout| {
                if which.is_read() {
                    handle.store.read_limits(timeout)
                } else {
                    handle.store.set_limits(timeout, which.requested())
                }
            })
        })
        .map_err(to_py_err)?;
        which.of(py, limits)
    }

    // -- reads --------------------------------------------------------------------------------

    #[pyo3(signature = (key, default = None, *, read = false, expire_time = false, tag = false, retry = false))]
    #[allow(clippy::too_many_arguments, clippy::fn_params_excessive_bools)] // diskcache's signature.
    fn get(
        &self,
        py: Python<'_>,
        key: &Bound<'_, PyAny>,
        default: Option<Py<PyAny>>,
        read: bool,
        expire_time: bool,
        tag: bool,
        retry: bool,
    ) -> PyResult<Py<PyAny>> {
        let k = codec::key::encode_key(key)?;
        let wants = Wants { expire_time, tag };
        retrying(py, retry, || {
            let default = default.as_ref().map(|d| d.clone_ref(py));
            if read {
                self.config.get_reader(py, &self.handle, k.key(), default, wants)
            } else {
                self.config.get(py, &self.handle, k.key(), default, wants)
            }
        })
    }

    /// A reader over the `bytes` value of `key`; `KeyError` if it's missing.
    #[pyo3(signature = (key, *, retry = false))]
    fn read(&self, py: Python<'_>, key: &Bound<'_, PyAny>, retry: bool) -> PyResult<Py<PyAny>> {
        let k = codec::key::encode_key(key)?;
        retrying(py, retry, || self.config.read_reader(py, &self.handle, key, k.key()))
    }

    fn __getitem__(&self, py: Python<'_>, key: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
        let k = codec::key::encode_key(key)?;
        retrying(py, false, || self.config.get_item(py, &self.handle, key, k.key()))
    }

    fn __contains__(&self, py: Python<'_>, key: &Bound<'_, PyAny>) -> PyResult<bool> {
        let k = codec::key::encode_key(key)?;
        retrying(py, false, || self.config.contains(py, &self.handle, k.key()))
    }

    /// The entries live now: expired ones not yet swept don't count (D-060).
    fn __len__(&self, py: Python<'_>) -> PyResult<usize> {
        let now = self.config.now(py)?;
        let count = self
            .handle
            .run(self.config.timeout, |timeout| self.handle.store.live_len(timeout, now))
            .map_err(to_py_err)?;
        Ok(usize::try_from(count).unwrap_or(0))
    }

    /// Always True: a cache is usable even when empty (D-009).
    #[allow(clippy::unused_self)] // A Python protocol method: it needs `self`.
    fn __bool__(&self) -> bool {
        true
    }

    fn volume(&self) -> PyResult<i64> {
        self.handle.run(self.config.timeout, |timeout| self.handle.store.volume(timeout)).map_err(to_py_err)
    }

    /// Checkpoints the write-ahead log and truncates it to zero (D-024), retrying until `timeout`.
    /// True if the WAL was reset; False if readers or writers in other processes kept it busy.
    /// `timeout`: how long to keep trying, in seconds (default: the cache's timeout).
    #[pyo3(signature = (*, timeout = None))]
    fn checkpoint(&self, py: Python<'_>, timeout: Option<&Bound<'_, PyAny>>) -> PyResult<bool> {
        let timeout = self.config.call_timeout(timeout)?;
        // A closed handle that can't rejoin behind a fork is busy too, and this never raises for busy.
        let timeout = match self.handle.ensure_open(timeout) {
            Ok(left) => left,
            Err(Error::Timeout { .. }) => return Ok(false),
            Err(error) => return Err(to_py_err(error)),
        };
        // Each round waits on the write lock and backs off after a busy one. Detached, none of
        // those waits takes the interpreter back in between (the copy itself always runs detached).
        crate::detach(py, || self.handle.store.checkpoint(timeout)).map_err(to_py_err)
    }

    // -- writes -------------------------------------------------------------------------------

    #[pyo3(signature = (key, value, expire = None, *, read = false, tag = None, retry = false, compress = None))]
    #[allow(clippy::too_many_arguments)] // diskcache's signature, and `compress`.
    fn set(
        &self,
        py: Python<'_>,
        key: &Bound<'_, PyAny>,
        value: &Bound<'_, PyAny>,
        expire: Option<&Bound<'_, PyAny>>,
        read: bool,
        tag: Option<&Bound<'_, PyAny>>,
        retry: bool,
        compress: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<bool> {
        let k = codec::key::encode_key(key)?;
        let t = codec::key::encode_tag(tag)?;
        let tag = t.as_ref().map(|t| Tag(t.key()));
        let compress = Compress::parse(compress)?;
        // `read=True`: a source is read to its end and stored; `bytes` is stored as itself.
        let whole = match if read { stream::classify(value)? } else { stream::Source::Whole(value.clone()) } {
            stream::Source::Whole(whole) => whole,
            stream::Source::Stream(source) => {
                let expire = optional_seconds("expire", expire)?;
                return self.config.put_stream(py, &self.handle, k.key(), source, expire, tag, false, retry, compress);
            }
        };
        let (encoded, expire) = self.config.encode_value(py, &whole, expire)?;
        retrying(py, retry, || self.config.set(py, &self.handle, k.key(), &encoded, expire, tag, compress))
    }

    fn __setitem__(&self, py: Python<'_>, key: &Bound<'_, PyAny>, value: &Bound<'_, PyAny>) -> PyResult<()> {
        self.set(py, key, value, None, false, None, false, None).map(|_| ())
    }

    #[pyo3(signature = (key, value, expire = None, *, read = false, tag = None, retry = false, compress = None))]
    #[allow(clippy::too_many_arguments)] // diskcache's signature, and `compress`.
    fn add(
        &self,
        py: Python<'_>,
        key: &Bound<'_, PyAny>,
        value: &Bound<'_, PyAny>,
        expire: Option<&Bound<'_, PyAny>>,
        read: bool,
        tag: Option<&Bound<'_, PyAny>>,
        retry: bool,
        compress: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<bool> {
        let k = codec::key::encode_key(key)?;
        let t = codec::key::encode_tag(tag)?;
        let tag = t.as_ref().map(|t| Tag(t.key()));
        let compress = Compress::parse(compress)?;
        // `read=True`: a source is read to its end and stored; `bytes` is stored as itself.
        let whole = match if read { stream::classify(value)? } else { stream::Source::Whole(value.clone()) } {
            stream::Source::Whole(whole) => whole,
            stream::Source::Stream(source) => {
                let expire = optional_seconds("expire", expire)?;
                return self.config.put_stream(py, &self.handle, k.key(), source, expire, tag, true, retry, compress);
            }
        };
        let (encoded, expire) = self.config.encode_value(py, &whole, expire)?;
        retrying(py, retry, || self.config.add(py, &self.handle, k.key(), &encoded, expire, tag, compress))
    }

    #[pyo3(signature = (key, *, retry = false))]
    fn delete(&self, py: Python<'_>, key: &Bound<'_, PyAny>, retry: bool) -> PyResult<bool> {
        let k = codec::key::encode_key(key)?;
        retrying(py, retry, || self.config.delete(py, &self.handle, k.key()))
    }

    fn __delitem__(&self, py: Python<'_>, key: &Bound<'_, PyAny>) -> PyResult<()> {
        if self.delete(py, key, false)? { Ok(()) } else { Err(PyKeyError::new_err(key.clone().unbind())) }
    }

    #[pyo3(signature = (key, default = None, *, expire_time = false, tag = false, retry = false))]
    fn pop(
        &self,
        py: Python<'_>,
        key: &Bound<'_, PyAny>,
        default: Option<Py<PyAny>>,
        expire_time: bool,
        tag: bool,
        retry: bool,
    ) -> PyResult<Py<PyAny>> {
        let k = codec::key::encode_key(key)?;
        let wants = Wants { expire_time, tag };
        retrying(py, retry, || {
            self.config.pop(py, &self.handle, k.key(), default.as_ref().map(|d| d.clone_ref(py)), wants)
        })
    }

    #[pyo3(signature = (key, expire = None, *, retry = false))]
    fn touch(
        &self,
        py: Python<'_>,
        key: &Bound<'_, PyAny>,
        expire: Option<&Bound<'_, PyAny>>,
        retry: bool,
    ) -> PyResult<bool> {
        let k = codec::key::encode_key(key)?;
        retrying(py, retry, || self.config.touch(py, &self.handle, k.key(), expire))
    }

    #[pyo3(signature = (key, delta = Delta(Number::Int(1)), default = IncrDefault(Some(Number::Int(0))), *, retry = false))]
    fn incr(
        &self,
        py: Python<'_>,
        key: &Bound<'_, PyAny>,
        delta: Delta,
        default: IncrDefault,
        retry: bool,
    ) -> PyResult<Py<PyAny>> {
        let k = codec::key::encode_key(key)?;
        retrying(py, retry, || self.config.add_number(py, &self.handle, key, k.key(), delta, default, false))
    }

    #[pyo3(signature = (key, delta = Delta(Number::Int(1)), default = IncrDefault(Some(Number::Int(0))), *, retry = false))]
    fn decr(
        &self,
        py: Python<'_>,
        key: &Bound<'_, PyAny>,
        delta: Delta,
        default: IncrDefault,
        retry: bool,
    ) -> PyResult<Py<PyAny>> {
        let k = codec::key::encode_key(key)?;
        retrying(py, retry, || self.config.add_number(py, &self.handle, key, k.key(), delta, default, true))
    }

    /// A decorator that caches a function's results in this cache (diskcache's `memoize`). The logic
    /// is pure Python (`diskcache_oxide._memoize`); a compiled class can't gain a method from Python.
    #[pyo3(
        signature = (name = None, typed = false, expire = None, tag = None, ignore = None),
        text_signature = "($self, name=None, typed=False, expire=None, tag=None, ignore=())"
    )]
    fn memoize(
        slf: &Bound<'_, Self>,
        name: Option<&Bound<'_, PyAny>>,
        typed: bool,
        expire: Option<&Bound<'_, PyAny>>,
        tag: Option<&Bound<'_, PyAny>>,
        ignore: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<Py<PyAny>> {
        let durable = slf.get().config.failures.is_some();
        memoize_on(slf.as_any(), name, typed, expire, tag, ignore, durable)
    }

    // -- the queue calls (plan 24, release 4) --------------------------------------------------

    /// Pushes `value` onto the queue `prefix` (None: the int queue) at `side` and returns its key.
    #[pyo3(signature = (value, prefix = None, side = "back", expire = None, *, tag = None, retry = false))]
    #[allow(clippy::too_many_arguments)]
    fn push(
        &self,
        py: Python<'_>,
        value: &Bound<'_, PyAny>,
        prefix: Option<&Bound<'_, PyAny>>,
        side: &str,
        expire: Option<&Bound<'_, PyAny>>,
        tag: Option<&Bound<'_, PyAny>>,
        retry: bool,
    ) -> PyResult<Py<PyAny>> {
        let range = queue_range(prefix)?;
        let side = queue_side(side)?;
        let t = codec::key::encode_tag(tag)?;
        let (encoded, expire) = self.config.encode_value(py, value, expire)?;
        let tag = t.as_ref().map(|t| Tag(t.key()));
        retrying(py, retry, || self.config.push(py, &self.handle, &range, side, &encoded, expire, tag))
    }

    /// Removes and returns `(key, value)` from `side` of the queue `prefix`, or `default`.
    #[pyo3(
        signature = (prefix = None, default = QueueDefault(None), side = "front", *, expire_time = false, tag = false, retry = false),
        text_signature = "($self, prefix=None, default=(None, None), side='front', *, expire_time=False, tag=False, retry=False)"
    )]
    #[allow(clippy::too_many_arguments)]
    fn pull(
        &self,
        py: Python<'_>,
        prefix: Option<&Bound<'_, PyAny>>,
        default: QueueDefault,
        side: &str,
        expire_time: bool,
        tag: bool,
        retry: bool,
    ) -> PyResult<Py<PyAny>> {
        let range = queue_range(prefix)?;
        let side = queue_side(side)?;
        let wants = Wants { expire_time, tag };
        retrying(py, retry, || self.config.pull(py, &self.handle, &range, side, default.or_pair(py)?, wants))
    }

    /// `(key, value)` at `side` of the queue `prefix`, or `default`, without removing it.
    #[pyo3(
        signature = (prefix = None, default = QueueDefault(None), side = "front", *, expire_time = false, tag = false, retry = false),
        text_signature = "($self, prefix=None, default=(None, None), side='front', *, expire_time=False, tag=False, retry=False)"
    )]
    #[allow(clippy::too_many_arguments)]
    fn peek(
        &self,
        py: Python<'_>,
        prefix: Option<&Bound<'_, PyAny>>,
        default: QueueDefault,
        side: &str,
        expire_time: bool,
        tag: bool,
        retry: bool,
    ) -> PyResult<Py<PyAny>> {
        let range = queue_range(prefix)?;
        let side = queue_side(side)?;
        let wants = Wants { expire_time, tag };
        retrying(py, retry, || {
            let found = self.config.peek_at(py, &self.handle, Position::Head(&range, side), wants.tag)?;
            self.config.queue_answer(py, found, default.or_pair(py)?, wants)
        })
    }

    /// The newest `(key, value)` (or with `last=False`, the oldest), of any key, without removing it.
    #[pyo3(signature = (last = true, *, expire_time = false, tag = false, retry = false))]
    #[allow(clippy::fn_params_excessive_bools)] // diskcache's signature.
    fn peekitem(&self, py: Python<'_>, last: bool, expire_time: bool, tag: bool, retry: bool) -> PyResult<Py<PyAny>> {
        let wants = Wants { expire_time, tag };
        retrying(py, retry, || {
            let found = self.config.peek_at(py, &self.handle, Position::Item { last }, wants.tag)?;
            if found.is_none() {
                return Err(PyKeyError::new_err("dictionary is empty"));
            }
            self.config.queue_answer(py, found, py.None(), wants)
        })
    }

    // -- maintenance and iteration -------------------------------------------------------------

    /// Removes every expired entry. Returns how many it removed. `timeout` overrides the cache's
    /// for this call: how long each chunk may wait for the write lock.
    #[pyo3(signature = (*, timeout = None, retry = false))]
    fn expire(&self, py: Python<'_>, timeout: Option<&Bound<'_, PyAny>>, retry: bool) -> PyResult<u64> {
        let timeout = self.config.call_timeout(timeout)?;
        let now = self.config.now(py)?;
        if retry {
            return self
                .remove_retrying(py, timeout, |store, snapshot, deadline| store.expire_until(snapshot, now, deadline));
        }
        crate::detach(py, || self.handle.run(timeout, |timeout| self.handle.store.expire(timeout, now)))
            .map_err(to_py_err)
    }

    /// Removes every entry stored before the call. Returns how many it removed. `timeout` as for
    /// `expire`.
    #[pyo3(signature = (*, timeout = None, retry = false))]
    fn clear(&self, py: Python<'_>, timeout: Option<&Bound<'_, PyAny>>, retry: bool) -> PyResult<u64> {
        let timeout = self.config.call_timeout(timeout)?;
        if retry {
            return self.remove_retrying(py, timeout, Store::clear_until);
        }
        crate::detach(py, || self.handle.run(timeout, |timeout| self.handle.store.clear(timeout))).map_err(to_py_err)
    }

    /// Removes every entry tagged `tag` and stored before the call. Returns how many it removed.
    /// `evict(None)` removes nothing: untagged entries have no tag to evict by. `timeout` as for
    /// `expire`.
    #[pyo3(signature = (tag, *, timeout = None, retry = false))]
    fn evict(
        &self,
        py: Python<'_>,
        tag: &Bound<'_, PyAny>,
        timeout: Option<&Bound<'_, PyAny>>,
        retry: bool,
    ) -> PyResult<u64> {
        let timeout = self.config.call_timeout(timeout)?;
        let Some(encoded) = codec::key::encode_tag(Some(tag))? else {
            // Nothing to remove, but a cache a fork made unusable still says so (plan 32).
            self.handle.store.check_usable().map_err(to_py_err)?;
            return Ok(0);
        };
        let tag = encoded.key();
        if retry {
            return self
                .remove_retrying(py, timeout, |store, snapshot, deadline| store.evict_until(snapshot, tag, deadline));
        }
        crate::detach(py, || self.handle.run(timeout, |timeout| self.handle.store.evict(timeout, tag)))
            .map_err(to_py_err)
    }

    /// Removes expired entries, then evicts until the cache is under `size_limit`. Returns how many
    /// it removed. `timeout` as for `expire`.
    #[pyo3(signature = (*, timeout = None, retry = false))]
    fn cull(&self, py: Python<'_>, timeout: Option<&Bound<'_, PyAny>>, retry: bool) -> PyResult<u64> {
        let timeout = self.config.call_timeout(timeout)?;
        let now = self.config.now(py)?;
        if retry {
            return self
                .remove_retrying(py, timeout, |store, snapshot, deadline| store.cull_until(snapshot, now, deadline));
        }
        crate::detach(py, || self.handle.run(timeout, |timeout| self.handle.store.cull(timeout, now)))
            .map_err(to_py_err)
    }

    /// Keys in sorted order (code-point order, like `sorted()`), optionally only those starting
    /// with `prefix`. Pages are fetched lazily, so deleting keys while iterating is safe.
    #[pyo3(signature = (*, prefix = None, reverse = false))]
    fn iterkeys(slf: Py<Self>, prefix: Option<String>, reverse: bool) -> KeyIterator {
        KeyIterator::new(slf, Order::Key { reverse }, prefix)
    }

    /// Keys in insertion order (an overwrite keeps its place).
    fn __iter__(slf: Py<Self>) -> KeyIterator {
        KeyIterator::new(slf, Order::Inserted, None)
    }

    /// Keys in insertion order backwards, newest first.
    fn __reversed__(slf: Py<Self>) -> KeyIterator {
        KeyIterator::new(slf, Order::InsertedReverse, None)
    }

    // -- lifecycle ----------------------------------------------------------------------------

    /// Releases this handle. When the last handle on a directory closes, every connection closes
    /// (D-018), and the store sweeps its empty value directories (D-042, `Store::release_handle`).
    /// Using the cache again afterwards reopens it, as diskcache does. Closing twice is harmless.
    ///
    /// With `checkpoint` (the default), the process's last handle first checkpoints a WAL left
    /// larger than its trim size (half of `wal_size_limit`), waiting at most 1 s (or `timeout`, if
    /// shorter) for other processes; a copy already under way can run past that (D-024). A small
    /// WAL, the usual case, costs one `stat`. Close never fails because of the checkpoint.
    ///
    /// Behind a pending fork it waits at most 1 s for that checkpoint and 1 s for the release, then
    /// returns and leaves the release for the end of the fork (D-027).
    #[pyo3(signature = (*, checkpoint = true))]
    fn close(&self, py: Python<'_>, checkpoint: bool) {
        // Before the swap: a logging handler that uses this cache would reopen a handle already marked
        // closed, and this close would then return with it open.
        if let Some(failures) = &self.config.failures {
            failures.flush(py, &self.config.directory);
        }
        if !self.handle.closed.swap(true, Ordering::AcqRel) {
            // The interpreter is released only when the last handle closes on a large WAL, so the
            // usual close doesn't wait to get it back. Then both steps run detached: the
            // checkpoint, and the release, since closing the last connection may run SQLite's own
            // checkpoint (with `checkpoint=False`, or after a busy one).
            if self.handle.store.closing_on_a_large_wal() {
                let budget = self.config.timeout.min(Duration::from_secs(1));
                crate::detach(py, || {
                    if checkpoint {
                        self.handle.store.checkpoint_on_close(budget);
                    }
                    self.handle.store.release_handle();
                });
            } else {
                self.handle.store.release_handle();
            }
        }
    }

    fn __enter__(slf: Py<Self>) -> Py<Self> {
        slf
    }

    #[pyo3(signature = (exc_type, exc, tb, /))]
    fn __exit__(&self, py: Python<'_>, exc_type: &Bound<'_, PyAny>, exc: &Bound<'_, PyAny>, tb: &Bound<'_, PyAny>) {
        let _ = (exc_type, exc, tb);
        self.close(py, true);
    }

    /// A context manager holding a write transaction: `with cache.transact() as tx:`. On the
    /// thread that enters it, every call on this store (through any handle) inside the block runs
    /// in the transaction, which commits when the block exits and rolls back if it raises. Entered
    /// on a thread that already holds one on this store, it passes through: the inner exit
    /// doesn't commit. `retry=True` retries a `Timeout` (never `TransactionBusy`) until it begins.
    /// `retry` is a strict `bool`, as `expire` and `timeout` refuse one (D-014): `retry=1` raises
    /// `TypeError`.
    #[pyo3(signature = (retry = false))]
    fn transact(slf: Py<Self>, retry: bool) -> Transaction {
        Transaction::new(slf, retry)
    }
}

/// `eviction_policy=` by diskcache's name. The two policies that need a write on every read are
/// refused, saying so (plan 24, decision 6).
pub(crate) fn parse_policy(name: &str) -> PyResult<EvictionPolicy> {
    match name {
        "least-recently-stored" => Ok(EvictionPolicy::LeastRecentlyStored),
        "none" => Ok(EvictionPolicy::None),
        "least-recently-used" | "least-frequently-used" => Err(PyValueError::new_err(format!(
            "eviction_policy={name:?} isn't supported: it makes every read a write, which would serialize reads \
             across processes (D-022); use 'least-recently-stored' or 'none'"
        ))),
        other => Err(PyValueError::new_err(format!(
            "eviction_policy must be 'least-recently-stored' or 'none', not {other:?}"
        ))),
    }
}

/// `maintenance_stats()` over `stores`: the interval (seconds, 0 when off), and turns, rows removed
/// and failures summed, with the last error of the first store that has one.
pub(crate) fn maintenance_stats<'py, 'a>(
    py: Python<'py>,
    stores: impl IntoIterator<Item = &'a Arc<Store>>,
) -> PyResult<Bound<'py, pyo3::types::PyDict>> {
    let mut total = diskcache_oxide_core::background::Health::default();
    for store in stores {
        let health = store.maintenance_health();
        total.interval_ms = total.interval_ms.max(health.interval_ms);
        total.turns += health.turns;
        total.removed += health.removed;
        total.failures += health.failures;
        if total.last_error.is_none() {
            total.last_error = health.last_error;
        }
    }
    // A thread that couldn't be started (a container's thread limit) shows as failures, not as "not
    // due yet".
    let spawn_failures = diskcache_oxide_core::background::spawn_failures();
    if total.interval_ms > 0 && spawn_failures > 0 {
        total.failures += spawn_failures;
        total.last_error.get_or_insert_with(|| {
            format!("the background maintenance thread couldn't be started ({spawn_failures} tries)")
        });
    }
    let d = pyo3::types::PyDict::new(py);
    #[expect(clippy::cast_precision_loss, reason = "an interval in milliseconds fits an f64 exactly")]
    d.set_item("interval", total.interval_ms as f64 / 1_000.0)?;
    d.set_item("turns", total.turns)?;
    d.set_item("removed", total.removed)?;
    d.set_item("failures", total.failures)?;
    d.set_item("last_error", total.last_error)?;
    Ok(d)
}

/// The constructor arguments `Cache` and `FanoutCache` share, validated in the order `Cache`
/// always checked them.
struct Settings {
    timeout: Duration,
    requested: Requested,
    /// `None` when not given: a `Cache` takes the default, a `FanoutCache` two per shard.
    max_connections: Option<u64>,
    cache_pages: u64,
    wal_size_limit: u64,
    auto_checkpoint: bool,
    serializer: Serializer,
    /// What each handle asks of background maintenance (plan 28).
    maintenance: diskcache_oxide_core::background::Maintenance,
}

/// The shortest `maintenance_interval` the public API takes, in milliseconds: a second, unless a test
/// lowered it with `_set_maintenance_floor`.
pub(crate) static MAINTENANCE_FLOOR_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(diskcache_oxide_core::background::schedule::MIN_INTERVAL_MS);

/// The interval a handle that passes no `maintenance_interval` gets, in milliseconds: 5 minutes,
/// unless a test run set another with `_set_default_maintenance_interval` (0 for off).
pub(crate) static DEFAULT_MAINTENANCE_MS: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(diskcache_oxide_core::background::schedule::DEFAULT_INTERVAL_MS);

/// `maintenance_interval`: None for the default (5 minutes), 0 for off, else seconds, at least the
/// floor. A handle with its own `clock` gets no background maintenance (the thread only knows wall
/// time), so it can't ask for an interval.
fn parse_maintenance(
    value: Option<&Bound<'_, PyAny>>,
    own_clock: bool,
) -> PyResult<diskcache_oxide_core::background::Maintenance> {
    let Some(seconds) = optional_seconds("maintenance_interval", value)? else {
        let interval_ms = DEFAULT_MAINTENANCE_MS.load(Ordering::Relaxed);
        return Ok(diskcache_oxide_core::background::Maintenance { interval_ms, own_clock });
    };
    if seconds == 0.0 {
        // Off for this handle; a handle with its own clock still vetoes the store's maintenance, so
        // another handle on the same directory can't turn it back on (decision 15).
        return Ok(diskcache_oxide_core::background::Maintenance { interval_ms: 0, own_clock });
    }
    if own_clock {
        return Err(PyValueError::new_err(
            "maintenance_interval can't be used with clock=: background maintenance only knows the wall clock, \
             and would remove entries your clock still calls live; pass 0 or leave it out",
        ));
    }
    let floor = MAINTENANCE_FLOOR_MS.load(Ordering::Relaxed);
    #[expect(clippy::cast_precision_loss, reason = "a floor in milliseconds fits an f64 exactly")]
    let floor_s = floor as f64 / 1_000.0;
    let ceiling_s = 86_400.0;
    if !seconds.is_finite() || seconds < floor_s || seconds > ceiling_s {
        return Err(PyValueError::new_err(format!(
            "maintenance_interval must be 0 (off), or from {floor_s} to {ceiling_s} seconds (a day), got {seconds}"
        )));
    }
    #[expect(clippy::cast_possible_truncation, clippy::cast_sign_loss, reason = "positive, finite, at most a day")]
    let interval_ms = (seconds * 1_000.0).round() as u64;
    Ok(diskcache_oxide_core::background::Maintenance { interval_ms, own_clock: false })
}

impl Settings {
    #[allow(clippy::too_many_arguments)]
    fn parse(
        py: Python<'_>,
        timeout: Option<&Bound<'_, PyAny>>,
        size_limit: Option<&Bound<'_, PyAny>>,
        cull_limit: Option<&Bound<'_, PyAny>>,
        eviction_policy: Option<&str>,
        compress: Option<&Bound<'_, PyAny>>,
        compress_all: Option<bool>,
        serializer: &str,
        max_connections: Option<&Bound<'_, PyAny>>,
        sqlite_cache_size: Option<&Bound<'_, PyAny>>,
        wal_size_limit: Option<&Bound<'_, PyAny>>,
        wal_checkpoint: &str,
        maintenance_interval: Option<&Bound<'_, PyAny>>,
        own_clock: bool,
    ) -> PyResult<Self> {
        codec::load_types(py)?;
        let timeout = timeout_duration(match timeout {
            Some(t) => seconds("timeout", t)?,
            None => 60.0,
        })?;
        let requested = Requested {
            size_limit: whole("size_limit", size_limit)?,
            cull_limit: whole("cull_limit", cull_limit)?,
            eviction_policy: eviction_policy.map(parse_policy).transpose()?,
            compress: parse_level(compress)?,
            compress_all,
        };
        let max_connections = match whole("max_connections", max_connections)? {
            Some(n) if n < 1 => return Err(PyValueError::new_err("max_connections must be at least 1")),
            Some(n) => Some(n.unsigned_abs()),
            None => None,
        };
        let cache_pages = match whole("sqlite_cache_size", sqlite_cache_size)? {
            Some(n) if n < 1 => return Err(PyValueError::new_err("sqlite_cache_size must be at least 1 page")),
            // SQLite reads `PRAGMA cache_size` as a 32-bit int; larger values would wrap.
            Some(n) if n > i64::from(i32::MAX) => {
                return Err(PyValueError::new_err(format!("sqlite_cache_size must be at most {} pages", i32::MAX)));
            }
            Some(n) => n.unsigned_abs(),
            None => DEFAULT_CACHE_PAGES,
        };
        let min_wal = diskcache_oxide_core::wal::MIN_SIZE_LIMIT;
        let wal_size_limit = match whole("wal_size_limit", wal_size_limit)? {
            Some(n) if n < 0 || n.unsigned_abs() < min_wal => {
                return Err(PyValueError::new_err(format!("wal_size_limit must be at least {min_wal} bytes")));
            }
            Some(n) => n.unsigned_abs(),
            None => DEFAULT_WAL_SIZE_LIMIT,
        };
        let auto_checkpoint = match wal_checkpoint {
            "manual" => false,
            "auto" => true,
            other => {
                return Err(PyValueError::new_err(format!("wal_checkpoint must be 'manual' or 'auto', got {other:?}")));
            }
        };
        let serializer = Serializer::from_name(serializer)?;
        let maintenance = parse_maintenance(maintenance_interval, own_clock)?;
        Ok(Self {
            timeout,
            requested,
            max_connections,
            cache_pages,
            wal_size_limit,
            auto_checkpoint,
            serializer,
            maintenance,
        })
    }

    /// The store options for `directory`, with `max_connections` resolved by the caller.
    fn options(&self, directory: PathBuf, max_connections: u64, role: Role) -> OpenOptions {
        OpenOptions {
            directory,
            timeout: self.timeout,
            requested: self.requested,
            max_connections,
            cache_pages: self.cache_pages,
            wal_size_limit: self.wal_size_limit,
            auto_checkpoint: self.auto_checkpoint,
            role,
            default_size_limit: DEFAULT_SIZE_LIMIT,
            maintenance: self.maintenance,
        }
    }
}

impl StoreHandle {
    /// A handle that was closed and is used again rejoins its store (diskcache reopens lazily).
    /// Returns what's left of `timeout` for the operation: all of it, unless the handle was closed.
    #[inline]
    fn ensure_open(&self, timeout: Duration) -> Result<Duration, Error> {
        if self.closed.load(Ordering::Acquire) { self.reopen(timeout) } else { Ok(timeout) }
    }

    /// Runs `call` with what's left of `timeout` once the handle is open: `ensure_open` then `call`,
    /// except that a `Timeout` from `call` on a handle that had to rejoin names `timeout`, the call's
    /// whole budget, not the part left over. The default; `ensure_open` is for callers that read a
    /// `Timeout` as an answer or rename it themselves.
    fn run<T>(&self, timeout: Duration, call: impl FnOnce(Duration) -> Result<T, Error>) -> Result<T, Error> {
        if !self.closed.load(Ordering::Acquire) {
            return call(timeout);
        }
        call(self.reopen(timeout)?).map_err(|error| match error {
            Error::Timeout { .. } => Error::Timeout { seconds: timeout.as_secs_f64() },
            other => other,
        })
    }

    /// The closed flag flips under the gate level the count is taken on. A timeout before that
    /// changes nothing: the handle stays closed and isn't counted. Flipping it first would leave the
    /// count one too low once another thread's `close` released it.
    #[cold]
    fn reopen(&self, timeout: Duration) -> Result<Duration, Error> {
        let deadline = lockwait::deadline_after(Instant::now(), timeout);
        self.store.add_handle_until(deadline, self.maintenance, || self.closed.swap(false, Ordering::AcqRel)).map_err(
            |error| match error {
                Error::Timeout { .. } => Error::Timeout { seconds: timeout.as_secs_f64() },
                other => other,
            },
        )?;
        Ok(deadline.saturating_duration_since(Instant::now()))
    }
}

thread_local! {
    /// True while a `retry=True` call runs on this thread: a durable handle then raises a `Timeout`
    /// for the call to retry, instead of answering it as a miss. Every call sets it for its own
    /// span, so a call nested inside one (a pickle hook using the cache) has its own setting.
    static RETRYING: Cell<bool> = const { Cell::new(false) };

    /// Set when this thread's current call raises its own store's `Timeout` (in `store_failed`), so
    /// `retrying` retries only that: a `Timeout` raised by the caller's code (a pickle or registered
    /// type's hook, a `clock`, a nested cache call inside one) is never taken for this cache's.
    static OWN_TIMEOUT: Cell<bool> = const { Cell::new(false) };
}

/// The least a round of a `retry=True` call takes, sleeping out the rest with the interpreter
/// released: a `timeout=0` call would otherwise spin.
const RETRY_ROUND: Duration = Duration::from_millis(1);

/// Runs `call`, and with `retry` again after every `Timeout` until it doesn't time out (diskcache's
/// `retry=True`). Nothing else is retried: not `TransactionBusy`, a poisoned child's `RuntimeError`
/// or a decode error. Each round gets the call's whole `timeout` and holds nothing between rounds,
/// so a pending fork is never held up by the wait; signals are checked, so Ctrl-C ends it.
pub(crate) fn retrying<T>(py: Python<'_>, retry: bool, mut call: impl FnMut() -> PyResult<T>) -> PyResult<T> {
    struct Restore {
        retrying: bool,
        own: bool,
    }
    impl Drop for Restore {
        fn drop(&mut self) {
            RETRYING.with(|r| r.set(self.retrying));
            OWN_TIMEOUT.with(|o| o.set(self.own));
        }
    }
    let _restore =
        Restore { retrying: RETRYING.with(|r| r.replace(retry)), own: OWN_TIMEOUT.with(|o| o.replace(false)) };
    loop {
        // A round's clock is read only when it may be retried.
        let started = retry.then(Instant::now);
        OWN_TIMEOUT.with(|o| o.set(false));
        match call() {
            Err(e) if retry && OWN_TIMEOUT.with(Cell::get) && e.is_instance_of::<crate::Timeout>(py) => {
                pause_before_retry(py, started.unwrap_or_else(Instant::now))?;
            }
            other => return other,
        }
    }
}

/// Between two rounds of a retried call: signals first, then the rest of [`RETRY_ROUND`], detached.
pub(crate) fn pause_before_retry(py: Python<'_>, started: Instant) -> PyResult<()> {
    py.check_signals()?;
    let rest = RETRY_ROUND.saturating_sub(started.elapsed());
    if !rest.is_zero() {
        crate::detach(py, || std::thread::sleep(rest));
    }
    Ok(())
}

impl HandleConfig {
    #[allow(clippy::too_many_arguments)]
    fn new(
        root: &std::path::Path,
        directory: &std::path::Path,
        settings: &Settings,
        pickle: bool,
        types: Option<Py<TypeRegistry>>,
        clock: Option<Py<PyAny>>,
        on_decode_error: Option<DecodePolicy>,
        durable: bool,
        reopen: Py<pyo3::types::PyDict>,
    ) -> Self {
        let timeout = settings.timeout;
        Self {
            directory: directory.to_string_lossy().into_owned(),
            root: root.to_path_buf(),
            timeout,
            codec: Codec { serializer: settings.serializer, pickle, types },
            clock,
            on_decode_error: on_decode_error.unwrap_or(if durable { DecodePolicy::Miss } else { DecodePolicy::Raise }),
            failures: durable.then(|| Box::new(Failures::new(timeout.as_secs_f64()))),
            reported: Mutex::new(HashSet::new()),
            reopen,
        }
    }

    /// Visits the Python objects the handle holds, for `__traverse__`.
    fn traverse(&self, visit: &PyVisit<'_>) -> Result<(), PyTraverseError> {
        self.codec.traverse(visit)?;
        visit.call(&self.reopen)?;
        if let Some(clock) = &self.clock {
            visit.call(clock)?;
        }
        if let DecodePolicy::Report(callback) = &self.on_decode_error {
            visit.call(callback)?;
        }
        Ok(())
    }

    fn now(&self, py: Python<'_>) -> PyResult<f64> {
        match &self.clock {
            Some(clock) => clock.bind(py).call0()?.extract::<f64>(),
            None => Ok(SystemTime::now().duration_since(UNIX_EPOCH).map_or(0.0, |d| d.as_secs_f64())),
        }
    }

    /// A per-call `timeout=` argument, or the cache's own when it's omitted or None.
    fn call_timeout(&self, timeout: Option<&Bound<'_, PyAny>>) -> PyResult<Duration> {
        match optional_seconds("timeout", timeout)? {
            Some(t) => timeout_duration(t),
            None => Ok(self.timeout),
        }
    }

    /// The result of a call on `store`, or `None` if it failed and this handle answers that as a
    /// miss. The one place a failure can be swallowed: only a store's own failure ever gets here, so
    /// a `Timeout` raised by the caller's code (a clock, a pickle hook) is never taken for this
    /// cache's.
    #[inline]
    fn attempt<T>(
        &self,
        py: Python<'_>,
        store: &Store,
        op: Op,
        now: f64,
        result: Result<T, Error>,
    ) -> PyResult<Option<T>> {
        self.check_maintenance(py, store);
        match result {
            Ok(value) => Ok(Some(value)),
            Err(error) => self.store_failed(py, store, op, now, error).map(|()| None),
        }
    }

    /// Logs a background maintenance failure waiting on `store`, if there is one: one relaxed load
    /// otherwise, on every single-key call (plan 28, decision 16).
    #[inline]
    fn check_maintenance(&self, py: Python<'_>, store: &Store) {
        if let Some(message) = store.take_maintenance_warning() {
            self.report_maintenance(py, &message);
        }
    }

    /// Logs a background maintenance failure, once per streak, on the `diskcache_oxide` logger.
    #[cold]
    #[inline(never)]
    fn report_maintenance(&self, py: Python<'_>, message: &str) {
        let _ = logger(py).and_then(|log| {
            let kwargs = pyo3::types::PyDict::new(py);
            let extra = pyo3::types::PyDict::new(py);
            extra.set_item("directory", self.directory.as_str())?;
            kwargs.set_item("extra", extra)?;
            log.call_method(
                "warning",
                ("background maintenance failed on the cache at %s: %s", self.directory.as_str(), message),
                Some(&kwargs),
            )
        });
    }

    /// `Ok` if `error` was swallowed and counted, or the exception to raise: it isn't durable, it's a
    /// bug rather than an outage, or this thread holds a transaction on `store`, whose atomicity a
    /// dropped write would break.
    #[cold]
    #[inline(never)]
    fn store_failed(&self, py: Python<'_>, store: &Store, op: Op, now: f64, error: Error) -> PyResult<()> {
        if matches!(error, Error::Timeout { .. }) {
            OWN_TIMEOUT.with(|o| o.set(true));
        }
        let Some(failures) = self.failures.as_deref() else { return Err(to_py_err(error)) };
        // Under `retry=True` a `Timeout` is the call's to retry, not an outage to answer (plan 24).
        let retried = matches!(error, Error::Timeout { .. }) && RETRYING.with(Cell::get);
        if !error.is_operational() || store.held_by_this_thread() || retried {
            return Err(to_py_err(error));
        }
        failures.record(py, op, now, &error, &self.directory)
    }

    // -- the routed operations: one key, on the store `handle` names ------------------------------
    //
    // `Cache` passes its one store; `FanoutCache` the shard the key hashes to. The key is already
    // validated (D-004): everything after that is here, so both behave exactly alike.

    fn get(
        &self,
        py: Python<'_>,
        handle: &StoreHandle,
        key: Key<'_>,
        default: Option<Py<PyAny>>,
        wants: Wants,
    ) -> PyResult<Py<PyAny>> {
        let now = self.now(py)?;
        match self.lookup(py, handle, key, now, wants.tag)? {
            Some((value, expires, tag)) => wants.answer(py, value, expires, tag.as_ref()),
            None => wants.answer(py, default.unwrap_or_else(|| py.None()), None, None),
        }
    }

    /// `cache[key]`: `name` is `key` validated; a miss raises `KeyError(key)`.
    fn get_item(
        &self,
        py: Python<'_>,
        handle: &StoreHandle,
        key: &Bound<'_, PyAny>,
        name: Key<'_>,
    ) -> PyResult<Py<PyAny>> {
        let now = self.now(py)?;
        match self.lookup(py, handle, name, now, false)? {
            Some((value, ..)) => Ok(value),
            None => Err(PyKeyError::new_err(key.clone().unbind())),
        }
    }

    fn contains(&self, py: Python<'_>, handle: &StoreHandle, key: Key<'_>) -> PyResult<bool> {
        let now = self.now(py)?;
        let found = handle.run(self.timeout, |timeout| handle.store.contains(timeout, key, now));
        Ok(self.attempt(py, &handle.store, Op::Contains, now, found)?.unwrap_or(false))
    }

    /// `set` and `add`'s value and `expire`, checked and encoded.
    fn encode_value<'py>(
        &self,
        py: Python<'py>,
        value: &Bound<'py, PyAny>,
        expire: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<(codec::Encoded<'py>, Option<f64>)> {
        let expire = optional_seconds("expire", expire)?;
        Ok((self.codec.encode(py, value)?, expire))
    }

    /// `value` was encoded by [`HandleConfig::encode_value`], once, outside any retry: a retried
    /// round re-runs only the store's work, not the encoder or a registered type's hooks.
    #[allow(clippy::too_many_arguments)]
    fn set(
        &self,
        py: Python<'_>,
        handle: &StoreHandle,
        key: Key<'_>,
        encoded: &codec::Encoded<'_>,
        expire: Option<f64>,
        tag: Option<Tag<'_>>,
        compress: Compress,
    ) -> PyResult<bool> {
        let value = stored_or_packed(&encoded.payload, encoded.mode.as_u8(), compress, &handle.store)?;
        let now = self.now(py)?;
        let timeout = self.timeout;
        let stored = released_if(py, value.spills(), || {
            handle.run(timeout, |timeout| handle.store.set_tagged(timeout, key, value, expire, tag, now))
        });
        Ok(self.attempt(py, &handle.store, Op::Set, now, stored)?.unwrap_or(false))
    }

    /// `value` was encoded by [`HandleConfig::encode_value`], once, outside any retry: a retried
    /// round re-runs only the store's work, not the encoder or a registered type's hooks.
    #[allow(clippy::too_many_arguments)]
    fn add(
        &self,
        py: Python<'_>,
        handle: &StoreHandle,
        key: Key<'_>,
        encoded: &codec::Encoded<'_>,
        expire: Option<f64>,
        tag: Option<Tag<'_>>,
        compress: Compress,
    ) -> PyResult<bool> {
        let value = stored_or_packed(&encoded.payload, encoded.mode.as_u8(), compress, &handle.store)?;
        let now = self.now(py)?;
        // A large `add` first asks, without waiting, whether the key is live (plan 37, decision 4): if
        // it is, nothing is written, and the call pays for no file and no release. On this thread's
        // own transaction it sees its uncommitted writes; behind a fork, a full pool or a lock, or on
        // a closed handle, it learns nothing, counts no timeout, and the `add` goes on as before.
        if value.spills()
            && !handle.closed.load(Ordering::Acquire)
            && handle.store.contains_now(self.timeout, key, now) == Some(true)
        {
            return Ok(self.attempt(py, &handle.store, Op::Add, now, Ok(false))?.unwrap_or(false));
        }
        let timeout = self.timeout;
        let added = released_if(py, value.spills(), || {
            handle.run(timeout, |timeout| handle.store.add_tagged(timeout, key, value, expire, tag, now))
        });
        Ok(self.attempt(py, &handle.store, Op::Add, now, added)?.unwrap_or(false))
    }

    fn delete(&self, py: Python<'_>, handle: &StoreHandle, key: Key<'_>) -> PyResult<bool> {
        let now = self.now(py)?;
        let deleted = handle.run(self.timeout, |timeout| handle.store.delete(timeout, key, now));
        Ok(self.attempt(py, &handle.store, Op::Delete, now, deleted)?.unwrap_or(false))
    }

    fn pop(
        &self,
        py: Python<'_>,
        handle: &StoreHandle,
        key: Key<'_>,
        default: Option<Py<PyAny>>,
        wants: Wants,
    ) -> PyResult<Py<PyAny>> {
        let now = self.now(py)?;
        // In a child that can't use this cache (D-020), fail before the read rather than at its lease.
        let ready = handle.run(self.timeout, |timeout| handle.store.check_usable().map(|()| timeout));
        let popped = match self.attempt(py, &handle.store, Op::Pop, now, ready)? {
            Some(timeout) => self.pop_value(py, handle, key, now, timeout, wants.tag)?,
            None => None,
        };
        match popped {
            Some((value, expires, tag)) => wants.answer(py, value, expires, tag.as_ref()),
            None => wants.answer(py, default.unwrap_or_else(|| py.None()), None, None),
        }
    }

    fn touch(
        &self,
        py: Python<'_>,
        handle: &StoreHandle,
        key: Key<'_>,
        expire: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<bool> {
        let expire = optional_seconds("expire", expire)?;
        let now = self.now(py)?;
        let touched = handle.run(self.timeout, |timeout| handle.store.touch(timeout, key, expire, now));
        Ok(self.attempt(py, &handle.store, Op::Touch, now, touched)?.unwrap_or(false))
    }

    fn lookup(
        &self,
        py: Python<'_>,
        handle: &StoreHandle,
        key: Key<'_>,
        now: f64,
        with_tag: bool,
    ) -> PyResult<Option<Found>> {
        let store = &*handle.store;
        let read = handle.run(self.timeout, |timeout| self.read_row(py, store, timeout, key, now, with_tag));
        // `stats()`: a durable outage answered as a miss counts as nothing, as diskcache's `Timeout`.
        let hit = match self.attempt(py, store, Op::Get, now, read)? {
            Some(Some(hit)) => hit,
            Some(None) => {
                store.stats().record(false);
                return Ok(None);
            }
            None => return Ok(None),
        };
        match hit.value {
            Ok(value) => {
                store.stats().record(true);
                Ok(Some((value, hit.expire_time, hit.tag)))
            }
            Err((mode, e)) => {
                // A value that can't be decoded and is answered as a miss counts as one.
                self.decode_failed(py, store, handle.shard, key, Op::Get, mode, e, Row::Stored(hit.version))?;
                store.stats().record(false);
                Ok(None)
            }
        }
    }

    /// The live value of `key` in `store`, decoded, or the decode error with the row's mode. A store
    /// failure is the outer `Err`, so the decode policy never sees one.
    #[inline]
    fn read_row(
        &self,
        py: Python<'_>,
        store: &Store,
        timeout: Duration,
        key: Key<'_>,
        now: f64,
        with_tag: bool,
    ) -> Result<Option<Decoded>, Error> {
        let codec = &self.codec;
        store.get_decoded(timeout, key, now, with_tag, |mode| codec.refuses(mode), Direct { py, codec })
    }

    /// `pop`, with a miss as `None`. Reads and decodes as `get` does, with no write lock and with
    /// pickle hooks running where a `get`'s run, then deletes exactly that version, so a value it
    /// can't read stays. A caller that loses the delete to another writer reads again, and after
    /// `OPTIMISTIC_ATTEMPTS` of those takes the locked `Store::pop`, which can't starve.
    ///
    /// The whole call shares one deadline and the caller's one clock reading, so losing races and
    /// slow hooks can't stretch it to many times the cache's timeout. A race lost after that deadline
    /// raises `Timeout` and deletes nothing: the fallback removes before it decodes, so it's only for
    /// a caller that really lost `OPTIMISTIC_ATTEMPTS` times, not one that ran out of time.
    ///
    /// On a durable handle a store failure is a miss. That includes a failed delete after a clean
    /// decode: the row is still there, so returning the value could deliver it twice.
    fn pop_value(
        &self,
        py: Python<'_>,
        handle: &StoreHandle,
        key: Key<'_>,
        now: f64,
        timeout: Duration,
        with_tag: bool,
    ) -> PyResult<Option<Found>> {
        let (store, shard) = (&*handle.store, handle.shard);
        let deadline = lockwait::deadline_after(Instant::now(), timeout);
        let left = || deadline.saturating_duration_since(Instant::now());
        for _ in 0..spill::OPTIMISTIC_ATTEMPTS {
            let read = self.read_row(py, store, left(), key, now, with_tag);
            let Some(Some(hit)) = self.pop_attempt(py, store, now, read)? else { return Ok(None) };
            match hit.value {
                Ok(value) => {
                    let deleted = store.delete_version(left(), hit.version);
                    match self.pop_attempt(py, store, now, deleted)? {
                        Some(true) => return Ok(Some((value, hit.expire_time, hit.tag))),
                        Some(false) => {}
                        None => return Ok(None),
                    }
                }
                Err((mode, e)) => {
                    if self.pop_failed(py, store, shard, key, now, mode, e, hit.version, left())? {
                        return Ok(None);
                    }
                }
            }
            if left().is_zero() {
                self.pop_attempt(py, store, now, Err::<(), _>(Error::Timeout { seconds: 0.0 }))?;
                return Ok(None);
            }
        }
        let codec = &self.codec;
        let refuse = |mode| codec.refuses(mode);
        let removed = store.pop_tagged(left(), key, now, with_tag, refuse);
        match self.pop_attempt(py, store, now, removed)? {
            None | Some(Pop::Missing) => Ok(None),
            Some(Pop::Removed(popped)) => match decode_value(py, codec, popped.mode, popped.value_ref()) {
                Ok(value) => Ok(Some((value, popped.expire_time, popped.tag))),
                Err(e) => {
                    self.decode_failed(py, store, shard, key, Op::Pop, popped.mode, e, Row::Removed).map(|()| None)
                }
            },
            Some(Pop::Refused { mode }) => {
                let e = codec::refusal(mode);
                self.decode_failed(py, store, shard, key, Op::Pop, mode, e, Row::Kept).map(|()| None)
            }
        }
    }

    // -- the queue calls (plan 24, release 4) ---------------------------------------------------

    /// `push`: the value encoded once, outside any retry; the new key, or None when a durable handle
    /// answers an outage (the item was never stored).
    #[allow(clippy::too_many_arguments)]
    fn push(
        &self,
        py: Python<'_>,
        handle: &StoreHandle,
        range: &QueueRange,
        side: Side,
        encoded: &codec::Encoded<'_>,
        expire: Option<f64>,
        tag: Option<Tag<'_>>,
    ) -> PyResult<Py<PyAny>> {
        // By the cache's settings, as a `set` that names no `compress` goes.
        let value = stored_or_packed(&encoded.payload, encoded.mode.as_u8(), Compress::Stored, &handle.store)?;
        let now = self.now(py)?;
        let timeout = self.timeout;
        let pushed = released_if(py, value.spills(), || {
            handle.run(timeout, |timeout| handle.store.push(timeout, range, side, value, expire, tag, now))
        });
        match self.attempt(py, &handle.store, Op::Push, now, pushed)? {
            Some(key) => codec::key::decode_owned(py, &key),
            None => Ok(py.None()),
        }
    }

    /// `peek` and `peekitem`: the live item at `position` with its key, decoded, or `None`. Writes only
    /// what `get` would (D-055), and counts nothing in `stats()`. A value that can't be decoded goes
    /// through the decode policy as `get`'s does: one no build could read is removed without waiting,
    /// and the read goes on to the next item; one that stays is a miss.
    fn peek_at(
        &self,
        py: Python<'_>,
        handle: &StoreHandle,
        position: Position<'_>,
        with_tag: bool,
    ) -> PyResult<Option<Item>> {
        let now = self.now(py)?;
        let (store, codec) = (&*handle.store, &self.codec);
        let op = match position {
            Position::Head(..) => Op::Peek,
            Position::Item { .. } => Op::PeekItem,
        };
        // The version whose decode last failed as unreadable: read again once it's been removed, and
        // stop at a miss if it comes back (its removal had to be skipped).
        let mut failed: Option<Version> = None;
        loop {
            let read = handle.run(self.timeout, |timeout| {
                let refuse = |mode| codec.refuses(mode);
                let decode =
                    |mode: i64, value: ValueRef<'_>| Ok(decode_value(py, codec, mode, value).map_err(|e| (mode, e)));
                match position {
                    Position::Head(range, side) => store.peek(timeout, range, side, now, with_tag, refuse, decode),
                    Position::Item { last } => store.peekitem(timeout, last, now, with_tag, refuse, decode),
                }
            });
            let Some(Some(hit)) = self.attempt(py, store, op, now, read)? else { return Ok(None) };
            let Some(key) = hit.key else { return Ok(None) };
            match hit.value {
                Ok(value) => return Ok(Some((key, value, hit.expire_time, hit.tag))),
                Err((mode, e)) => {
                    let unreadable = matches!(self.classify(py, store, mode, &e), Failure::Unreadable);
                    self.decode_failed(py, store, handle.shard, key.as_key(), op, mode, e, Row::Stored(hit.version))?;
                    if !unreadable || failed == Some(hit.version) {
                        return Ok(None);
                    }
                    failed = Some(hit.version);
                }
            }
        }
    }

    /// `pull` (decisions 23 and 25, D-056): read and decode the head as `peek` does, then delete
    /// exactly that version, so an item this process can't read stays queued on every path: there is
    /// no remove-then-decode fallback. A head lost to another puller means read the new one (each loss
    /// is another puller's progress), pausing briefly with the interpreter released after
    /// [`PULL_QUICK_LOSSES`] losses in a row; a puller that keeps losing until the deadline raises
    /// `Timeout` and has taken nothing. An item no build could read is removed and reported, and the
    /// pull goes on to the next, so a miss still means an empty queue; a head that stays (foreign,
    /// refused, a hook's failure) is a miss or an error by the decode policy.
    fn pull(
        &self,
        py: Python<'_>,
        handle: &StoreHandle,
        range: &QueueRange,
        side: Side,
        default: Py<PyAny>,
        wants: Wants,
    ) -> PyResult<Py<PyAny>> {
        let now = self.now(py)?;
        // In a child that can't use this cache (D-020), fail before the read rather than at its lease.
        let ready = handle.run(self.timeout, |timeout| handle.store.check_usable().map(|()| timeout));
        let found = match self.attempt(py, &handle.store, Op::Pull, now, ready)? {
            Some(timeout) => self.pull_item(py, handle, range, side, now, timeout, wants.tag)?,
            None => None,
        };
        self.queue_answer(py, found, default, wants)
    }

    #[allow(clippy::too_many_arguments)]
    fn pull_item(
        &self,
        py: Python<'_>,
        handle: &StoreHandle,
        range: &QueueRange,
        side: Side,
        now: f64,
        timeout: Duration,
        with_tag: bool,
    ) -> PyResult<Option<Item>> {
        let (store, shard, codec) = (&*handle.store, handle.shard, &self.codec);
        let deadline = lockwait::deadline_after(Instant::now(), timeout);
        let left = || deadline.saturating_duration_since(Instant::now());
        let mut losses: u32 = 0;
        loop {
            let read = store.peek(
                left(),
                range,
                side,
                now,
                with_tag,
                |mode| codec.refuses(mode),
                |mode, value| Ok(decode_value(py, codec, mode, value).map_err(|e| (mode, e))),
            );
            let Some(Some(hit)) = self.pull_attempt(py, store, now, read)? else { return Ok(None) };
            let Some(key) = hit.key else { return Ok(None) };
            let lost = match hit.value {
                Ok(value) => match self.pull_attempt(py, store, now, store.delete_version(left(), hit.version))? {
                    Some(true) => return Ok(Some((key, value, hit.expire_time, hit.tag))),
                    Some(false) => true,
                    None => return Ok(None),
                },
                Err((mode, e)) if !matches!(self.classify(py, store, mode, &e), Failure::Unreadable) => {
                    // Stays for whoever can read it: nothing this puller can take.
                    self.decode_failed(py, store, shard, key.as_key(), Op::Pull, mode, e, Row::Stored(hit.version))?;
                    return Ok(None);
                }
                Err((mode, e)) => match self.pull_attempt(py, store, now, store.delete_version(left(), hit.version))? {
                    // Removed and reported; then the next item.
                    Some(true) => {
                        self.decode_failed(py, store, shard, key.as_key(), Op::Pull, mode, e, Row::Removed)?;
                        false
                    }
                    Some(false) => true,
                    None => {
                        self.decode_failed(
                            py,
                            store,
                            shard,
                            key.as_key(),
                            Op::Pull,
                            mode,
                            e,
                            Row::Stored(hit.version),
                        )?;
                        return Ok(None);
                    }
                },
            };
            if lost {
                // Only a lost race is out of time: after removing an unreadable head the next item
                // is tried even with nothing left (a `timeout` of 0 always has nothing left), since
                // each store call still makes its one attempt and every such round removes a row.
                if left().is_zero() {
                    self.pull_attempt(py, store, now, Err::<(), _>(Error::Timeout { seconds: 0.0 }))?;
                    return Ok(None);
                }
                losses += 1;
                if losses > PULL_QUICK_LOSSES {
                    pull_backoff(py, losses, left())?;
                }
            } else {
                losses = 0;
            }
        }
    }

    /// [`HandleConfig::attempt`] for a store call during `pull`.
    fn pull_attempt<T>(
        &self,
        py: Python<'_>,
        store: &Store,
        now: f64,
        result: Result<T, Error>,
    ) -> PyResult<Option<T>> {
        self.attempt(py, store, Op::Pull, now, result.map_err(|e| self.whole_timeout(e)))
    }

    /// A queue call's answer in diskcache's shapes: `(key, value)`, widened with `expire_time` and
    /// `tag`; `default` (widened to match) for none.
    fn queue_answer(
        &self,
        py: Python<'_>,
        found: Option<Item>,
        default: Py<PyAny>,
        wants: Wants,
    ) -> PyResult<Py<PyAny>> {
        let _ = self;
        match found {
            Some((key, value, expires, tag)) => {
                let pair = PyTuple::new(py, [codec::key::decode_owned(py, &key)?, value])?.into_any().unbind();
                wants.answer(py, pair, expires, tag.as_ref())
            }
            None => wants.answer(py, default, None, None),
        }
    }

    /// [`HandleConfig::attempt`] for a store call during `pop`.
    fn pop_attempt<T>(&self, py: Python<'_>, store: &Store, now: f64, result: Result<T, Error>) -> PyResult<Option<T>> {
        self.attempt(py, store, Op::Pop, now, result.map_err(|e| self.whole_timeout(e)))
    }

    /// A store failure during `pop`. A timeout names the cache's timeout: the store only knows the
    /// part of it that was left.
    fn whole_timeout(&self, error: Error) -> Error {
        match error {
            Error::Timeout { .. } => Error::Timeout { seconds: self.timeout.as_secs_f64() },
            other => other,
        }
    }

    /// The value `pop` read as `version` failed to decode with `e`. Returns whether the `pop` is over
    /// as a miss; `false` means another writer replaced or removed that version first, so read again.
    ///
    /// An unreadable value goes under every policy, waiting for the write lock as any `pop` does,
    /// before the error is raised or reported. If that delete fails, its error is raised with `e` as
    /// its cause, unless this handle answers it as a miss: then the row stays and `e` goes through the
    /// decode policy. A foreign value, or an error that isn't about the stored bytes, keeps the row.
    #[allow(clippy::too_many_arguments)]
    fn pop_failed(
        &self,
        py: Python<'_>,
        store: &Store,
        shard: usize,
        key: Key<'_>,
        now: f64,
        mode: i64,
        e: PyErr,
        version: Version,
        timeout: Duration,
    ) -> PyResult<bool> {
        if !matches!(self.classify(py, store, mode, &e), Failure::Unreadable) {
            return self.decode_failed(py, store, shard, key, Op::Pop, mode, e, Row::Stored(version)).map(|()| true);
        }
        match store.delete_version(timeout, version) {
            Ok(true) => self.decode_failed(py, store, shard, key, Op::Pop, mode, e, Row::Removed).map(|()| true),
            Ok(false) => Ok(false),
            Err(error) => match self.store_failed(py, store, Op::Pop, now, self.whole_timeout(error)) {
                Ok(()) => {
                    self.decode_failed(py, store, shard, key, Op::Pop, mode, e, Row::Stored(version)).map(|()| true)
                }
                Err(error) => {
                    error.set_cause(py, Some(e));
                    Err(error)
                }
            },
        }
    }

    /// A value of `key` in `store` failed to decode with `e`. Under `on_decode_error='raise'`, or for
    /// an error that isn't about the stored bytes, returns `e`. Otherwise the read is a miss: an
    /// unreadable row is deleted (exactly that version, without waiting), a foreign one is left for
    /// whoever can read it, and the failure is reported, once per stored version for a row that
    /// stays. Runs with no connection of its own held; inside a pickle hook of an outer read, that
    /// read's connection is still held, so a slow report delays forks and checkpoints for as long.
    #[allow(clippy::too_many_arguments)]
    fn decode_failed(
        &self,
        py: Python<'_>,
        store: &Store,
        shard: usize,
        key: Key<'_>,
        op: Op,
        mode: i64,
        e: PyErr,
        row: Row,
    ) -> PyResult<()> {
        if matches!(self.on_decode_error, DecodePolicy::Raise) {
            return Err(e);
        }
        let failure = self.classify(py, store, mode, &e);
        if matches!(failure, Failure::Transient)
            && let Some(failures) = &self.failures
        {
            failures.count_hook_outage(op, e.is_instance_of::<PyTimeoutError>(py));
        }
        let (outcome, stays) = match (failure, row) {
            (Failure::Passthrough, _) => return Err(e),
            (Failure::Transient, Row::Stored(version)) => {
                ("left in place, since the error may not last", Some(version))
            }
            (Failure::Transient, Row::Kept) => ("left in place, since the error may not last", None),
            (Failure::Unreadable, Row::Removed) => ("deleted", None),
            (Failure::Foreign | Failure::Transient, Row::Removed) => {
                ("deleted, since pop lost too many races and had to remove it first", None)
            }
            (Failure::Foreign | Failure::Unreadable, Row::Kept) => ("left in place", None),
            (Failure::Foreign, Row::Stored(version)) => {
                ("left in place for a version or host that can read it", Some(version))
            }
            (Failure::Unreadable, Row::Stored(version)) => match store.delete_version_nowait(version) {
                VersionDelete::Removed => ("deleted", None),
                VersionDelete::Gone => ("already replaced", None),
                VersionDelete::Skipped => (
                    "not deleted now (it would have had to wait, or a transaction is open); a later read retries",
                    Some(version),
                ),
            },
        };
        // A row that stays fails again on every read: a newer peer's values during a deploy can
        // be read thousands of times a second. Report each stored version once.
        // Inside another report nothing is reported (see `report_decode_error`), so don't mark the
        // version as reported either: a later top-level read must still report it.
        if REPORTING.get() {
            return Ok(());
        }
        if let Some(version) = stays
            && !self.first_report(shard, version)
        {
            return Ok(());
        }
        self.report_decode_error(py, key, e, outcome);
        Ok(())
    }

    /// What kind of decode failure `e` is on this handle. A durable handle takes a pickle hook's
    /// `OSError` (`Timeout` included) or `RecursionError` as an outage: a miss with the row kept, so
    /// the request doesn't fail. Not inside this thread's own transaction on `store`, which raises as
    /// any failure there does.
    fn classify(&self, py: Python<'_>, store: &Store, mode: i64, e: &PyErr) -> Failure {
        match classify(py, mode, e) {
            Failure::Passthrough
                if self.failures.is_some()
                    && (e.is_instance_of::<PyOSError>(py) || e.is_instance_of::<PyRecursionError>(py))
                    && !store.held_by_this_thread() =>
            {
                Failure::Transient
            }
            failure => failure,
        }
    }

    /// True the first time `version` of shard `shard` is reported by this handle (remembering at
    /// most `REPORTED_VERSIONS`, then starting over).
    fn first_report(&self, shard: usize, version: Version) -> bool {
        let mut reported = self.reported.lock().unwrap_or_else(PoisonError::into_inner);
        if reported.len() >= REPORTED_VERSIONS {
            reported.clear();
        }
        reported.insert((shard, version))
    }

    /// Logs a decode failure, or hands it to the `on_decode_error` callable. Never raises: a report
    /// that fails is logged. A decode failure inside a report (the callable, or a logging handler,
    /// reading the same bad key) isn't reported again, so a report can never recurse.
    fn report_decode_error(&self, py: Python<'_>, key: Key<'_>, e: PyErr, outcome: &str) {
        let Some(_reporting) = Reporting::enter() else { return };
        let logged =
            codec::key::decode_key(py, key).and_then(|key| logger(py).map(|log| (log, key))).and_then(|(log, key)| {
                let kwargs = pyo3::types::PyDict::new(py);
                if let DecodePolicy::Report(callback) = &self.on_decode_error {
                    let Err(failed) = callback.bind(py).call1((key.clone_ref(py), e.into_value(py))) else {
                        return Ok(());
                    };
                    kwargs.set_item("exc_info", failed.into_value(py))?;
                    let message = ("on_decode_error callback failed for %r in %s", key, &self.directory);
                    log.call_method("error", message, Some(&kwargs)).map(drop)
                } else {
                    kwargs.set_item("exc_info", e.value(py))?;
                    let message = (
                        "could not decode the value of %r in %s, so it was a miss (%s): %r",
                        key,
                        &self.directory,
                        outcome,
                        e.value(py),
                    );
                    log.call_method("warning", message, Some(&kwargs)).map(drop)
                }
            });
        if let Err(lost) = logged {
            lost.write_unraisable(py, None);
        }
    }

    /// `incr`/`decr`: `name` is `key` validated; a missing key with no default raises
    /// `KeyError(key)`.
    #[allow(clippy::too_many_arguments)]
    fn add_number(
        &self,
        py: Python<'_>,
        handle: &StoreHandle,
        key: &Bound<'_, PyAny>,
        name: Key<'_>,
        Delta(mut delta): Delta,
        IncrDefault(default): IncrDefault,
        negate: bool,
    ) -> PyResult<Py<PyAny>> {
        if negate {
            delta = match delta {
                Number::Int(n) => {
                    Number::Int(n.checked_neg().ok_or_else(|| PyOverflowError::new_err("integer overflow"))?)
                }
                Number::Real(x) => Number::Real(-x),
            };
        }
        let now = self.now(py)?;
        let op = if negate { Op::Decr } else { Op::Incr };
        let store = &*handle.store;
        let stored = handle.run(self.timeout, |timeout| store.incr(timeout, name, delta, default, now));
        self.check_maintenance(py, store);
        let number = match stored {
            Ok(number) => number,
            Err(Error::KeyMissing) => return Err(PyKeyError::new_err(key.clone().unbind())),
            Err(error) => {
                // Answered as a `NullCache` does, so a rate limiter fails open.
                self.store_failed(py, store, op, now, error)?;
                let Some(default) = default else { return Err(PyKeyError::new_err(key.clone().unbind())) };
                default.checked_add(delta).map_err(to_py_err)?
            }
        };
        match number {
            Number::Int(n) => Ok(n.into_pyobject(py)?.into_any().unbind()),
            Number::Real(x) => Ok(PyFloat::new(py, x).into_any().unbind()),
        }
    }
}

impl Drop for Cache {
    /// A cache dropped without `close()`: releases its handle, detached on a large WAL as in
    /// `close()`. Drop runs from the object's deallocation, attached, so `try_attach` always
    /// succeeds, during interpreter shutdown too, where detaching is safe (the release is done
    /// before the thread asks for the interpreter back). Releasing attached when it declines is
    /// only a fallback.
    fn drop(&mut self) {
        if !self.handle.closed.swap(true, Ordering::AcqRel) {
            let store = &self.handle.store;
            let detached = store.closing_on_a_large_wal()
                && Python::try_attach(|py| crate::detach(py, || store.release_handle())).is_some();
            if !detached {
                store.release_handle();
            }
        }
    }
}

impl Cache {
    /// `expire`, `clear` or `cull` with `retry=True`: one snapshot, so the call removes only what was
    /// stored before it started, then rounds of `remove` from it, each with the whole `timeout`,
    /// until one finishes. Returns what every round removed.
    fn remove_retrying(
        &self,
        py: Python<'_>,
        timeout: Duration,
        remove: impl Fn(&Store, Snapshot, Instant) -> Result<u64, Interrupted> + Sync,
    ) -> PyResult<u64> {
        let handle = &self.handle;
        let snapshot = loop {
            let started = Instant::now();
            let taken = crate::detach(py, || {
                handle.run(timeout, |left| handle.store.snapshot_until(lockwait::deadline_after(Instant::now(), left)))
            });
            match taken {
                Ok(snapshot) => break snapshot,
                Err(Error::Timeout { .. }) => pause_before_retry(py, started)?,
                Err(error) => return Err(to_py_err(error)),
            }
        };
        let mut removed = 0;
        loop {
            let started = Instant::now();
            // A `close()` from another thread between rounds: rejoin, as every other call does.
            let left = match crate::detach(py, || handle.ensure_open(timeout)) {
                Ok(left) => left,
                Err(Error::Timeout { .. }) => {
                    pause_before_retry(py, started)?;
                    continue;
                }
                Err(error) => return Err(to_py_err(error)),
            };
            let deadline = lockwait::deadline_after(Instant::now(), left);
            match crate::detach(py, || remove(&handle.store, snapshot, deadline)) {
                Ok(n) => return Ok(removed + n),
                Err(Interrupted { removed: n, error: Error::Timeout { .. } }) => {
                    removed += n;
                    pause_before_retry(py, started)?;
                }
                Err(Interrupted { error, .. }) => return Err(to_py_err(error)),
            }
        }
    }
}

/// `Cache.memoize` and `FanoutCache.memoize`: `diskcache_oxide._memoize.memoize(cache, ...)`. Reads
/// and writes pass `retry=True`, as diskcache's do, except on a durable handle: there `retry` would
/// make an outage wait instead of running the function, which is what `durable=True` is for.
pub(crate) fn memoize_on(
    cache: &Bound<'_, PyAny>,
    name: Option<&Bound<'_, PyAny>>,
    typed: bool,
    expire: Option<&Bound<'_, PyAny>>,
    tag: Option<&Bound<'_, PyAny>>,
    ignore: Option<&Bound<'_, PyAny>>,
    durable: bool,
) -> PyResult<Py<PyAny>> {
    let py = cache.py();
    let ignore = match ignore {
        Some(ignore) => ignore.clone(),
        None => PyTuple::empty(py).into_any(),
    };
    let memoize = py.import("diskcache_oxide._memoize")?.getattr("memoize")?;
    memoize.call1((cache, name, typed, expire, tag, ignore, !durable)).map(Bound::unbind)
}

/// What `__reduce__` returns: `diskcache_oxide._pickling.rebuild` and its arguments.
pub(crate) type Reduced = (Py<PyAny>, (&'static str, Py<pyo3::types::PyDict>));

/// A handle's options as passed, for [`HandleConfig::reopen`]: only those given, so an unpickled
/// handle gets today's defaults for the rest.
pub(crate) struct ReopenOptions<'a, 'py> {
    pub timeout: Option<&'a Bound<'py, PyAny>>,
    pub serializer: &'a str,
    pub pickle: bool,
    pub types: Option<&'a Py<TypeRegistry>>,
    pub clock: Option<&'a Py<PyAny>>,
    pub max_connections: Option<&'a Bound<'py, PyAny>>,
    pub sqlite_cache_size: Option<&'a Bound<'py, PyAny>>,
    pub wal_size_limit: Option<&'a Bound<'py, PyAny>>,
    pub wal_checkpoint: &'a str,
    pub on_decode_error: Option<&'a DecodePolicy>,
    pub durable: bool,
    pub maintenance_interval: Option<&'a Bound<'py, PyAny>>,
}

impl ReopenOptions<'_, '_> {
    pub(crate) fn build(&self, py: Python<'_>, directory: &std::path::Path) -> PyResult<Py<pyo3::types::PyDict>> {
        let d = pyo3::types::PyDict::new(py);
        let absolute = std::path::absolute(directory).unwrap_or_else(|_| directory.to_path_buf());
        d.set_item("directory", absolute)?;
        if let Some(timeout) = self.timeout {
            d.set_item("timeout", timeout)?;
        }
        if self.serializer != "msgpack" {
            d.set_item("serializer", self.serializer)?;
        }
        if self.pickle {
            d.set_item("pickle", true)?;
        }
        if let Some(types) = self.types {
            d.set_item("types", types)?;
        }
        if let Some(clock) = self.clock {
            d.set_item("clock", clock)?;
        }
        for (name, value) in [
            ("max_connections", self.max_connections),
            ("sqlite_cache_size", self.sqlite_cache_size),
            ("wal_size_limit", self.wal_size_limit),
        ] {
            if let Some(value) = value {
                d.set_item(name, value)?;
            }
        }
        if self.wal_checkpoint != "manual" {
            d.set_item("wal_checkpoint", self.wal_checkpoint)?;
        }
        match self.on_decode_error {
            Some(DecodePolicy::Raise) => d.set_item("on_decode_error", "raise")?,
            Some(DecodePolicy::Miss) => d.set_item("on_decode_error", "miss")?,
            Some(DecodePolicy::Report(callback)) => d.set_item("on_decode_error", callback)?,
            None => {}
        }
        if self.durable {
            d.set_item("durable", true)?;
        }
        if let Some(interval) = self.maintenance_interval.filter(|v| !v.is_none()) {
            d.set_item("maintenance_interval", interval)?;
        }
        Ok(d.unbind())
    }
}

/// Which limit a `reset(key, ...)` names, and the value to set (`None` to read it).
pub(crate) enum ResetLimit {
    Size(Option<i64>),
    Cull(Option<i64>),
    Policy(Option<EvictionPolicy>),
    Compress(Option<i32>),
    CompressAll(Option<bool>),
}

impl ResetLimit {
    /// `reset(key, value=ENOVAL, update=True)`'s arguments, checked as the constructor checks them.
    pub(crate) fn parse(key: &str, value: Option<&Bound<'_, PyAny>>, update: bool) -> PyResult<Self> {
        let given = match value {
            Some(v) if !v.is(v.py().import("diskcache_oxide._constants")?.getattr("ENOVAL")?) => Some(v),
            _ => None,
        };
        let parsed = match key {
            "size_limit" => Self::Size(whole("size_limit", given)?),
            "cull_limit" => Self::Cull(whole("cull_limit", given)?),
            _ if key.starts_with("sqlite_") => {
                return Err(PyValueError::new_err(format!(
                    "reset({key:?}) isn't supported: SQLite's settings are per process here (D-023)"
                )));
            }
            "eviction_policy" => Self::Policy(match given {
                Some(v) => Some(parse_policy(v.extract()?)?),
                None => None,
            }),
            "compress" => Self::Compress(parse_level(given)?),
            // `None` reads, as it does for the limits.
            "compress_all" => Self::CompressAll(match given.filter(|v| !v.is_none()) {
                Some(v) => Some(
                    v.cast::<PyBool>()
                        .map(pyo3::types::PyBoolMethods::is_true)
                        .map_err(|_| PyTypeError::new_err("compress_all must be True, False or None"))?,
                ),
                None => None,
            }),
            "statistics" => {
                return Err(PyValueError::new_err("statistics are turned on and off with stats(enable=...)"));
            }
            _ => {
                return Err(PyValueError::new_err(format!(
                    "reset() takes 'size_limit', 'cull_limit', 'eviction_policy', 'compress' or 'compress_all', \
                     not {key:?}"
                )));
            }
        };
        if !update {
            return Err(PyValueError::new_err(
                "reset(..., update=False) isn't supported: these settings have no SQLite pragma to skip",
            ));
        }
        Ok(parsed)
    }

    pub(crate) fn requested(&self) -> Requested {
        match *self {
            Self::Size(value) => {
                Requested { size_limit: value, cull_limit: None, eviction_policy: None, ..Requested::default() }
            }
            Self::Cull(value) => {
                Requested { size_limit: None, cull_limit: value, eviction_policy: None, ..Requested::default() }
            }
            Self::Policy(value) => {
                Requested { size_limit: None, cull_limit: None, eviction_policy: value, ..Requested::default() }
            }
            Self::Compress(value) => Requested { compress: value, ..Requested::default() },
            Self::CompressAll(value) => Requested { compress_all: value, ..Requested::default() },
        }
    }

    /// The setting `reset` returns: an int for a limit, the policy's name for `eviction_policy`.
    pub(crate) fn of(&self, py: Python<'_>, limits: diskcache_oxide_core::open::Limits) -> PyResult<Py<PyAny>> {
        Ok(match self {
            Self::Size(_) => limits.size_limit.into_pyobject(py)?.into_any().unbind(),
            Self::Cull(_) => limits.cull_limit.into_pyobject(py)?.into_any().unbind(),
            Self::Policy(_) => limits.eviction_policy.name().into_pyobject(py)?.into_any().unbind(),
            Self::Compress(_) => limits.compress.into_pyobject(py)?.into_any().unbind(),
            Self::CompressAll(_) => pyo3::types::PyBool::new(py, limits.compress_all).to_owned().into_any().unbind(),
        })
    }

    pub(crate) fn is_read(&self) -> bool {
        matches!(
            self,
            Self::Size(None) | Self::Cull(None) | Self::Policy(None) | Self::Compress(None) | Self::CompressAll(None)
        )
    }
}

/// `check()`'s findings as diskcache returns them: `warnings.WarningMessage` objects, made directly
/// (no `catch_warnings`, which swaps global state and obeys `-W error`), with diskcache's messages.
pub(crate) fn findings_to_warnings(
    py: Python<'_>,
    findings: Vec<diskcache_oxide_core::check::Finding>,
) -> PyResult<Py<pyo3::types::PyList>> {
    use diskcache_oxide_core::check::Finding;
    let warnings = py.import("warnings")?;
    let message_type = warnings.getattr("WarningMessage")?;
    let user = py.get_type::<pyo3::exceptions::PyUserWarning>().into_any();
    let unknown = py.import("diskcache_oxide._warnings")?.getattr("UnknownFileWarning")?;
    let out = pyo3::types::PyList::empty(py);
    for finding in findings {
        let (text, category) = match finding {
            Finding::Integrity(line) => (line, &user),
            Finding::MissingFile { path, .. } => (format!("file not found: {}", path.display()), &user),
            Finding::WrongSize { path, expected, actual, .. } => {
                (format!("wrong file size: {}, {actual} != {expected}", path.display()), &user)
            }
            Finding::BadFilename { name, .. } => (format!("damaged file name in a row: {name:?}"), &user),
            Finding::BadColumn { id, column, found, .. } => {
                (format!("damaged row {id}: its {column} is stored as {found}"), &user)
            }
            Finding::BadKey { id, column, reason, .. } => {
                (format!("damaged row {id}: its {column} can't be read ({reason})"), &user)
            }
            Finding::WrongShard { id, .. } => {
                (format!("misplaced row {id}: its key belongs to another shard, so no lookup finds it"), &user)
            }
            Finding::Reindex { error: None } => ("indexes rebuilt from the table".to_owned(), &user),
            Finding::Reindex { error: Some(error) } => {
                (format!("the indexes couldn't be rebuilt, so nothing was repaired: {error}"), &user)
            }
            Finding::UnknownFile { path, .. } => (format!("unknown file: {}", path.display()), &unknown),
            Finding::Count { stored, actual, .. } => {
                (format!("Settings.count != COUNT(Cache.key); {stored} != {actual}"), &user)
            }
            Finding::Size { stored, actual, .. } => {
                (format!("Settings.size != SUM(Cache.size); {stored} != {actual}"), &user)
            }
            Finding::BadState { column, found, .. } => {
                (format!("damaged cache state: its {column} is stored as {found}"), &user)
            }
        };
        let message = category.call1((text,))?;
        out.append(message_type.call1((message, category, "diskcache_oxide", 0))?)?;
    }
    Ok(out.unbind())
}

/// A lazy iterator over a cache's keys, one page per fetch.
#[pyclass(frozen, module = "diskcache_oxide")]
pub(crate) struct KeyIterator {
    cache: Py<Cache>,
    order: Order,
    prefix: Option<String>,
    state: Mutex<IterState>,
}

#[derive(Default)]
struct IterState {
    buffer: VecDeque<OwnedKey>,
    cursor: Cursor,
    done: bool,
}

impl KeyIterator {
    fn new(cache: Py<Cache>, order: Order, prefix: Option<String>) -> Self {
        Self { cache, order, prefix, state: Mutex::new(IterState::default()) }
    }
}

#[pymethods]
impl KeyIterator {
    /// Lets the garbage collector see the cache it holds: an iterator kept by something the cache
    /// refers to (its `clock` or `on_decode_error`) would otherwise leak both, with the handle open.
    fn __traverse__(&self, visit: PyVisit<'_>) -> Result<(), PyTraverseError> {
        visit.call(&self.cache)
    }

    fn __iter__(slf: Py<Self>) -> Py<Self> {
        slf
    }

    fn __next__(&self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        // Never wait for the state while attached: its holder may be waiting for a pending fork
        // with the interpreter released, and could then never get it back (the gate's rules).
        // Another thread inside `next()` is an error instead, as for a generator (upstream's
        // iterators are generators).
        let mut state = match self.state.try_lock() {
            Ok(state) => state,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => return Err(PyValueError::new_err("iterator already executing")),
        };
        if let Some(key) = state.buffer.pop_front() {
            return codec::key::decode_owned(py, &key).map(Some);
        }
        if state.done {
            return Ok(None);
        }
        let cache = self.cache.get();
        // Each page hides what has expired by the time it's read (D-060).
        let now = cache.config.now(py)?;
        let (keys, next) = cache
            .handle
            .run(cache.config.timeout, |timeout| {
                cache.handle.store.keys_page(timeout, self.order, self.prefix.as_deref(), &state.cursor, now)
            })
            .map_err(to_py_err)?;
        if keys.is_empty() {
            state.done = true;
            return Ok(None);
        }
        state.cursor = next;
        state.buffer.extend(keys);
        state.buffer.pop_front().map(|key| codec::key::decode_owned(py, &key)).transpose()
    }
}

/// Where a [`Transaction`] is. Only `__enter__` leaves `Ready`, and `Done` is final.
#[derive(Debug)]
enum TxState {
    /// Not entered yet.
    Ready,
    /// `__enter__` is beginning the transaction, with the mutex released: any other `__enter__` or
    /// `__exit__` meanwhile raises.
    Entering,
    /// This `Transaction` holds the store's write transaction.
    Held(HeldTransaction),
    /// Entered on a thread already holding a transaction on this store: it joined that one, and
    /// its exit neither commits nor rolls back.
    PassThrough,
    /// An `__exit__` is committing or rolling back, with the mutex released. Another exit with no
    /// exception waits (on `ended`) for the outcome; one with an exception returns at once.
    Ending,
    /// Exited. `committed` is true only for a commit that returned `Ok`, and for a pass-through: an
    /// exit with no exception raises `TransactionAborted` unless it's true.
    Done { committed: bool },
}

impl TxState {
    fn name(&self) -> &'static str {
        match self {
            Self::Ready => "Ready",
            Self::Entering => "Entering",
            Self::Held(_) => "Held",
            Self::PassThrough => "PassThrough",
            Self::Ending => "Ending",
            Self::Done { committed: true } => "Done(committed)",
            Self::Done { committed: false } => "Done(rolled back)",
        }
    }
}

/// What a [`Transaction`] holds its store's transaction for: a `Cache`, or one shard of a
/// `FanoutCache`. Either way it's one store, and `__enter__` hands back the cache object itself.
enum TxCache {
    Plain(Py<Cache>),
    Shard(Py<FanoutCache>, usize),
}

impl TxCache {
    fn handle(&self) -> &StoreHandle {
        match self {
            Self::Plain(cache) => &cache.get().handle,
            Self::Shard(cache, shard) => cache.get().shard_handle(*shard),
        }
    }

    fn config(&self) -> &HandleConfig {
        match self {
            Self::Plain(cache) => &cache.get().config,
            Self::Shard(cache, _) => cache.get().config(),
        }
    }

    fn object(&self, py: Python<'_>) -> Py<PyAny> {
        match self {
            Self::Plain(cache) => cache.clone_ref(py).into_any(),
            Self::Shard(cache, _) => cache.clone_ref(py).into_any(),
        }
    }

    fn traverse(&self, visit: &PyVisit<'_>) -> Result<(), PyTraverseError> {
        match self {
            Self::Plain(cache) => visit.call(cache),
            Self::Shard(cache, _) => visit.call(cache),
        }
    }
}

/// The context manager returned by `Cache.transact()` and `FanoutCache.transact(key=...)`.
/// Single use: it's entered once and exited once. It may be exited on another thread (D-031).
#[pyclass(frozen, module = "diskcache_oxide")]
pub(crate) struct Transaction {
    cache: TxCache,
    /// Retry a `BEGIN` that timed out, between attempts checking for signals.
    retry: bool,
    /// Taken attached, and never held across `begin_hold` or `finish`, which wait detached:
    /// `Entering` and `Ending` keep a second caller out meanwhile.
    state: Mutex<TxState>,
    /// Notified when `Ending` becomes `Done`.
    ended: Condvar,
    /// The process generation `__enter__` began in, plus one (0 until then), and never cleared:
    /// the transaction is single use. Read without the mutex, see [`Transaction::crossed_a_fork`].
    entered_in: AtomicU64,
}

impl Transaction {
    fn new(cache: Py<Cache>, retry: bool) -> Self {
        Self::with(TxCache::Plain(cache), retry)
    }

    /// A transaction on one shard of a `FanoutCache`.
    fn on_shard(cache: Py<FanoutCache>, shard: usize, retry: bool) -> Self {
        Self::with(TxCache::Shard(cache, shard), retry)
    }

    fn with(cache: TxCache, retry: bool) -> Self {
        Self { cache, retry, state: Mutex::new(TxState::Ready), ended: Condvar::new(), entered_in: AtomicU64::new(0) }
    }

    /// Whether this process was forked after the transaction was entered: it is then the parent's
    /// (D-020). Another thread may have been ending it at the fork, or waiting for that end, and
    /// neither exists here: the end never finishes, and the state mutex may have been inherited
    /// locked (`wait_for_end` holds it detached, also for a moment after the end is done). So this
    /// is checked before the mutex is touched, and the mutex is then only ever tried
    /// ([`Transaction::state_after_fork`]). In a child whose after-fork hook hasn't run yet
    /// (another library's got there first) the generation is brought up to date first.
    fn crossed_a_fork(&self) -> bool {
        let entered_in = self.entered_in.load(Ordering::Acquire);
        if entered_in == 0 {
            return false;
        }
        gate::catch_up_in_child();
        entered_in != gate::generation().wrapping_add(1)
    }

    fn lock_state(&self) -> std::sync::MutexGuard<'_, TxState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The state in a process forked after the transaction was entered, without waiting: `None` if
    /// the mutex is locked, which there means a thread of the parent's held it at the fork. Two of
    /// the child's own threads on one inherited transaction can meet here too; the loser then reads
    /// it as lost to the fork, which is the answer for every such transaction but one fully ended
    /// before the fork on a cache the child can still use.
    fn state_after_fork(&self) -> Option<std::sync::MutexGuard<'_, TxState>> {
        match self.state.try_lock() {
            Ok(state) => Some(state),
            Err(std::sync::TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
            Err(std::sync::TryLockError::WouldBlock) => None,
        }
    }

    /// Begins the transaction, or joins the one this thread already holds on the store. Never
    /// through `attempt`, so a durable handle raises rather than swallowing a failed `BEGIN`.
    fn begin(&self, py: Python<'_>) -> PyResult<TxState> {
        // A shard's transaction refuses to start while this thread holds another shard's (M3).
        if let TxCache::Shard(cache, shard) = &self.cache
            && Store::any_held_in_process()
        {
            cache.get().refuse_other_shards(*shard)?;
        }
        let (handle, timeout) = (self.cache.handle(), self.cache.config().timeout);
        // Per store, so a second handle on the directory passes through too. An inherited
        // transaction doesn't count: a child's `begin_hold` then refuses (D-020).
        if handle.store.held_by_this_thread() {
            return Ok(TxState::PassThrough);
        }
        loop {
            let started = Instant::now();
            let began = crate::detach(py, || handle.run(timeout, |timeout| handle.store.begin_hold(timeout)));
            match began {
                Ok(held) => return Ok(TxState::Held(held)),
                Err(Error::Timeout { .. }) if self.retry => pause_before_retry(py, started)?,
                Err(error) => return Err(to_py_err(error)),
            }
        }
    }
}

impl Transaction {
    /// Waits, detached, up to the cache's `timeout` for another thread's end to finish, and returns
    /// whether it committed, or `None` if it's still running.
    fn wait_for_end(&self, py: Python<'_>) -> Option<bool> {
        let timeout = self.cache.config().timeout;
        crate::detach(py, || {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let (state, _) = self
                .ended
                .wait_timeout_while(state, timeout, |s| matches!(s, TxState::Ending))
                .unwrap_or_else(PoisonError::into_inner);
            match *state {
                TxState::Done { committed } => Some(committed),
                _ => None,
            }
        })
    }
}

#[pymethods]
impl Transaction {
    fn __traverse__(&self, visit: PyVisit<'_>) -> Result<(), PyTraverseError> {
        self.cache.traverse(&visit)
    }

    fn __repr__(&self) -> String {
        // Never a wait for the mutex in a child that may have inherited it locked.
        let state = if self.crossed_a_fork() {
            self.state_after_fork().map_or(TxState::Ending.name(), |state| state.name())
        } else {
            self.lock_state().name()
        };
        match &self.cache {
            TxCache::Plain(_) => format!("<diskcache_oxide.Transaction {state}>"),
            TxCache::Shard(_, shard) => format!("<diskcache_oxide.Transaction {state} on shard {shard}>"),
        }
    }

    fn __enter__(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        if self.crossed_a_fork() {
            // Never the mutex in a child that may have inherited it locked; it was entered, in the parent.
            return Err(PyRuntimeError::new_err("a transaction can be entered only once"));
        }
        {
            let mut state = self.lock_state();
            match *state {
                TxState::Ready => {
                    self.entered_in.store(gate::generation().wrapping_add(1), Ordering::Release);
                    *state = TxState::Entering;
                }
                TxState::Entering => {
                    return Err(PyRuntimeError::new_err("this transaction is already being entered on another thread"));
                }
                _ => return Err(PyRuntimeError::new_err("a transaction can be entered only once")),
            }
        }
        let began = self.begin(py);
        let mut state = self.lock_state();
        // Nothing else leaves `Entering`, so this drops nothing.
        match began {
            Ok(entered) => {
                *state = entered;
                Ok(self.cache.object(py))
            }
            Err(error) => {
                *state = TxState::Ready;
                self.entered_in.store(0, Ordering::Release);
                Err(error)
            }
        }
    }

    #[pyo3(signature = (exc_type, _exc_value, _traceback))]
    fn __exit__(
        &self,
        py: Python<'_>,
        exc_type: Option<&Bound<'_, PyAny>>,
        _exc_value: Option<&Bound<'_, PyAny>>,
        _traceback: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<bool> {
        let commit = exc_type.is_none();
        // Entered in the parent, and this is a child: the mutex is tried, never waited for, and what
        // another thread was doing to the transaction at the fork is lost, at once rather than
        // after the timeout (an end that can't finish here, an entry that can't either).
        let crossed = self.crossed_a_fork();
        let mut state = if crossed {
            self.state_after_fork().ok_or_else(|| to_py_err(Error::ForkPoisoned))?
        } else {
            self.lock_state()
        };
        if crossed && matches!(*state, TxState::Entering | TxState::Ending) {
            return Err(to_py_err(Error::ForkPoisoned));
        }
        let taken = match &*state {
            TxState::Ready => return Err(PyRuntimeError::new_err("this transaction was never entered")),
            TxState::Entering => {
                return Err(PyRuntimeError::new_err("this transaction is still being entered on another thread"));
            }
            // A second exit, or the owner's exit after another thread ended it.
            TxState::Done { committed } => {
                // Ended in the parent before the fork, by another thread, with its connection still
                // out (parked, or lent to the call that forked): the child can't use the cache, and
                // leaving the inherited block says so, whatever the parent's end came to (D-020).
                if crossed {
                    self.cache.handle().store.check_usable().map_err(to_py_err)?;
                }
                if commit && !*committed {
                    return Err(not_committed());
                }
                return Ok(false);
            }
            // Another thread is ending it. An exception passing needs no outcome; otherwise this
            // exit reports whether that end committed, once it has.
            TxState::Ending => {
                drop(state);
                if !commit {
                    return Ok(false);
                }
                return match self.wait_for_end(py) {
                    Some(true) => Ok(false),
                    Some(false) => Err(not_committed()),
                    None => Err(crate::Timeout::new_err(
                        "this transaction is still being ended on another thread; whether it committed is unknown",
                    )),
                };
            }
            TxState::PassThrough => {
                // A nested block inherited across a fork: if the transaction it joined was still
                // open at the fork, its connection was too, and the child can't use the cache; this
                // exit says so rather than report a commit (D-020). If that transaction had ended
                // before the fork, the cache works here and so does this exit.
                if crossed {
                    self.cache.handle().store.check_usable().map_err(to_py_err)?;
                }
                *state = TxState::Done { committed: true };
                return Ok(false);
            }
            TxState::Held(_) => std::mem::replace(&mut *state, TxState::Ending),
        };
        drop(state);
        let TxState::Held(held) = taken else { unreachable!("only `Held` is taken") };
        // Outside the mutex: a commit may wait (detached) for the owner's operation.
        let result = held.finish(commit);
        {
            let mut state = self.lock_state();
            *state = TxState::Done { committed: commit && result.is_ok() };
        }
        self.ended.notify_all();
        result.map_err(to_py_err)?;
        Ok(false)
    }
}

/// The owner's exit, with no exception, of a transaction that ended without committing: another
/// thread ended it (D-031), an earlier exit did, or it was rolled back after an error. The core's
/// `TransactionAborted` message ("rolled back after an error") is only right for the last.
fn not_committed() -> PyErr {
    crate::TransactionAborted::new_err(
        "the transaction did not commit: another thread or an earlier exit ended it, or it was rolled back after an error",
    )
}

/// Converts a row's value column for the codec and decodes it. Returns the decode result rather
/// than failing the store call, so a Python error (e.g. `UnsafeValueError`) passes through intact.
fn decode_value(py: Python<'_>, codec: &Codec, mode: i64, value: ValueRef<'_>) -> PyResult<Py<PyAny>> {
    let stored = match value {
        ValueRef::Blob(bytes) | ValueRef::Text(bytes) => codec::Stored::Blob(bytes),
        ValueRef::Integer(n) => codec::Stored::Int(n),
        ValueRef::Real(x) => codec::Stored::Float(x),
        // A value file the store didn't read because this handle refuses its mode.
        ValueRef::Null if codec.refuses(mode) => return Err(codec::refusal(mode)),
        ValueRef::Null if unpacked(mode).is_some() => return Err(damaged_frame()),
        ValueRef::Null => return Err(crate::CorruptValueError::new_err(format!("mode {mode} row has no value"))),
    };
    codec.decode(py, mode, stored)
}

/// The error for a compressed value the store couldn't inflate: its file isn't the zstd frame its
/// row describes (damaged bytes, a failed checksum, another length than the row records), or the
/// row has no file or no length.
pub(crate) fn damaged_frame() -> PyErr {
    crate::CorruptValueError::new_err(
        "a compressed value is damaged: its file doesn't inflate to the length its row records",
    )
}

/// The decoder behind `get` and `pop`. An inline value is decoded from SQLite's row buffer; a `bytes`
/// value in a file is read straight into the `bytes` object the caller gets, so it is in memory once
/// and never copied; a file of any other mode is read whole and decoded, as it has to be.
struct Direct<'a, 'py> {
    py: Python<'py>,
    codec: &'a Codec,
}

impl Decode<Decoding> for Direct<'_, '_> {
    #[inline]
    fn value(&mut self, mode: i64, value: ValueRef<'_>) -> Result<Decoding, Error> {
        Ok(decode_value(self.py, self.codec, mode, value).map_err(|e| (mode, e)))
    }

    // Out of line: a file read costs far more than the call, and the hot inline `get` stays small.
    #[inline(never)]
    fn file(&mut self, mode: i64, file: spill::OpenedFile) -> Result<Option<Decoding>, Error> {
        match unpacked(mode) {
            Some(MODE_BYTES) => return self.frame(mode, &file),
            // A compressed value of any other kind is inflated whole and decoded, as it has to be.
            Some(_) => {
                let whole = file.read_value()?;
                drop(file);
                return Ok(match whole {
                    spill::Whole::Short => None,
                    spill::Whole::Damaged => Some(Err((mode, damaged_frame()))),
                    spill::Whole::Bytes(bytes) => {
                        Some(decode_value(self.py, self.codec, mode, ValueRef::Blob(&bytes)).map_err(|e| (mode, e)))
                    }
                });
            }
            None => {}
        }
        if mode != MODE_BYTES {
            let bytes = file.read()?;
            // Closed before the decoder runs: it may unpickle, call back into the cache or fork.
            drop(file);
            return Ok(bytes
                .map(|bytes| decode_value(self.py, self.codec, mode, ValueRef::Blob(&bytes)).map_err(|e| (mode, e))));
        }
        // Nothing is allocated from the row's length until the file agrees with it.
        let Some(len) = file.len()? else { return Ok(None) };
        let Some(len) = usize::try_from(len).ok().filter(|len| isize::try_from(*len).is_ok()) else {
            return Err(file.out_of_memory());
        };
        // The interpreter is released inside `read_at` (the core's blocker). Nothing else can see the
        // new object until this returns it, so nothing can watch it fill.
        let mut read = Ok(0);
        let bytes = PyBytes::new_with(self.py, len, |buf| {
            read = file.read_at(buf, 0);
            Ok(())
        });
        // A store failure, never a decode error: `on_decode_error` must not delete a row because
        // this process had no room for its value, and a durable handle doesn't answer it.
        let Ok(bytes) = bytes else { return Err(file.out_of_memory()) };
        // A file cut short since its length was checked is a file that is missing (D-013).
        Ok((read? == len).then(|| Ok(bytes.into_any().unbind())))
    }
}

impl Direct<'_, '_> {
    /// A compressed `bytes` value, inflated straight into the `bytes` object the caller gets, so it
    /// is in memory once. That allocates the row's recorded length at once, which is done on the
    /// row's word only when the length is believable for the file (at most `TRUSTED_RATIO` times
    /// its length). Past that the frame is inflated once first, keeping nothing, to see that it
    /// really is that long: a damaged row can't make this allocate what isn't on disk.
    fn frame(&self, mode: i64, file: &spill::OpenedFile) -> Result<Option<Decoding>, Error> {
        let damaged = || Ok(Some(Err((mode, damaged_frame()))));
        let Some(size) = file.len()? else { return Ok(None) };
        let spill::Encoding::Zstd(Some(length)) = file.encoding() else { return damaged() };
        let trusted = usize::try_from(length)
            .ok()
            .filter(|len| isize::try_from(*len).is_ok() && length <= size.saturating_mul(compress::TRUSTED_RATIO));
        let len = match trusted {
            Some(len) => len,
            None => match (file.check_frame()?, usize::try_from(length)) {
                (spill::Inflated::Filled, Ok(len)) if isize::try_from(len).is_ok() => len,
                (spill::Inflated::Filled, _) => return Err(file.out_of_memory()),
                (spill::Inflated::Short, _) => return Ok(None),
                (spill::Inflated::Damaged, _) => return damaged(),
            },
        };
        let mut inflated = Ok(spill::Inflated::Damaged);
        let bytes = PyBytes::new_with(self.py, len, |buf| {
            inflated = file.inflate_into(buf);
            Ok(())
        });
        let Ok(bytes) = bytes else { return Err(file.out_of_memory()) };
        match inflated? {
            spill::Inflated::Filled => Ok(Some(Ok(bytes.into_any().unbind()))),
            spill::Inflated::Short => Ok(None),
            spill::Inflated::Damaged => damaged(),
        }
    }
}

/// What a read does with a value it can't decode: the `on_decode_error=` argument.
pub(crate) enum DecodePolicy {
    /// `'raise'`: raise the error (the default).
    Raise,
    /// `'miss'`: a miss, logged as a warning on the `diskcache_oxide` logger.
    Miss,
    /// A callable: a miss, reported by calling it with `(key, exc)` instead of the warning.
    Report(Py<PyAny>),
}

impl<'a, 'py> FromPyObject<'a, 'py> for DecodePolicy {
    type Error = PyErr;

    fn extract(obj: pyo3::Borrowed<'a, 'py, PyAny>) -> PyResult<Self> {
        if let Ok(name) = obj.cast::<PyString>() {
            return match name.to_str()? {
                "raise" => Ok(DecodePolicy::Raise),
                "miss" => Ok(DecodePolicy::Miss),
                other => Err(PyValueError::new_err(format!(
                    "on_decode_error must be 'raise', 'miss' or a callable, got {other:?}"
                ))),
            };
        }
        if obj.is_callable() {
            return Ok(DecodePolicy::Report(obj.to_owned().unbind()));
        }
        Err(PyTypeError::new_err(format!(
            "on_decode_error must be 'raise', 'miss' or a callable, not {}",
            obj.get_type().name()?
        )))
    }
}

/// Which row a failed decode came from, for what `on_decode_error='miss'` can do about it.
enum Row {
    /// Still stored, as this version.
    Stored(Version),
    /// Already deleted (by `pop`).
    Removed,
    /// Deliberately not deleted (a refused `pop`).
    Kept,
}

/// Where `peek_at` reads: a queue's head, or the newest or oldest entry.
#[derive(Clone, Copy)]
enum Position<'a> {
    Head(&'a QueueRange, Side),
    Item { last: bool },
}

/// A queue item read or removed: its key, value, expiry and (if asked for) tag.
type Item = (OwnedKey, Py<PyAny>, Option<f64>, Option<OwnedKey>);

/// What a read of a live row found: the value, or the row's mode and why it couldn't be decoded.
type Decoded = Hit<Decoding>;

/// A decoded value, or the row's mode and why it couldn't be decoded.
type Decoding = Result<Py<PyAny>, (i64, PyErr)>;

/// A live value read or popped: the value, when it expires, and its tag if one was asked for.
type Found = (Py<PyAny>, Option<f64>, Option<OwnedKey>);

/// What `get` and `pop` return besides the value, in diskcache's order: `(value, expire_time,
/// tag)` with both, either one alone in a pair, or just the value.
#[derive(Clone, Copy)]
struct Wants {
    expire_time: bool,
    tag: bool,
}

impl Wants {
    fn answer(
        self,
        py: Python<'_>,
        value: Py<PyAny>,
        expires: Option<f64>,
        tag: Option<&OwnedKey>,
    ) -> PyResult<Py<PyAny>> {
        if !self.expire_time && !self.tag {
            return Ok(value);
        }
        let mut items = Vec::with_capacity(3);
        items.push(value);
        if self.expire_time {
            items.push(expires.into_pyobject(py)?.into_any().unbind());
        }
        if self.tag {
            items.push(match tag {
                Some(tag) => codec::key::decode_owned(py, tag)?,
                None => py.None(),
            });
        }
        Ok(PyTuple::new(py, items)?.into_any().unbind())
    }
}

/// What kind of decode failure an error is (plan 08, step 2b).
enum Failure {
    /// The bytes can never be read, by this or any build: a miss, and the row is deleted.
    Unreadable,
    /// This build can't read it, but another might: a miss, and the row stays (D-001).
    Foreign,
    /// An outage reaching a durable handle through a pickle hook: a miss, and the row stays.
    Transient,
    /// Not about the stored bytes, or a configuration error: raised as is.
    Passthrough,
}

fn classify(py: Python<'_>, mode: i64, e: &PyErr) -> Failure {
    if !e.is_instance_of::<PyException>(py)
        || e.is_instance_of::<crate::UnsafeValueError>(py)
        || e.is_instance_of::<crate::ForkedInsideTransactionError>(py)
    {
        // KeyboardInterrupt and friends; a pickle on a pickle=False handle, a configuration bug
        // that a miss would hide on every read; and a hook that called a cache this process can't
        // use after a fork (D-020), which says nothing about this row's bytes: deleting the row
        // for it would empty a healthy cache one read at a time.
        Failure::Passthrough
    } else if e.is_instance_of::<crate::ForeignValueError>(py) {
        Failure::Foreign
    } else if e.is_instance_of::<crate::CorruptValueError>(py) {
        Failure::Unreadable
    } else if codec::is_pickle(mode)
        && !(e.is_instance_of::<PyMemoryError>(py)
            || e.is_instance_of::<PyRecursionError>(py)
            || e.is_instance_of::<PyOSError>(py))
    {
        // Unpickling raised: a class moved or renamed, or a failing `__setstate__`. Transient
        // errors, and `Timeout` or I/O errors from a cache call inside a pickle hook, are raised.
        Failure::Unreadable
    } else {
        Failure::Passthrough
    }
}

/// `remove_old_formats()` for a handle on `config.root` (plan 26): removes, logs, and returns the
/// paths removed. Logs what it removed at `INFO` and what it left, with why, at `WARNING` (the first
/// 20 entries). Raises only if the directory can't be listed.
fn remove_old_formats(py: Python<'_>, config: &HandleConfig) -> PyResult<Vec<String>> {
    let root = config.root.clone();
    let timeout = config.timeout;
    let cleanup = crate::detach(py, || {
        let deadline = lockwait::deadline_after(Instant::now(), timeout);
        diskcache_oxide_core::cleanup::remove_old_formats(&root, timeout, deadline)
    })
    .map_err(to_py_err)?;
    let removed: Vec<String> = cleanup.removed.iter().map(|p| p.display().to_string()).collect();
    let _ = (|| -> PyResult<()> {
        let log = logger(py)?;
        let directory = root.display().to_string();
        if !removed.is_empty() {
            log.call_method1("info", ("removed old-format caches from %s: %s", &directory, removed.join(", ")))?;
        }
        if !cleanup.left.is_empty() {
            const SHOWN: usize = 20;
            let mut lines: Vec<String> =
                cleanup.left.iter().take(SHOWN).map(|(path, why)| format!("{}: {why}", path.display())).collect();
            if cleanup.left.len() > SHOWN {
                lines.push(format!("and {} more", cleanup.left.len() - SHOWN));
            }
            log.call_method1(
                "warning",
                ("remove_old_formats() left %s entries in %s: %s", cleanup.left.len(), &directory, lines.join("; ")),
            )?;
        }
        Ok(())
    })();
    Ok(removed)
}

/// Logs that a cache opened in its versioned subdirectory because its directory holds a cache in
/// another format (plan 26), at `WARNING` on the `diskcache_oxide` logger, once per process per
/// subdirectory. The dedupe is a Python dict's `setdefault`, atomic with or without the GIL, with no
/// lock a thread could hold at `fork()` (plan 26, H3); a forked child inherits it and stays quiet.
/// The message is a template with `%s` arguments, so an error tracker groups every report into one
/// issue. Never fails: a logging error is dropped.
pub(crate) fn report_redirect(py: Python<'_>, redirect: &Redirect) {
    static REPORTED: PyOnceLock<Py<pyo3::types::PyDict>> = PyOnceLock::new();
    let Ok(reported) = REPORTED.get_or_try_init(py, || Ok::<_, PyErr>(pyo3::types::PyDict::new(py).unbind())) else {
        return;
    };
    let key = std::fs::canonicalize(&redirect.to).unwrap_or_else(|_| redirect.to.clone());
    // A new object each time, so `is` tells whether this call's went in (an empty tuple wouldn't do:
    // CPython shares one).
    let mine = pyo3::types::PyDict::new(py);
    let first = reported.bind(py).call_method1("setdefault", (key, &mine)).is_ok_and(|stored| stored.is(&mine));
    if !first {
        return;
    }
    let found = match &redirect.found {
        layout::Found::Database { version, .. } => format!("format {version}"),
        layout::Found::Manifest { format, .. } => format!("FanoutCache manifest format {format}"),
    };
    let message = match (redirect.existing, redirect.found.is_newer()) {
        (false, false) => {
            "%s holds a cache made by an older diskcache-oxide (%s), so this build (format %s) is using %s instead; \
             once no older process uses it, call remove_old_formats() or delete the old files there, keeping %s"
        }
        (true, false) => {
            "%s still holds a cache made by an older diskcache-oxide (%s) beside the one this build (format %s) \
             uses, %s; once no older process uses it, call remove_old_formats() or delete the old files there, \
             keeping %s"
        }
        (false, true) => {
            "%s holds a cache made by a newer diskcache-oxide (%s), so this build (format %s) is using %s instead; \
             upgrade this process to share that cache (%s holds this build's)"
        }
        (true, true) => {
            "%s also holds a cache made by a newer diskcache-oxide (%s); this build (format %s) keeps using %s; \
             upgrade this process to share the newer cache (%s holds this build's)"
        }
    };
    let name = layout::format_dir_name(FORMAT_VERSION);
    let from = redirect.from.display().to_string();
    let to = redirect.to.display().to_string();
    let _ = (|| -> PyResult<()> {
        let extra = pyo3::types::PyDict::new(py);
        extra.set_item("directory", &from)?;
        extra.set_item("using", &to)?;
        extra.set_item("found", &found)?;
        extra.set_item("found_in", redirect.found.path())?;
        let kwargs = pyo3::types::PyDict::new(py);
        kwargs.set_item("extra", extra)?;
        logger(py)?.call_method(
            "warning",
            (message, from.as_str(), found, FORMAT_VERSION, to.as_str(), name),
            Some(&kwargs),
        )?;
        Ok(())
    })();
}

/// The `diskcache_oxide` logger, looked up once.
pub(crate) fn logger(py: Python<'_>) -> PyResult<&Bound<'_, PyAny>> {
    static LOGGER: PyOnceLock<Py<PyAny>> = PyOnceLock::new();
    LOGGER
        .get_or_try_init(py, || {
            Ok::<_, PyErr>(py.import("logging")?.call_method1("getLogger", ("diskcache_oxide",))?.unbind())
        })
        .map(|log| log.bind(py))
}

thread_local! {
    /// Set while this thread is inside an `on_decode_error` callable.
    static REPORTING: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Marks this thread as reporting a decode failure until dropped.
struct Reporting;

impl Reporting {
    /// None if this thread is already reporting one.
    fn enter() -> Option<Reporting> {
        if REPORTING.replace(true) { None } else { Some(Reporting) }
    }
}

impl Drop for Reporting {
    fn drop(&mut self) {
        REPORTING.set(false);
    }
}

/// The core value for an encoded payload, borrowing its bytes (no copy before SQLite's own).
fn stored_value<'a>(payload: &'a Payload<'_>, mode: u8) -> PyResult<Value<'a>> {
    Ok(match payload {
        Payload::Int(n) => Value::Int(*n),
        Payload::Float(x) => Value::Real(*x),
        Payload::Str(_) | Payload::Bytes(_) => {
            Value::Bytes { mode: i64::from(mode), data: payload.as_blob()?.unwrap_or_default() }
        }
    })
}

/// Runs a store call that writes a value file (`release`) with the interpreter released once, around
/// the whole call, rather than once per filesystem call inside it, each of which would have to win
/// the interpreter back afterwards: on a GIL build behind busy threads, up to a switch interval each,
/// some of them under the write lock (plan 37, decision 1). The call itself never touches Python.
pub(crate) fn released_if<T: Send>(py: Python<'_>, release: bool, work: impl FnOnce() -> T + Send) -> T {
    if release { crate::detach(py, work) } else { work() }
}

/// [`stored_value`] for `set`, `add` and `push`: a value big enough for a value file (a `str`,
/// `bytes` or a serialized value) is compressed there if `compress` and the store's settings say
/// so. The settings are only read for a value this large.
#[inline]
fn stored_or_packed<'a>(payload: &'a Payload<'_>, mode: u8, compress: Compress, store: &Store) -> PyResult<Value<'a>> {
    match stored_value(payload, mode)? {
        Value::Bytes { mode, data } if data.len() >= spill::THRESHOLD => Ok(compress
            .level(store, false)
            .map_or(Value::Bytes { mode, data }, |level| Value::Packed { mode, data, level })),
        value => Ok(value),
    }
}

/// `compress=`: a zstd level from 1 to 9, `True` for the default level, `False` or 0 for none, or
/// `None` for "not passed".
fn parse_level(given: Option<&Bound<'_, PyAny>>) -> PyResult<Option<i32>> {
    let Some(given) = given.filter(|given| !given.is_none()) else { return Ok(None) };
    if let Ok(on) = given.cast::<PyBool>() {
        return Ok(Some(if on.is_true() { compress::DEFAULT_LEVEL } else { 0 }));
    }
    let Ok(level) = given.cast::<PyInt>() else {
        return Err(PyTypeError::new_err(format!(
            "compress must be a level from {} to {}, True, False or None, not {}",
            compress::MIN_LEVEL,
            compress::MAX_LEVEL,
            given.get_type().name()?
        )));
    };
    match level.extract::<i32>() {
        Ok(level) if (0..=compress::MAX_LEVEL).contains(&level) => Ok(Some(level)),
        _ => Err(PyValueError::new_err(format!(
            "compress must be a level from {} to {} (or 0 for none), got {}",
            compress::MIN_LEVEL,
            compress::MAX_LEVEL,
            level.repr()?
        ))),
    }
}

/// A call's `compress=`, for a value that goes to a value file.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Compress {
    /// Not passed: what the cache's stored settings say.
    Stored,
    /// `True`: at the cache's level, or the default level if the cache's is 0.
    On,
    /// A level, 0 for none.
    Level(i32),
}

impl Compress {
    pub(crate) fn parse(given: Option<&Bound<'_, PyAny>>) -> PyResult<Self> {
        if given.is_some_and(|given| given.cast::<PyBool>().is_ok_and(pyo3::types::PyBoolMethods::is_true)) {
            return Ok(Self::On);
        }
        Ok(parse_level(given)?.map_or(Self::Stored, Self::Level))
    }

    /// The level to compress at, if at all. A stream compresses unless the cache's `compress` is 0;
    /// a value passed whole compresses only when the call asks or the cache's `compress_all` is on.
    /// By the settings as this handle last read them: the choice is made before any lock is taken.
    pub(crate) fn level(self, store: &Store, streamed: bool) -> Option<i32> {
        let level = match self {
            Self::Level(level) => level,
            Self::On => match store.cached_limits().compress {
                0 => compress::DEFAULT_LEVEL,
                level => level,
            },
            Self::Stored => {
                let limits = store.cached_limits();
                if streamed || limits.compress_all { limits.compress } else { 0 }
            }
        };
        (level > 0).then_some(level)
    }
}

/// A number of seconds; `bool` is rejected (D-014).
fn seconds(name: &str, value: &Bound<'_, PyAny>) -> PyResult<f64> {
    if value.is_instance_of::<PyBool>() || !(value.is_instance_of::<PyInt>() || value.is_instance_of::<PyFloat>()) {
        return Err(PyTypeError::new_err(format!(
            "{name} must be a number of seconds or None, not {}",
            value.get_type().name()?
        )));
    }
    value.extract::<f64>()
}

/// A validated timeout in seconds as a `Duration`.
fn timeout_duration(seconds: f64) -> PyResult<Duration> {
    if !seconds.is_finite() || seconds < 0.0 {
        return Err(PyValueError::new_err(format!("timeout must be a non-negative number of seconds, got {seconds}")));
    }
    // Clamped before converting: `Duration::from_secs_f64` panics above about 1.8e19 seconds.
    Ok(Duration::from_secs_f64(seconds.min(lockwait::MAX_TIMEOUT.as_secs_f64())))
}

fn optional_seconds(name: &str, value: Option<&Bound<'_, PyAny>>) -> PyResult<Option<f64>> {
    match value {
        None => Ok(None),
        Some(v) if v.is_none() => Ok(None),
        Some(v) => seconds(name, v).map(Some),
    }
}

/// An optional whole-number setting; `bool` is rejected (D-014).
fn whole(name: &str, value: Option<&Bound<'_, PyAny>>) -> PyResult<Option<i64>> {
    match value {
        None => Ok(None),
        Some(v) if v.is_none() => Ok(None),
        Some(v) if v.is_instance_of::<PyBool>() || !v.is_instance_of::<PyInt>() => {
            Err(PyTypeError::new_err(format!("{name} must be an int or None, not {}", v.get_type().name()?)))
        }
        Some(v) => v.extract::<i64>().map(Some),
    }
}

/// The `delta` argument of `incr`/`decr`.
#[derive(Clone, Copy)]
pub(crate) struct Delta(Number);

impl<'a, 'py> FromPyObject<'a, 'py> for Delta {
    type Error = PyErr;

    fn extract(obj: pyo3::Borrowed<'a, 'py, PyAny>) -> PyResult<Self> {
        number("delta", &obj).map(Delta)
    }
}

/// The `default` argument of `incr`/`decr`. A separate type so an explicit `None` (raise
/// `KeyError` on a missing key) is told apart from the argument being left out (start from 0):
/// PyO3 turns both into `None` for an `Option` parameter.
#[derive(Clone, Copy)]
pub(crate) struct IncrDefault(Option<Number>);

impl<'a, 'py> FromPyObject<'a, 'py> for IncrDefault {
    type Error = PyErr;

    fn extract(obj: pyo3::Borrowed<'a, 'py, PyAny>) -> PyResult<Self> {
        if obj.is_none() { Ok(IncrDefault(None)) } else { number("default", &obj).map(|n| IncrDefault(Some(n))) }
    }
}

/// `pull`/`peek`'s `default`: any object, `None` included, told apart from being left out (diskcache's
/// `(None, None)`).
pub(crate) struct QueueDefault(Option<Py<PyAny>>);

impl QueueDefault {
    fn or_pair(&self, py: Python<'_>) -> PyResult<Py<PyAny>> {
        match &self.0 {
            Some(given) => Ok(given.clone_ref(py)),
            None => Ok(PyTuple::new(py, [py.None(), py.None()])?.into_any().unbind()),
        }
    }
}

impl<'a, 'py> FromPyObject<'a, 'py> for QueueDefault {
    type Error = PyErr;

    fn extract(obj: pyo3::Borrowed<'a, 'py, PyAny>) -> PyResult<Self> {
        Ok(QueueDefault(Some(obj.to_owned().unbind())))
    }
}

/// A queue's `prefix`: None for the int queue, else a `str` (`''` included).
fn queue_range(prefix: Option<&Bound<'_, PyAny>>) -> PyResult<QueueRange> {
    match prefix {
        None => Ok(QueueRange::Int),
        Some(p) => match p.cast_exact::<PyString>() {
            Ok(s) => Ok(QueueRange::Prefixed(s.to_str()?.to_owned())),
            Err(_) => Err(PyTypeError::new_err(format!("prefix must be a str or None, not {}", p.get_type().name()?))),
        },
    }
}

/// A queue's `side`: `'front'` or `'back'` (D-057: `ValueError`, where diskcache raises `KeyError`).
fn queue_side(side: &str) -> PyResult<Side> {
    match side {
        "front" => Ok(Side::Front),
        "back" => Ok(Side::Back),
        other => Err(PyValueError::new_err(format!("side must be 'front' or 'back', not {other:?}"))),
    }
}

/// How many races in a row `pull` may lose to other pullers before it pauses between tries.
const PULL_QUICK_LOSSES: u32 = 3;

/// The pause after `losses` lost races in a row: up to 50 µs per loss past the quick ones, at most
/// 2 ms, jittered so pullers that lost together don't retry together, with the interpreter released;
/// never past what's `left` of the call.
fn pull_backoff(py: Python<'_>, losses: u32, left: Duration) -> PyResult<()> {
    py.check_signals()?;
    let ceiling = Duration::from_micros(50 * u64::from(losses - PULL_QUICK_LOSSES)).min(Duration::from_millis(2));
    let nanos = u64::from(SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.subsec_nanos()));
    let ceiling_ns = u64::try_from(ceiling.as_nanos()).unwrap_or(u64::MAX).max(1);
    let pause = Duration::from_nanos(nanos % ceiling_ns).min(left);
    if !pause.is_zero() {
        crate::detach(py, || std::thread::sleep(pause));
    }
    Ok(())
}

/// An `incr`/`decr` operand: an exact int (fits 64 bits) or a finite float.
///
/// An infinity or a NaN is refused (D-064). With them a counter could reach NaN (`inf` then `-inf`,
/// or a NaN operand), which SQLite stores as NULL: a row with no value, unreadable from then on.
/// With finite operands it can't: a sum that overflows is an infinity, and an infinity plus a
/// finite number stays that infinity.
fn number(name: &str, value: &Bound<'_, PyAny>) -> PyResult<Number> {
    if value.is_exact_instance_of::<PyInt>() {
        return value.extract::<i64>().map(Number::Int);
    }
    if value.is_exact_instance_of::<PyFloat>() {
        let real = value.extract::<f64>()?;
        if !real.is_finite() {
            return Err(PyValueError::new_err(format!("{name} must be a finite number, not {real}")));
        }
        return Ok(Number::Real(real));
    }
    Err(PyTypeError::new_err(format!("{name} must be an int or float, not {}", value.get_type().name()?)))
}
