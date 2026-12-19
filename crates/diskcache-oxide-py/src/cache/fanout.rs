//! `diskcache_oxide.FanoutCache`: one handle over the N shard stores of a fan-out root (plan 13).
//!
//! Each key lives in exactly one shard, chosen by the frozen hash in `core::fanout`, so every
//! process routes it the same way forever. A routed operation is exactly `Cache`'s, run by the same
//! `HandleConfig` method against the key's shard. Calls over every shard (`len`, `volume`, `clear`,
//! `expire`, `cull`, `checkpoint`, `close`) share one deadline, not one each. A maintenance call
//! carries on past a shard that fails and then raises the first failure, saying how far it got
//! (`partial_failure`). `__iter__` walks the shards one after another; `iterkeys` merges the
//! shards' sorted pages (`FanoutKeyIterator`). Inside a `transact(key=...)` on this thread, every
//! call over every shard is refused (`refuse_fan_out`), as other shards' keys are.

use std::cmp::Ordering as KeyOrdering;
use std::collections::{BinaryHeap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, TryLockError};
use std::time::{Duration, Instant};

use diskcache_oxide_core::fanout::{self, Manifest, ShardRequest};
use diskcache_oxide_core::key::{Key, OwnedKey};
use diskcache_oxide_core::layout::{self, Resolved};
use diskcache_oxide_core::maintenance::{Cursor, Interrupted, Order, PAGE, Snapshot};
use diskcache_oxide_core::open::{Requested, Role};
use diskcache_oxide_core::ops::Number;
use diskcache_oxide_core::rows::Tag;
use diskcache_oxide_core::schema::FORMAT_VERSION;
use diskcache_oxide_core::store::Store;
use diskcache_oxide_core::{Error, lockwait};
use pyo3::PyTraverseError;
use pyo3::exceptions::{PyKeyError, PyValueError};
use pyo3::gc::PyVisit;
use pyo3::prelude::*;
use pyo3::types::PyTuple;

use super::stream;
use super::{
    DecodePolicy, Delta, HandleConfig, IncrDefault, Reduced, ReopenOptions, ResetLimit, Settings, StoreHandle,
    Transaction, Wants, retrying, whole,
};
use crate::codec::TypeRegistry;
use crate::to_py_err;

/// A disk cache split over several SQLite databases (shards), so reads and writes on different
/// keys don't share one file's locks.
#[pyclass(frozen, module = "diskcache_oxide")]
pub(crate) struct FanoutCache {
    /// One per shard, in shard order: `shards[i].shard == i`.
    shards: Box<[StoreHandle]>,
    config: HandleConfig,
}

#[pymethods]
impl FanoutCache {
    #[new]
    #[pyo3(signature = (
        directory,
        *,
        timeout = None,
        shards = None,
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
        raise_on_mismatch = false,
        maintenance_interval = None,
    ))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        py: Python<'_>,
        directory: PathBuf,
        timeout: Option<&Bound<'_, PyAny>>,
        shards: Option<&Bound<'_, PyAny>>,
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
        raise_on_mismatch: bool,
        maintenance_interval: Option<&Bound<'_, PyAny>>,
    ) -> PyResult<Self> {
        Self::construct(
            py,
            directory,
            timeout,
            shards,
            if raise_on_mismatch { CountMismatch::Raise } else { CountMismatch::Warn },
            size_limit,
            cull_limit,
            eviction_policy,
            compress,
            compress_all,
            serializer,
            pickle,
            types,
            clock,
            max_connections,
            sqlite_cache_size,
            wal_size_limit,
            wal_checkpoint,
            on_decode_error,
            durable,
            maintenance_interval,
        )
    }

    // -- attributes ---------------------------------------------------------------------------

    /// The root directory.
    #[getter]
    fn directory(&self) -> &str {
        &self.config.directory
    }

    #[getter]
    fn timeout(&self) -> f64 {
        self.config.timeout.as_secs_f64()
    }

    /// How many shards the root has, as its manifest records.
    #[getter]
    fn shards(&self) -> usize {
        self.shards.len()
    }

    /// How background maintenance has gone on every shard in this process, summed (plan 28).
    fn maintenance_stats<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, pyo3::types::PyDict>> {
        super::maintenance_stats(py, self.shards.iter().map(|h| &h.store))
    }

    /// The sum of every shard's stored `size_limit`.
    #[getter]
    fn size_limit(&self) -> i64 {
        self.shards.iter().map(|h| h.store.cached_limits().size_limit).sum()
    }

    /// Shard 0's stored `cull_limit`. Every shard is opened with the same one, so this is every
    /// shard's only while they were all created, and last set, under the same settings.
    #[getter]
    fn cull_limit(&self) -> i64 {
        self.shards[0].store.cached_limits().cull_limit
    }

    /// Shard 0's eviction policy, as `cull_limit` is shard 0's.
    #[getter]
    fn eviction_policy(&self) -> &'static str {
        self.shards[0].store.cached_limits().eviction_policy.name()
    }

    /// Shard 0's stored level: every shard is given the same one.
    #[getter]
    fn compress(&self) -> i32 {
        self.shards[0].store.cached_limits().compress
    }

    #[getter]
    fn compress_all(&self) -> bool {
        self.shards[0].store.cached_limits().compress_all
    }

    /// Always True for a real cache (a `NullCache` is False).
    #[getter]
    #[allow(clippy::unused_self)] // A Python attribute: it needs `self` even though it's constant.
    fn enabled(&self) -> bool {
        true
    }

    /// The shard `key` lives in, `0 <= shard_of(key) < shards`: the same in every process and every
    /// release. Keys with the same shard can share a `transact(key=...)`.
    fn shard_of(&self, key: &Bound<'_, PyAny>) -> PyResult<usize> {
        Ok(self.route(crate::codec::key::encode_key(key)?.key()).shard)
    }

    /// Every failure `durable=True` has swallowed on this handle, all shards together, as `Cache`'s.
    fn durable_stats<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, pyo3::types::PyDict>> {
        crate::durable::durable_stats(self.config.failures.as_deref(), py)
    }

    /// Test hook: how many open handles each shard's store counts, in shard order.
    #[pyo3(name = "_handle_counts")]
    fn handle_counts(&self) -> Vec<isize> {
        self.shards.iter().map(|h| h.store.handles()).collect()
    }

    /// Test hook: value files each shard's unlinks couldn't remove, in shard order.
    #[pyo3(name = "_left_value_files")]
    fn left_value_files(&self) -> Vec<u64> {
        self.shards.iter().map(|h| h.store.left_files()).collect()
    }

    fn __repr__(&self) -> String {
        format!("FanoutCache({:?}, shards={})", self.config.directory, self.shards.len())
    }

    fn __traverse__(&self, visit: PyVisit<'_>) -> Result<(), PyTraverseError> {
        self.config.traverse(&visit)
    }

    /// Pickles as the root, its shard count and the options this handle was opened with, as `Cache`.
    fn __reduce__(&self, py: Python<'_>) -> PyResult<Reduced> {
        let rebuild = py.import("diskcache_oxide._pickling")?.getattr("rebuild")?.unbind();
        Ok((rebuild, ("FanoutCache", self.config.reopen.bind(py).copy()?.unbind())))
    }

    /// True for a `durable=True` handle.
    #[getter]
    fn durable(&self) -> bool {
        self.config.failures.is_some()
    }

    /// As `Cache._in_transaction`: whether this thread holds a transaction on any of the shards.
    #[pyo3(name = "_in_transaction")]
    fn in_transaction(&self) -> bool {
        self.shards.iter().any(|h| h.store.held_by_this_thread())
    }

    /// As `Cache.remove_old_formats`, for this cache's root directory (plan 26).
    fn remove_old_formats(&self, py: Python<'_>) -> PyResult<Vec<String>> {
        // It removes files from the root: not in a child a fork left unable to use a shard.
        for handle in &self.shards {
            handle.store.check_usable().map_err(to_py_err)?;
        }
        super::remove_old_formats(py, &self.config)
    }

    /// As `Cache.check`, over every shard in turn, each with the cache's `timeout`.
    #[pyo3(signature = (fix = false, retry = false))]
    fn check(&self, py: Python<'_>, fix: bool, retry: bool) -> PyResult<Py<pyo3::types::PyList>> {
        self.refuse_fan_out("check()")?;
        let mut found = Vec::new();
        // The shard count came from a validated manifest, so it fits a `u32`.
        let count = u32::try_from(self.shards.len()).unwrap_or(u32::MAX);
        for (i, handle) in self.shards.iter().enumerate() {
            if i > 0 {
                py.check_signals()?;
            }
            let owns = |key: Key<'_>| fanout::shard_of_key(key, count) == i;
            // A list per shard, kept across its retries: findings are merged by what they say, and
            // row 7 of one shard isn't row 7 of another.
            let mut in_shard = Vec::new();
            loop {
                let started = Instant::now();
                let checked = crate::detach(py, || {
                    handle.run(self.config.timeout, |timeout| {
                        handle.store.check_shard(fix, timeout, &mut in_shard, &owns)
                    })
                });
                match checked {
                    Ok(()) => break,
                    Err(Error::Timeout { .. }) if retry => super::pause_before_retry(py, started)?,
                    Err(error) => return Err(to_py_err(error)),
                }
            }
            found.append(&mut in_shard);
        }
        super::findings_to_warnings(py, found)
    }

    /// As `Cache.stats`, summed over the shards; `enable` and `reset` apply to every shard.
    #[pyo3(signature = (enable = true, reset = false))]
    fn stats(&self, enable: bool, reset: bool) -> PyResult<(u64, u64)> {
        // A call over every shard: it raises if a fork made one unusable (plan 32), before any
        // shard's counters are reset.
        for handle in &self.shards {
            handle.store.check_usable().map_err(to_py_err)?;
        }
        // In memory: it touches no database, so it's fine inside a `transact(key=)`, as on `Cache`.
        Ok(self.shards.iter().fold((0, 0), |(hits, misses), handle| {
            let (h, m) = handle.store.stats().take(enable, reset);
            (hits + h, misses + m)
        }))
    }

    /// As `Cache.reset`, over every shard under one `timeout`. A `size_limit` is a total, split
    /// across the shards as the constructor splits it, and read back as the total; the other
    /// settings are every shard's (and read back as shard 0's). Stops at the first
    /// shard that fails, raising its error.
    #[pyo3(signature = (key, value = None, update = true))]
    fn reset(&self, py: Python<'_>, key: &str, value: Option<&Bound<'_, PyAny>>, update: bool) -> PyResult<Py<PyAny>> {
        self.refuse_fan_out("reset()")?;
        let which = ResetLimit::parse(key, value, update)?;
        let count = u32::try_from(self.shards.len()).unwrap_or(u32::MAX);
        let requested = match &which {
            ResetLimit::Size(Some(total)) => Requested {
                size_limit: Some(
                    diskcache_oxide_core::store::split_size_limit("size_limit", *total, count).map_err(to_py_err)?,
                ),
                cull_limit: None,
                eviction_policy: None,
                ..Requested::default()
            },
            _ => which.requested(),
        };
        let read = which.is_read();
        let limits =
            self.every_shard(
                py,
                |store, left| if read { store.read_limits(left) } else { store.set_limits(left, requested) },
            )?;
        if matches!(which, ResetLimit::Size(_)) {
            return Ok(limits.iter().map(|l| l.size_limit).sum::<i64>().into_pyobject(py)?.into_any().unbind());
        }
        // A root always has at least one shard.
        match limits.first() {
            Some(&first) => which.of(py, first),
            None => Ok(py.None()),
        }
    }

    // -- routed to one shard -------------------------------------------------------------------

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
        let encoded = crate::codec::key::encode_key(key)?;
        let name = encoded.key();
        let wants = Wants { expire_time, tag };
        retrying(py, retry, || {
            let default = default.as_ref().map(|d| d.clone_ref(py));
            if read {
                self.config.get_reader(py, self.routed(name)?, name, default, wants)
            } else {
                self.config.get(py, self.routed(name)?, name, default, wants)
            }
        })
    }

    /// A reader over the `bytes` value of `key`; `KeyError` if it's missing.
    #[pyo3(signature = (key, *, retry = false))]
    fn read(&self, py: Python<'_>, key: &Bound<'_, PyAny>, retry: bool) -> PyResult<Py<PyAny>> {
        let encoded = crate::codec::key::encode_key(key)?;
        let name = encoded.key();
        retrying(py, retry, || self.config.read_reader(py, self.routed(name)?, key, name))
    }

    fn __getitem__(&self, py: Python<'_>, key: &Bound<'_, PyAny>) -> PyResult<Py<PyAny>> {
        let encoded = crate::codec::key::encode_key(key)?;
        let name = encoded.key();
        retrying(py, false, || self.config.get_item(py, self.routed(name)?, key, name))
    }

    fn __contains__(&self, py: Python<'_>, key: &Bound<'_, PyAny>) -> PyResult<bool> {
        let encoded = crate::codec::key::encode_key(key)?;
        let name = encoded.key();
        retrying(py, false, || self.config.contains(py, self.routed(name)?, name))
    }

    #[pyo3(signature = (key, value, expire = None, *, read = false, tag = None, retry = false, compress = None))]
    #[allow(clippy::too_many_arguments)] // diskcache's signature.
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
        let encoded = crate::codec::key::encode_key(key)?;
        let name = encoded.key();
        let t = crate::codec::key::encode_tag(tag)?;
        let tag = t.as_ref().map(|t| Tag(t.key()));
        let compress = super::Compress::parse(compress)?;
        // `read=True`: a source is read to its end and stored; `bytes` is stored as itself.
        let whole = match if read { stream::classify(value)? } else { stream::Source::Whole(value.clone()) } {
            stream::Source::Whole(whole) => whole,
            stream::Source::Stream(source) => {
                let expire = super::optional_seconds("expire", expire)?;
                return self.config.put_stream(
                    py,
                    self.routed(name)?,
                    name,
                    source,
                    expire,
                    tag,
                    false,
                    retry,
                    compress,
                );
            }
        };
        let (encoded, expire) = self.config.encode_value(py, &whole, expire)?;
        retrying(py, retry, || self.config.set(py, self.routed(name)?, name, &encoded, expire, tag, compress))
    }

    fn __setitem__(&self, py: Python<'_>, key: &Bound<'_, PyAny>, value: &Bound<'_, PyAny>) -> PyResult<()> {
        self.set(py, key, value, None, false, None, false, None).map(|_| ())
    }

    #[pyo3(signature = (key, value, expire = None, *, read = false, tag = None, retry = false, compress = None))]
    #[allow(clippy::too_many_arguments)] // diskcache's signature.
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
        let encoded = crate::codec::key::encode_key(key)?;
        let name = encoded.key();
        let t = crate::codec::key::encode_tag(tag)?;
        let tag = t.as_ref().map(|t| Tag(t.key()));
        let compress = super::Compress::parse(compress)?;
        // `read=True`: a source is read to its end and stored; `bytes` is stored as itself.
        let whole = match if read { stream::classify(value)? } else { stream::Source::Whole(value.clone()) } {
            stream::Source::Whole(whole) => whole,
            stream::Source::Stream(source) => {
                let expire = super::optional_seconds("expire", expire)?;
                return self.config.put_stream(
                    py,
                    self.routed(name)?,
                    name,
                    source,
                    expire,
                    tag,
                    true,
                    retry,
                    compress,
                );
            }
        };
        let (encoded, expire) = self.config.encode_value(py, &whole, expire)?;
        retrying(py, retry, || self.config.add(py, self.routed(name)?, name, &encoded, expire, tag, compress))
    }

    #[pyo3(signature = (key, *, retry = false))]
    fn delete(&self, py: Python<'_>, key: &Bound<'_, PyAny>, retry: bool) -> PyResult<bool> {
        let encoded = crate::codec::key::encode_key(key)?;
        let name = encoded.key();
        retrying(py, retry, || self.config.delete(py, self.routed(name)?, name))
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
        let encoded = crate::codec::key::encode_key(key)?;
        let name = encoded.key();
        let wants = Wants { expire_time, tag };
        retrying(py, retry, || {
            self.config.pop(py, self.routed(name)?, name, default.as_ref().map(|d| d.clone_ref(py)), wants)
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
        let encoded = crate::codec::key::encode_key(key)?;
        let name = encoded.key();
        retrying(py, retry, || self.config.touch(py, self.routed(name)?, name, expire))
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
        let encoded = crate::codec::key::encode_key(key)?;
        let name = encoded.key();
        retrying(py, retry, || self.config.add_number(py, self.routed(name)?, key, name, delta, default, false))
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
        let encoded = crate::codec::key::encode_key(key)?;
        let name = encoded.key();
        retrying(py, retry, || self.config.add_number(py, self.routed(name)?, key, name, delta, default, true))
    }

    /// As `Cache.memoize`: a decorator caching a function's results in this cache.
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
        super::memoize_on(slf.as_any(), name, typed, expire, tag, ignore, durable)
    }

    // -- over every shard, under one deadline ---------------------------------------------------

    /// The entries live now in every shard: expired ones not yet swept don't count (D-060).
    fn __len__(&self, py: Python<'_>) -> PyResult<usize> {
        self.refuse_fan_out("len()")?;
        let now = self.config.now(py)?;
        let counts = self.every_shard(py, |store, timeout| store.live_len(timeout, now))?;
        Ok(counts.into_iter().map(|n| usize::try_from(n).unwrap_or(0)).sum())
    }

    /// Always True: a cache is usable even when empty (D-009).
    #[allow(clippy::unused_self)] // A Python protocol method: it needs `self`.
    fn __bool__(&self) -> bool {
        true
    }

    /// The sum of every shard's volume.
    fn volume(&self, py: Python<'_>) -> PyResult<i64> {
        self.refuse_fan_out("volume()")?;
        Ok(self.every_shard(py, Store::volume)?.into_iter().sum())
    }

    /// Removes every expired entry from every shard. Returns how many it removed. `timeout`
    /// overrides the cache's for this call: one budget for the whole call (see `remove_everywhere`).
    #[pyo3(signature = (*, timeout = None, retry = false))]
    fn expire(&self, py: Python<'_>, timeout: Option<&Bound<'_, PyAny>>, retry: bool) -> PyResult<u64> {
        let timeout = self.config.call_timeout(timeout)?;
        self.refuse_fan_out("expire()")?;
        let now = self.config.now(py)?;
        self.remove_everywhere(py, "expire", timeout, retry, |store, snapshot, deadline| {
            store.expire_until(snapshot, now, deadline)
        })
    }

    /// Removes every entry stored before the call. Returns how many it removed. `timeout` as for
    /// `expire`.
    #[pyo3(signature = (*, timeout = None, retry = false))]
    fn clear(&self, py: Python<'_>, timeout: Option<&Bound<'_, PyAny>>, retry: bool) -> PyResult<u64> {
        let timeout = self.config.call_timeout(timeout)?;
        self.refuse_fan_out("clear()")?;
        self.remove_everywhere(py, "clear", timeout, retry, Store::clear_until)
    }

    /// Removes every entry tagged `tag` and stored before the call, on every shard. Returns how many
    /// it removed. `evict(None)` removes nothing. `timeout` and `retry` as for `clear`.
    #[pyo3(signature = (tag, *, timeout = None, retry = false))]
    fn evict(
        &self,
        py: Python<'_>,
        tag: &Bound<'_, PyAny>,
        timeout: Option<&Bound<'_, PyAny>>,
        retry: bool,
    ) -> PyResult<u64> {
        let timeout = self.config.call_timeout(timeout)?;
        self.refuse_fan_out("evict()")?;
        let Some(encoded) = crate::codec::key::encode_tag(Some(tag))? else { return Ok(0) };
        let tag = encoded.key();
        self.remove_everywhere(py, "evict", timeout, retry, |store, snapshot, deadline| {
            store.evict_until(snapshot, tag, deadline)
        })
    }

    /// Removes expired entries, then evicts each shard until it's under its share of `size_limit`.
    /// Returns how many it removed. `timeout` as for `expire`.
    #[pyo3(signature = (*, timeout = None, retry = false))]
    fn cull(&self, py: Python<'_>, timeout: Option<&Bound<'_, PyAny>>, retry: bool) -> PyResult<u64> {
        let timeout = self.config.call_timeout(timeout)?;
        self.refuse_fan_out("cull()")?;
        let now = self.config.now(py)?;
        self.remove_everywhere(py, "cull", timeout, retry, |store, snapshot, deadline| {
            store.cull_until(snapshot, now, deadline)
        })
    }

    /// Checkpoints every shard's write-ahead log and truncates it (D-024), retrying busy ones until
    /// one deadline of `timeout` for the whole call; a shard reached after it gets one try. True only
    /// if every shard's WAL was reset. A real error (a full disk) raises once every shard was tried.
    #[pyo3(signature = (*, timeout = None))]
    fn checkpoint(&self, py: Python<'_>, timeout: Option<&Bound<'_, PyAny>>) -> PyResult<bool> {
        let timeout = self.config.call_timeout(timeout)?;
        self.refuse_fan_out("checkpoint()")?;
        let deadline = lockwait::deadline_after(Instant::now(), timeout);
        let mut reset = true;
        let mut failures = Vec::new();
        for (i, handle) in self.shards.iter().enumerate() {
            if i > 0 {
                self.check_signals_between(py, "checkpoint", None, &failures)?;
            }
            let outcome = crate::detach(py, || {
                // A closed shard that can't rejoin behind a fork is busy, as on `Cache`.
                match handle.ensure_open(deadline.saturating_duration_since(Instant::now())) {
                    Ok(_) => handle.store.checkpoint_until(deadline),
                    Err(Error::Timeout { .. }) => Ok(false),
                    Err(error) => Err(error),
                }
            });
            match outcome {
                Ok(done) => reset &= done,
                Err(error) => failures.push((handle.shard, error)),
            }
        }
        if failures.is_empty() {
            Ok(reset)
        } else {
            Err(self.partial_failure(py, "checkpoint", timeout, None, failures))
        }
    }

    /// Keys in sorted order (code-point order, like `sorted()`, the same order a `Cache` gives),
    /// optionally only those starting with `prefix`: a merge of every shard's sorted pages. Each
    /// shard keeps a small page buffered (see `merge_page`), so the first `next()` reads every shard
    /// once; no connection is held between `next()` calls.
    #[pyo3(signature = (*, prefix = None, reverse = false))]
    fn iterkeys(slf: Py<Self>, prefix: Option<String>, reverse: bool) -> PyResult<FanoutKeyIterator> {
        slf.get().refuse_fan_out("iterkeys()")?;
        let shards = slf.get().shards.len();
        Ok(FanoutKeyIterator::new(slf, Walk::merge(shards, reverse), prefix))
    }

    /// Every key once: shard 0's in insertion order, then shard 1's, and so on. That is not the
    /// order the keys were stored in across the whole cache.
    fn __iter__(slf: Py<Self>) -> PyResult<FanoutKeyIterator> {
        slf.get().refuse_fan_out("iteration")?;
        let walk = Walk::Shards { shard: 0, cursor: Cursor::Start, buffer: VecDeque::new(), reverse: false };
        Ok(FanoutKeyIterator::new(slf, walk, None))
    }

    /// Every key once, newest first: the last shard's in reverse insertion order, then the one
    /// before, as diskcache chains its shards.
    fn __reversed__(slf: Py<Self>) -> PyResult<FanoutKeyIterator> {
        slf.get().refuse_fan_out("iteration")?;
        let walk = Walk::Shards { shard: 0, cursor: Cursor::Start, buffer: VecDeque::new(), reverse: true };
        Ok(FanoutKeyIterator::new(slf, walk, None))
    }

    // -- lifecycle ----------------------------------------------------------------------------

    /// Releases this handle on every shard, as `Cache.close()` does for its one store, but with
    /// one budget for the whole close: the checkpoints of large WALs share at most 1 s (or
    /// `timeout`, if shorter), and behind a pending fork every release together waits at most 1 s
    /// before it's left for the end of the fork (D-027). Never raises. Using the cache again
    /// reopens the shards it touches. Closing twice is harmless.
    #[pyo3(signature = (*, checkpoint = true))]
    fn close(&self, py: Python<'_>, checkpoint: bool) {
        if let Some(failures) = &self.config.failures {
            failures.flush(py, &self.config.directory);
        }
        let open: Vec<&std::sync::Arc<Store>> =
            self.shards.iter().filter(|h| !h.closed.swap(true, Ordering::AcqRel)).map(|h| &h.store).collect();
        if open.is_empty() {
            return;
        }
        let budget = checkpoint.then(|| self.config.timeout.min(Duration::from_secs(1)));
        // Released only when some shard's last handle closes on a large WAL, as in `Cache.close()`.
        if open.iter().any(|s| s.closing_on_a_large_wal()) {
            crate::detach(py, || Store::close_all(&open, budget));
        } else {
            Store::close_all(&open, budget);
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

    // -- transactions -------------------------------------------------------------------------

    /// A write transaction on the shard `key` lives in: `with cache.transact(key='total') as tx:`.
    /// It is `Cache.transact()` on that shard's store (the same `Transaction`, reentrancy,
    /// `TransactionBusy` and aborted exits), and `tx` is this `FanoutCache`. Inside the block, this
    /// thread's calls on any other shard's key raise `ValueError`, reads included, through any
    /// handle on the root, and so does a `transact` on another shard; `shard_of` says which keys
    /// share one. Calls over every shard (`len`, `volume`, iteration and the maintenance calls) raise
    /// `ValueError` there too. `key` is keyword-only, so a switched-off cache's `NullCache.transact(key=...)`
    /// takes the same spelling.
    #[pyo3(signature = (*, key, retry = false))]
    fn transact(slf: Py<Self>, key: &Bound<'_, PyAny>, retry: bool) -> PyResult<Transaction> {
        let shard = slf.get().route(crate::codec::key::encode_key(key)?.key()).shard;
        Ok(Transaction::on_shard(slf, shard, retry))
    }
}

/// What an explicit `shards=n` that differs from an existing root's stored count does. A root in
/// another on-disk format is redirected first in every mode (plan 26): its count belongs to a cache
/// this open won't use.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CountMismatch {
    /// Keep the stored count and log a `WARNING`, once per process per root and pair of counts:
    /// `FanoutCache(...)`'s default.
    Warn,
    /// `LayoutMismatchError` naming both counts: `FanoutCache(..., raise_on_mismatch=True)`.
    Raise,
    /// Keep the stored count without a word: the `Caches` registry, which reports it itself.
    Quiet,
}

impl FanoutCache {
    /// `FanoutCache(...)` and `_open_fanout_keeping_stored(...)`: validates the settings (in
    /// `Cache`'s order, then `shards`) and opens the root. `mismatch` decides what an explicit
    /// `shards=n` that differs from an existing root's count does (see [`CountMismatch`]).
    #[allow(clippy::too_many_arguments)]
    fn construct(
        py: Python<'_>,
        directory: PathBuf,
        timeout: Option<&Bound<'_, PyAny>>,
        shards: Option<&Bound<'_, PyAny>>,
        mismatch: CountMismatch,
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
        let requested = shard_count(shards)?;
        let request = match (requested, mismatch) {
            (None, _) => ShardRequest::Stored,
            (Some(manifest), CountMismatch::Raise) => ShardRequest::Exactly(manifest),
            (Some(manifest), CountMismatch::Warn | CountMismatch::Quiet) => ShardRequest::ForNewRoot(manifest),
        };
        if mismatch == CountMismatch::Raise {
            reopen.bind(py).set_item("raise_on_mismatch", true)?;
        }
        let resolved = crate::detach(py, || open(&directory, &settings, request))
            .map_err(|(e, shards)| open_error(py, e, shards))?;
        if let Some(redirect) = &resolved.redirect {
            super::report_redirect(py, redirect);
        }
        if let (Some(wanted), CountMismatch::Warn) = (requested, mismatch)
            && wanted.shards() as usize != resolved.value.len()
        {
            report_count_mismatch(py, &resolved.directory, resolved.value.len(), wanted.shards());
        }
        let shards: Box<[StoreHandle]> = resolved
            .value
            .into_iter()
            .enumerate()
            .map(|(shard, store)| StoreHandle {
                store,
                shard,
                closed: AtomicBool::new(false),
                maintenance: settings.maintenance,
            })
            .collect();
        // The count actually opened, which an existing root decides.
        reopen.bind(py).set_item("shards", shards.len())?;
        Ok(Self {
            shards,
            config: HandleConfig::new(
                &directory,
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

    /// The handle of the shard `key` hashes to.
    #[inline]
    fn route(&self, key: Key<'_>) -> &StoreHandle {
        // The shard count came from a validated manifest, so it fits a `u32`.
        let count = u32::try_from(self.shards.len()).unwrap_or(u32::MAX);
        &self.shards[fanout::shard_of_key(key, count)]
    }

    /// The handle of the shard `key` hashes to, for a routed call: refused with `ValueError` if this
    /// thread holds a `transact(key=...)` on another of this root's shards (M3), through any handle.
    /// With no transaction open anywhere in the process, that check is one relaxed load; while any
    /// is open (a `Cache.transact()` on any thread counts), it asks each other shard, which stops at
    /// once for a shard with none and costs a gate entry and a mutex lock for one that has one.
    #[inline]
    fn routed(&self, key: Key<'_>) -> PyResult<&StoreHandle> {
        let handle = self.route(key);
        if Store::any_held_in_process() {
            self.refuse_other_shards(handle.shard)?;
        }
        Ok(handle)
    }

    /// `ValueError` if this thread holds a transaction on any of this root's shards but `shard`.
    /// The stores are shared by every handle on the root, so another handle's transaction counts.
    /// At most one shard can be held: a `transact` on a second one is refused here too.
    #[cold]
    #[inline(never)]
    pub(super) fn refuse_other_shards(&self, shard: usize) -> PyResult<()> {
        let Some(held) = self.shards.iter().find(|h| h.shard != shard && h.store.held_by_this_thread()) else {
            return Ok(());
        };
        Err(PyValueError::new_err(format!(
            "this key is on shard {shard}, but this thread's transaction is on shard {held} of {count}: inside \
             FanoutCache.transact(key=...), only keys on the transaction's shard can be used (see shard_of)",
            held = held.shard,
            count = self.shards.len(),
        )))
    }

    /// For a call over every shard (`call` names it in the message): refused with `ValueError` if
    /// this thread holds a `transact(key=...)` on any of this root's shards, through any handle
    /// (plan 13, decision 2). It would run inside the transaction on one shard and outside it on the
    /// rest, so like a keyed call on another shard it's a mistake either way. The same cost as
    /// `routed`'s check: one relaxed load while no transaction is open anywhere in the process.
    /// Callers check their arguments first and read the clock after, so a bad argument is still a
    /// `TypeError` and a refused call never calls a user's clock.
    ///
    /// It also refuses, before any shard is touched, in a process a fork left unable to use one of
    /// the shards (plan 32, decision 6): a `clear()` that emptied seven shards and then raised on the
    /// eighth would be worse than one that did nothing. One relaxed load per shard otherwise.
    #[inline]
    fn refuse_fan_out(&self, call: &str) -> PyResult<()> {
        for handle in &self.shards {
            handle.store.check_usable().map_err(to_py_err)?;
        }
        if Store::any_held_in_process() { self.refuse_fan_out_slow(call) } else { Ok(()) }
    }

    #[cold]
    #[inline(never)]
    fn refuse_fan_out_slow(&self, call: &str) -> PyResult<()> {
        let Some(held) = self.shards.iter().find(|h| h.store.held_by_this_thread()) else {
            return Ok(());
        };
        Err(PyValueError::new_err(format!(
            "{call} on a FanoutCache covers every shard, but this thread's transaction is on shard {held} of \
             {count}: inside FanoutCache.transact(key=...), only keys on the transaction's shard can be used",
            held = held.shard,
            count = self.shards.len(),
        )))
    }

    /// Shard `shard`'s handle, for a `Transaction` on it.
    pub(super) fn shard_handle(&self, shard: usize) -> &StoreHandle {
        &self.shards[shard]
    }

    /// The handle's settings, for a `Transaction` on one of its shards.
    pub(super) fn config(&self) -> &HandleConfig {
        &self.config
    }

    /// `call` on every shard in order, all under one deadline of the handle's `timeout` (D-027's
    /// one budget, not one each): a closed shard rejoins first, out of the same budget. The first
    /// failure raises, as admin calls do under `durable` (D-028); a timeout names the whole budget.
    fn every_shard<T>(&self, py: Python<'_>, call: impl Fn(&Store, Duration) -> Result<T, Error>) -> PyResult<Vec<T>> {
        let timeout = self.config.timeout;
        let deadline = lockwait::deadline_after(Instant::now(), timeout);
        let mut results = Vec::with_capacity(self.shards.len());
        for handle in &self.shards {
            if !results.is_empty() {
                // Between shards only: after the last one it would throw a finished result away.
                py.check_signals()?;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            let result = handle.ensure_open(left).and_then(|left| call(&handle.store, left));
            results.push(result.map_err(|error| match error {
                Error::Timeout { .. } => to_py_err(Error::Timeout { seconds: timeout.as_secs_f64() }),
                other => to_py_err(other),
            })?);
        }
        Ok(results)
    }
}

impl FanoutCache {
    /// A removal (`clear`, `expire`, `cull`) on every shard under one deadline of `timeout` for the
    /// whole call. It bounds waiting, not work: a chunk already running finishes, and a shard reached
    /// after the deadline still gets its chunks with no wait each, so idle shards are all done even at
    /// a short timeout. Every shard's snapshot is taken first (a closed shard rejoins for it), so
    /// the call removes only what the cache held when it started, and a write made meanwhile on a
    /// shard not yet reached survives, as on `Cache`. A shard that fails doesn't stop the others;
    /// the first failure then raises, with how far the call got (`partial_failure`). Ctrl-C is
    /// checked between shards, not after the last, so a finished call is never thrown away.
    fn remove_everywhere(
        &self,
        py: Python<'_>,
        call: &str,
        timeout: Duration,
        retry: bool,
        remove: impl Fn(&Store, Snapshot, Instant) -> Result<u64, Interrupted> + Sync,
    ) -> PyResult<u64> {
        let deadline = lockwait::deadline_after(Instant::now(), timeout);
        let taken: Vec<Result<Snapshot, Error>> = crate::detach(py, || {
            let left = || deadline.saturating_duration_since(Instant::now());
            self.shards
                .iter()
                .map(|handle| handle.ensure_open(left()).and_then(|_| handle.store.snapshot_until(deadline)))
                .collect()
        });
        let mut removed = 0;
        let mut failures = Vec::new();
        let mut snapshots: Vec<Option<Snapshot>> = Vec::with_capacity(taken.len());
        for (i, (handle, snapshot)) in self.shards.iter().zip(taken).enumerate() {
            if i > 0 {
                self.check_signals_between(py, call, Some(removed), &failures)?;
            }
            let mut snapshot = match snapshot {
                Ok(snapshot) => Some(snapshot),
                Err(error) => {
                    failures.push((handle.shard, error));
                    snapshots.push(None);
                    continue;
                }
            };
            let (n, failed) = remove_on(py, handle, &mut snapshot, deadline, &remove);
            snapshots.push(snapshot);
            removed += n;
            failures.extend(failed.map(|error| (handle.shard, error)));
        }
        // `retry=True`: while every failure is a timeout, run the failed shards again, each round with
        // the whole `timeout`, from the snapshots already taken (a shard that couldn't take one takes
        // it now), adding up what every round removed.
        while retry && !failures.is_empty() && failures.iter().all(|(_, e)| matches!(e, Error::Timeout { .. })) {
            // Ctrl-C between rounds raises with `removed` and `failed_shards`, as between shards.
            self.check_signals_between(py, call, Some(removed), &failures)?;
            crate::detach(py, || std::thread::sleep(Duration::from_millis(1)));
            let deadline = lockwait::deadline_after(Instant::now(), timeout);
            for (shard, _) in std::mem::take(&mut failures) {
                let (n, failed) = remove_on(py, &self.shards[shard], &mut snapshots[shard], deadline, &remove);
                removed += n;
                failures.extend(failed.map(|error| (shard, error)));
            }
        }
        if failures.is_empty() {
            return Ok(removed);
        }
        if retry {
            // Retrying stopped at an error it doesn't retry: raise that, not a `Timeout` the caller
            // asked to have retried.
            failures.sort_by_key(|(_, e)| matches!(e, Error::Timeout { .. }));
        }
        Err(self.partial_failure(py, call, timeout, Some(removed), failures))
    }

    /// The exception a fanned-out call raises when shards failed: the first failure's own type, so
    /// `except Timeout` still works (a timeout names the call's whole budget), with `failed_shards`
    /// (a tuple of the failed shards' indexes, in order) and, for a removal, `removed` (how many it
    /// removed in all, from every shard, the failed ones' committed chunks included), plus a note
    /// naming them. `failures` is never empty.
    fn partial_failure(
        &self,
        py: Python<'_>,
        call: &str,
        timeout: Duration,
        removed: Option<u64>,
        failures: Vec<(usize, Error)>,
    ) -> PyErr {
        let failed: Vec<usize> = failures.iter().map(|(shard, _)| *shard).collect();
        let Some((_, first)) = failures.into_iter().next() else {
            return PyValueError::new_err("partial_failure needs a failure");
        };
        let raised = to_py_err(match first {
            Error::Timeout { .. } => Error::Timeout { seconds: timeout.as_secs_f64() },
            other => other,
        });
        self.annotate(py, raised, call, removed, &failed)
    }

    /// Checks for a signal between two shards. An exception it raises (Ctrl-C) after some shard
    /// already failed carries the same `failed_shards`, `removed` and note as a partial failure.
    fn check_signals_between(
        &self,
        py: Python<'_>,
        call: &str,
        removed: Option<u64>,
        failures: &[(usize, Error)],
    ) -> PyResult<()> {
        py.check_signals().map_err(|raised| {
            if failures.is_empty() {
                return raised;
            }
            let failed: Vec<usize> = failures.iter().map(|(shard, _)| *shard).collect();
            self.annotate(py, raised, call, removed, &failed)
        })
    }

    /// `raised` with `failed_shards`, `removed` (when given) and a note naming them.
    fn annotate(&self, py: Python<'_>, raised: PyErr, call: &str, removed: Option<u64>, failed: &[usize]) -> PyErr {
        let listed = failed.iter().map(ToString::to_string).collect::<Vec<_>>().join(", ");
        let noun = if failed.len() == 1 { "shard" } else { "shards" };
        let shards = self.shards.len();
        let note = match removed {
            Some(removed) => {
                format!(
                    "FanoutCache.{call}() failed on {noun} {listed} of {shards}; it removed {removed} entries in all"
                )
            }
            None => format!("FanoutCache.{call}() failed on {noun} {listed} of {shards}"),
        };
        let value = raised.value(py);
        let annotated = PyTuple::new(py, failed)
            .and_then(|shards| value.setattr("failed_shards", shards))
            .and_then(|()| removed.map_or(Ok(()), |removed| value.setattr("removed", removed)))
            .and_then(|()| value.call_method1("add_note", (note,)).map(|_| ()));
        match annotated {
            Ok(()) => raised,
            Err(error) => error,
        }
    }
}

/// One shard's part of `FanoutCache::remove_everywhere`: what it removed, and its error, if any.
/// Takes the shard's snapshot first if it has none yet.
fn remove_on(
    py: Python<'_>,
    handle: &StoreHandle,
    snapshot: &mut Option<Snapshot>,
    deadline: Instant,
    remove: &(impl Fn(&Store, Snapshot, Instant) -> Result<u64, Interrupted> + Sync),
) -> (u64, Option<Error>) {
    let taken = if let Some(taken) = *snapshot {
        taken
    } else {
        let fresh = crate::detach(py, || {
            handle
                .ensure_open(deadline.saturating_duration_since(Instant::now()))
                .and_then(|_| handle.store.snapshot_until(deadline))
        });
        match fresh {
            Ok(fresh) => *snapshot.insert(fresh),
            Err(error) => return (0, Some(error)),
        }
    };
    match crate::detach(py, || remove(&handle.store, taken, deadline)) {
        Ok(n) => (n, None),
        Err(Interrupted { removed, error }) => (removed, Some(error)),
    }
}

/// Keys per shard page in an `iterkeys` merge, which keeps one page per shard buffered at once:
/// [`PAGE`] split across the shards, but at least `MIN_MERGE_PAGE`, so a shard's page is still
/// worth a read. 64 at the default 8 shards; 32 at 256 shards, about 8,000 keys in all.
fn merge_page(shards: usize) -> i64 {
    const MIN_MERGE_PAGE: i64 = 32;
    (PAGE / i64::try_from(shards).unwrap_or(i64::MAX).max(1)).max(MIN_MERGE_PAGE)
}

/// A lazy iterator over a `FanoutCache`'s keys, one page per fetch, holding no connection between
/// `next()` calls (D-025). Like `Cache`'s, it isn't a snapshot: a key stored or deleted while it
/// runs may or may not be seen, but no key is yielded twice and, for `iterkeys`, every key comes
/// out in order.
#[pyclass(frozen, module = "diskcache_oxide")]
pub(crate) struct FanoutKeyIterator {
    cache: Py<FanoutCache>,
    prefix: Option<String>,
    walk: Mutex<Walk>,
}

/// Where a [`FanoutKeyIterator`] is.
enum Walk {
    /// `__iter__`: shard `shard` in insertion order, then the next shard from its start.
    /// `shard` counts the shards walked so far; `reverse` walks them last to first, each newest first.
    Shards { shard: usize, cursor: Cursor, buffer: VecDeque<OwnedKey>, reverse: bool },
    /// `iterkeys`: a k-way merge. `heads` holds each shard's next key, and `shards[i]` the keys
    /// buffered behind it. A shard in `pending` has nothing buffered: it is read at the start of the
    /// next `next()`, before any key is chosen, so an error there loses nothing and can be retried.
    Merge { reverse: bool, heads: BinaryHeap<Head>, shards: Vec<MergeShard>, pending: Vec<usize> },
}

impl Walk {
    fn merge(shards: usize, reverse: bool) -> Self {
        Self::Merge {
            reverse,
            heads: BinaryHeap::with_capacity(shards),
            shards: (0..shards).map(|_| MergeShard { cursor: Cursor::Start, buffer: VecDeque::new() }).collect(),
            // Every shard is read on the first `next()`, shard 0 first.
            pending: (0..shards).rev().collect(),
        }
    }
}

/// One shard's place in an `iterkeys` merge.
struct MergeShard {
    cursor: Cursor,
    buffer: VecDeque<OwnedKey>,
}

/// A shard's next key in the merge. The heap's greatest is the next key out: the smallest key
/// ascending, the largest in reverse. Keys compare as `OwnedKey`s: `str` keys before typed keys,
/// each by its bytes, which is the `(key_type, key)` order SQLite gives each shard's pages (for
/// `str` keys, code-point order, as `sorted()` gives). One key lives in one shard, so two heads are
/// never equal.
#[derive(PartialEq, Eq)]
struct Head {
    key: OwnedKey,
    shard: usize,
    reverse: bool,
}

impl Ord for Head {
    fn cmp(&self, other: &Self) -> KeyOrdering {
        let ascending = other.key.cmp(&self.key).then(other.shard.cmp(&self.shard));
        if self.reverse { ascending.reverse() } else { ascending }
    }
}

impl PartialOrd for Head {
    fn partial_cmp(&self, other: &Self) -> Option<KeyOrdering> {
        Some(self.cmp(other))
    }
}

impl FanoutKeyIterator {
    fn new(cache: Py<FanoutCache>, walk: Walk, prefix: Option<String>) -> Self {
        Self { cache, prefix, walk: Mutex::new(walk) }
    }

    /// The next page of `shard`'s keys live at `now` after `cursor`, waiting no later than `deadline`.
    fn page(
        &self,
        shard: usize,
        size: i64,
        order: Order,
        cursor: &Cursor,
        deadline: Instant,
        now: f64,
    ) -> Result<(Vec<OwnedKey>, Cursor), Error> {
        let handle = &self.cache.get().shards[shard];
        let left = deadline.saturating_duration_since(Instant::now());
        let left = handle.ensure_open(left)?;
        handle.store.keys_page_of(size, left, order, self.prefix.as_deref(), cursor, now)
    }
}

#[pymethods]
impl FanoutKeyIterator {
    /// Lets the garbage collector see the cache it holds, as `Cache`'s `KeyIterator` does.
    fn __traverse__(&self, visit: PyVisit<'_>) -> Result<(), PyTraverseError> {
        visit.call(&self.cache)
    }

    fn __iter__(slf: Py<Self>) -> Py<Self> {
        slf
    }

    /// The next key. The reads one `next()` makes (every shard's first page, on the first call of a
    /// merge) share one deadline of the cache's `timeout`. Refused inside a `transact(key=...)` on
    /// this thread, as creating the iterator is, so one made before the block can't walk inside it.
    fn __next__(&self, py: Python<'_>) -> PyResult<Option<Py<PyAny>>> {
        self.cache.get().refuse_fan_out("iteration")?;
        // As `Cache`'s iterator: never wait for the state while attached (the gate's rules), and
        // another thread inside `next()` is an error, as for a generator.
        let mut walk = match self.walk.try_lock() {
            Ok(walk) => walk,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => return Err(PyValueError::new_err("iterator already executing")),
        };
        let timeout = self.cache.get().config.timeout;
        let deadline = lockwait::deadline_after(Instant::now(), timeout);
        let whole = |error| match error {
            Error::Timeout { .. } => to_py_err(Error::Timeout { seconds: timeout.as_secs_f64() }),
            other => to_py_err(other),
        };
        match &mut *walk {
            Walk::Shards { shard, cursor, buffer, reverse } => loop {
                if let Some(key) = buffer.pop_front() {
                    return crate::codec::key::decode_owned(py, &key).map(Some);
                }
                let shards = self.cache.get().shards.len();
                if *shard >= shards {
                    return Ok(None);
                }
                let (at, order) =
                    if *reverse { (shards - 1 - *shard, Order::InsertedReverse) } else { (*shard, Order::Inserted) };
                // Each page hides what has expired by the time it's read (D-060).
                let now = self.cache.get().config.now(py)?;
                let (keys, next) = self.page(at, PAGE, order, cursor, deadline, now).map_err(whole)?;
                if keys.is_empty() {
                    *shard += 1;
                    *cursor = Cursor::Start;
                } else {
                    *cursor = next;
                    buffer.extend(keys);
                }
            },
            Walk::Merge { reverse, heads, shards, pending } => {
                let size = merge_page(shards.len());
                let order = Order::Key { reverse: *reverse };
                // The clock is read only when a page is, once for every page this call reads.
                let now = if pending.is_empty() { 0.0 } else { self.cache.get().config.now(py)? };
                while let Some(&shard) = pending.last() {
                    let state = &mut shards[shard];
                    let (keys, next) = self.page(shard, size, order, &state.cursor, deadline, now).map_err(whole)?;
                    let mut keys = VecDeque::from(keys);
                    if let Some(key) = keys.pop_front() {
                        state.cursor = next;
                        state.buffer = keys;
                        heads.push(Head { key, shard, reverse: *reverse });
                    }
                    // An empty page: this shard is done, and leaves the merge.
                    pending.pop();
                }
                let Some(Head { key, shard, .. }) = heads.pop() else { return Ok(None) };
                match shards[shard].buffer.pop_front() {
                    Some(next) => heads.push(Head { key: next, shard, reverse: *reverse }),
                    None => pending.push(shard),
                }
                crate::codec::key::decode_owned(py, &key).map(Some)
            }
        }
    }
}

/// The `Caches` registry's open (plan 15): `FanoutCache(...)`, except that `shards=n` is the count
/// for a new root only, and an existing root keeps its stored count instead of raising
/// `LayoutMismatchError`. The registry compares `.shards` with `n` and warns. `shards` is required:
/// `None` is `FanoutCache`'s own lenient form, so the registry never passes it here.
#[pyfunction]
#[pyo3(signature = (
    directory,
    *,
    timeout = None,
    shards,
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
    raise_on_mismatch = false,
    maintenance_interval = None,
))]
#[allow(clippy::too_many_arguments)]
#[pyo3(name = "_open_fanout_keeping_stored")]
pub(crate) fn open_fanout_keeping_stored(
    py: Python<'_>,
    directory: PathBuf,
    timeout: Option<&Bound<'_, PyAny>>,
    shards: &Bound<'_, PyAny>,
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
    raise_on_mismatch: bool,
    maintenance_interval: Option<&Bound<'_, PyAny>>,
) -> PyResult<FanoutCache> {
    FanoutCache::construct(
        py,
        directory,
        timeout,
        Some(shards),
        // The registry reports a kept count itself; asked to raise, a mismatch is an open failure.
        if raise_on_mismatch { CountMismatch::Raise } else { CountMismatch::Quiet },
        size_limit,
        cull_limit,
        eviction_policy,
        compress,
        compress_all,
        serializer,
        pickle,
        types,
        clock,
        max_connections,
        sqlite_cache_size,
        wal_size_limit,
        wal_checkpoint,
        on_decode_error,
        durable,
        maintenance_interval,
    )
}

impl Drop for FanoutCache {
    /// A cache dropped without `close()`: releases every shard still open, as `close()` does but
    /// with no checkpoint, detached on a large WAL as `Cache`'s drop is.
    fn drop(&mut self) {
        let open: Vec<&std::sync::Arc<Store>> =
            self.shards.iter().filter(|h| !h.closed.swap(true, Ordering::AcqRel)).map(|h| &h.store).collect();
        if open.is_empty() {
            return;
        }
        let detached = open.iter().any(|s| s.closing_on_a_large_wal())
            && Python::try_attach(|py| crate::detach(py, || Store::close_all(&open, None))).is_some();
        if !detached {
            Store::close_all(&open, None);
        }
    }
}

/// About how many file descriptors opening one shard takes: its pin, the connection the open
/// seeds the pool with (the database and its `-wal`), and the shared `-shm`. Each further pooled
/// connection a shard opens in use adds two more.
#[cfg(unix)]
const FDS_PER_SHARD: u64 = 4;

/// The exception a failed open raises. An I/O failure opening a shard when this process can't
/// have that many more files open (`ulimit -n`) is almost always that limit, which SQLite reports
/// only as "unable to open database file": say so, with the numbers, and keep SQLite's as the
/// cause. The check runs after the failed open has released its shards, so it compares the
/// limit with what is open now plus what the shards need, not with a count taken mid-failure.
#[cfg(unix)]
fn open_error(py: Python<'_>, error: Error, shards: Option<u32>) -> PyErr {
    let Some(message) = shards.and_then(|shards| fd_shortfall(&error, shards)) else { return to_py_err(error) };
    let raised = pyo3::exceptions::PyOSError::new_err((libc::EMFILE, message));
    raised.set_cause(py, Some(to_py_err(error)));
    raised
}

/// The exception a failed open raises. Windows has no per-process open-file limit to explain
/// (SQLite and std use Win32 handles, limited only by memory), so it's the plain error.
#[cfg(not(unix))]
fn open_error(_py: Python<'_>, error: Error, _shards: Option<u32>) -> PyErr {
    to_py_err(error)
}

/// The message for an open that failed for want of file descriptors, or `None` if that's not it.
#[cfg(unix)]
fn fd_shortfall(error: &Error, shards: u32) -> Option<String> {
    let io = match error {
        Error::SqliteIo { .. } => true,
        Error::Io { source, .. } => matches!(source.raw_os_error(), Some(libc::EMFILE | libc::ENFILE)),
        _ => false,
    };
    if !io {
        return None;
    }
    let soft = soft_fd_limit()?;
    let open = open_fds()?;
    let need = FDS_PER_SHARD * u64::from(shards);
    (open + need > soft).then(|| {
        format!(
            "a FanoutCache with {shards} shards needs about {need} file descriptors to open ({FDS_PER_SHARD} per \
             shard, and 2 more per connection each shard opens in use), but this process may have only {soft} \
             open (its soft RLIMIT_NOFILE, `ulimit -n`) and already has {open}; use fewer shards, or raise the \
             limit (`ulimit -n`, or `resource.setrlimit(resource.RLIMIT_NOFILE, ...)`)"
        )
    })
}

/// This process's soft limit on open files, if it has a finite one.
#[cfg(unix)]
#[allow(unsafe_code)]
fn soft_fd_limit() -> Option<u64> {
    let mut limit = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // SAFETY: `getrlimit` only writes the struct it is given, which lives for the call.
    let ok = unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &raw mut limit) } == 0;
    (ok && limit.rlim_cur != libc::RLIM_INFINITY).then_some(limit.rlim_cur)
}

/// How many file descriptors this process has open now (its `/dev/fd` entries).
#[cfg(unix)]
fn open_fds() -> Option<u64> {
    let dir = if cfg!(target_os = "linux") { "/proc/self/fd" } else { "/dev/fd" };
    std::fs::read_dir(dir).ok().map(|entries| entries.count() as u64)
}

/// The `shards=` argument: `None` (the stored count, or 8 for a new root) or an int from 1 to 256.
fn shard_count(shards: Option<&Bound<'_, PyAny>>) -> PyResult<Option<Manifest>> {
    let Some(n) = whole("shards", shards)? else { return Ok(None) };
    match u32::try_from(n).ok().and_then(|n| Manifest::new(n).ok()) {
        Some(manifest) => Ok(Some(manifest)),
        _ => Err(PyValueError::new_err(format!(
            "shards must be between {} and {}, got {n}",
            fanout::MIN_SHARDS,
            fanout::MAX_SHARDS
        ))),
    }
}

/// Logs that `FanoutCache(directory, shards=requested)` opened a root that keeps `stored` shards, at
/// `WARNING` on the `diskcache_oxide` logger, once per process per root and pair of counts. Deduped
/// through a Python dict's `setdefault`, with no lock a thread could hold at `fork()`, as
/// `report_redirect` is. The message is a `%s` template so an error tracker groups the reports.
/// Never fails.
fn report_count_mismatch(py: Python<'_>, directory: &std::path::Path, stored: usize, requested: u32) {
    static REPORTED: pyo3::sync::PyOnceLock<Py<pyo3::types::PyDict>> = pyo3::sync::PyOnceLock::new();
    let _ = (|| -> PyResult<()> {
        let reported = REPORTED.get_or_try_init(py, || Ok::<_, PyErr>(pyo3::types::PyDict::new(py).unbind()))?;
        let real = std::fs::canonicalize(directory).unwrap_or_else(|_| directory.to_path_buf());
        let mine = pyo3::types::PyDict::new(py);
        let stored_mine = reported.bind(py).call_method1("setdefault", ((real, stored, requested), &mine))?;
        if !stored_mine.is(&mine) {
            return Ok(());
        }
        let path = directory.display().to_string();
        let extra = pyo3::types::PyDict::new(py);
        extra.set_item("directory", &path)?;
        extra.set_item("stored_shards", stored)?;
        extra.set_item("requested_shards", requested)?;
        let kwargs = pyo3::types::PyDict::new(py);
        kwargs.set_item("extra", extra)?;
        super::logger(py)?.call_method(
            "warning",
            (
                "FanoutCache at %s has %s shards but shards=%s was asked for; using the %s it has. Changing the \
                 count needs a new directory; pass raise_on_mismatch=True to raise LayoutMismatchError instead",
                path.as_str(),
                stored,
                requested,
                stored,
            ),
            Some(&kwargs),
        )?;
        Ok(())
    })();
}

/// Every shard's store, in shard order.
type Shards = Vec<std::sync::Arc<Store>>;

/// Opens the root's manifest, then every shard under one deadline of the handle's `timeout`. With
/// no `max_connections`, the total is two per shard, and never fewer than a plain cache's default.
/// A failure comes with the shard count once the manifest has given it, for [`open_error`].
///
/// Under `ForNewRoot(n)` (the registry's open, plan 15), the settings are checked against `n`
/// before anything touches disk, so a setting that's wrong for the registration raises as a bad
/// setting always has, whatever is on disk. If the root keeps another count and the settings fit
/// `n` but not it, the open is `StoredShardsRefuseSettings`, a layout error the registry reports.
///
/// The root is `root`, or its versioned subdirectory when `root` holds a `FanoutCache` in another
/// format, as a whole: the manifest's format or any shard database's (plan 26). The result says which.
fn open(
    root: &std::path::Path,
    settings: &Settings,
    request: ShardRequest,
) -> Result<Resolved<Shards>, (Error, Option<u32>)> {
    let deadline = lockwait::deadline_after(Instant::now(), settings.timeout);
    let base_for = |root: &std::path::Path, shards: u32| {
        let total = settings.max_connections.unwrap_or_else(|| Store::default_total_connections(shards));
        // The role is set per shard by `open_shards`.
        settings.options(root.to_path_buf(), total, Role::Plain)
    };
    if let ShardRequest::ForNewRoot(wanted) = request {
        Store::check_shard_settings(&base_for(root, wanted.shards()), wanted.shards()).map_err(|e| (e, None))?;
    }
    // The shard count once a manifest has given it, for `open_error`'s file-descriptor message.
    let opening = std::cell::Cell::new(None);
    let attempt = |root: &std::path::Path| {
        opening.set(None);
        // An exact count is checked here, after the format, not by `open_manifest`: an old root in
        // another format redirects whatever its count (plan 26), so its count can't refuse first.
        let open_request = match request {
            ShardRequest::Exactly(wanted) => ShardRequest::ForNewRoot(wanted),
            other => other,
        };
        let manifest: Manifest = fanout::open_manifest(root, open_request)?;
        let base = base_for(root, manifest.shards());
        if let ShardRequest::Exactly(wanted) | ShardRequest::ForNewRoot(wanted) = request
            && wanted != manifest
        {
            // A root in another format is redirected, not judged by settings for a cache this open
            // won't use: its shard 0 is looked at before the stored count is.
            if let Some(version) =
                layout::read_format(&root.join(fanout::shard_dirname(0)), settings.timeout, deadline)?
                && version != 0
                && version != FORMAT_VERSION
            {
                let path = Some(diskcache_oxide_core::open::db_path(&root.join(fanout::shard_dirname(0))));
                return Err(Error::FormatMismatch { found: version, expected: FORMAT_VERSION, path });
            }
            if let ShardRequest::Exactly(wanted) = request {
                return Err(Error::ShardCountMismatch { stored: manifest.shards(), requested: wanted.shards() });
            }
            if let Err(Error::InvalidSetting(reason)) = Store::check_shard_settings(&base, manifest.shards()) {
                return Err(Error::StoredShardsRefuseSettings {
                    stored: manifest.shards(),
                    requested: wanted.shards(),
                    reason,
                });
            }
        }
        opening.set(Some(manifest.shards()));
        Store::open_shards(&base, manifest, deadline).inspect_err(|error| {
            // Redirected: the next attempt's count, not this root's, is the one an error should name.
            if matches!(error, Error::FormatMismatch { .. }) {
                opening.set(None);
            }
        })
    };
    let release = |stores: Vec<std::sync::Arc<Store>>| Store::close_all(&stores.iter().collect::<Vec<_>>(), None);
    layout::resolve(root, layout::Kind::Fanout, settings.timeout, deadline, attempt, release).map_err(|error| {
        match error {
            Error::Timeout { .. } => (Error::Timeout { seconds: settings.timeout.as_secs_f64() }, None),
            other => (other, opening.get()),
        }
    })
}
