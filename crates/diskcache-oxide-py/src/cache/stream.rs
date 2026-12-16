//! Values that never have to be in memory at once (plan 36, step 2): `set(key, source, read=True)`
//! stores from a file object or an iterable of chunks, and `get(key, read=True)` and `read(key)`
//! hand back a [`ValueReader`].
//!
//! A source is the caller's code, so it is read with nothing held: no lock, no connection, no gate
//! level. Its bytes go to a temp file as they arrive (`spill::StreamWriter`), and only the commit at
//! the end is a cache operation, which is all a `retry=True` call repeats: a source can't be read
//! twice.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError, Weak};

use diskcache_oxide_core::key::Key;
use diskcache_oxide_core::ops::{Decode, Hit, Value, Version};
use diskcache_oxide_core::rows::Tag;
use diskcache_oxide_core::schema::{MODE_BYTES, MODE_PACKED, unpacked};

/// `bytes`, compressed in its value file.
const PACKED_BYTES: i64 = MODE_PACKED | MODE_BYTES;
use diskcache_oxide_core::spill::{Encoding, Inflated, OpenedFile, StreamWriter, Streamed};
use diskcache_oxide_core::store::Store;
use diskcache_oxide_core::{Error, compress};
use diskcache_oxide_core::{Result as CoreResult, ValueRef};
use pyo3::buffer::PyBuffer;
use pyo3::exceptions::{
    PyKeyError, PyMemoryError, PyOSError, PyRuntimeError, PyStopIteration, PyTypeError, PyValueError,
};
use pyo3::prelude::*;
use pyo3::sync::MutexExt;
use pyo3::types::{PyByteArray, PyBytes, PyMemoryView, PyString};

use super::{Compress, DecodePolicy, HandleConfig, Row, StoreHandle, Wants, damaged_frame, retrying};
use crate::durable::Op;
use crate::to_py_err;

/// How much a source is asked for at a time, and how much a reader's iteration yields. Plan 35
/// measured 1 MiB against diskcache's 4 MiB: as fast, at a quarter of the memory.
const CHUNK: usize = 1 << 20;

/// What a `read=True` value is, decided before anything is read from it.
pub(super) enum Source<'a, 'py> {
    /// `bytes`, or a `bytearray` or `memoryview` copied to `bytes`: stored as an ordinary value, as
    /// diskcache stores `bytes` under `read=True`.
    Whole(Bound<'py, PyAny>),
    /// A file object or an iterable of chunks, still to be read.
    Stream(&'a Bound<'py, PyAny>),
}

/// Sorts `value` for `set(..., read=True)`. A `str` is refused here, with nothing read and nothing
/// stored (D-001's rule: no value is stored as something other than what the caller passed).
pub(super) fn classify<'a, 'py>(value: &'a Bound<'py, PyAny>) -> PyResult<Source<'a, 'py>> {
    if value.is_instance_of::<PyBytes>() {
        return Ok(Source::Whole(value.clone()));
    }
    if value.is_instance_of::<PyByteArray>() || value.is_instance_of::<PyMemoryView>() {
        let bytes = PyBuffer::<u8>::get(value)?.to_vec(value.py())?;
        return Ok(Source::Whole(PyBytes::new(value.py(), &bytes).into_any()));
    }
    if value.is_instance_of::<PyString>() {
        return Err(PyTypeError::new_err(
            "read=True needs a binary file object, an iterable of bytes chunks, or bytes; got a str",
        ));
    }
    Ok(Source::Stream(value))
}

/// One chunk from a source into the writer; how many bytes it held. A store failure is the inner
/// `Err`, so a durable handle can answer it; a wrong chunk is the outer one, which always raises.
fn push(chunk: &Bound<'_, PyAny>, writer: &mut StreamWriter) -> PyResult<Result<usize, Error>> {
    if let Ok(bytes) = chunk.cast::<PyBytes>() {
        let data = bytes.as_bytes();
        return Ok(writer.write(data).map(|()| data.len()));
    }
    if chunk.is_instance_of::<PyString>() {
        return Err(PyTypeError::new_err(
            "read=True needs bytes from its source; got a str (is the file open in text mode?)",
        ));
    }
    let Ok(buffer) = PyBuffer::<u8>::get(chunk) else {
        let kind = chunk.get_type().qualname()?;
        return Err(PyTypeError::new_err(format!("read=True needs bytes from its source; got {kind}")));
    };
    // Copied: a `bytearray` can be resized by another thread while the write runs detached.
    let data = buffer.to_vec(chunk.py())?;
    Ok(writer.write(&data).map(|()| data.len()))
}

/// Reads `source` to its end into `writer`: `source.read(n)` until it returns nothing, or
/// `source.readinto(buffer)`, or the chunks `source` yields when iterated.
fn feed(py: Python<'_>, source: &Bound<'_, PyAny>, writer: &mut StreamWriter) -> PyResult<Result<(), Error>> {
    macro_rules! pushed {
        ($chunk:expr) => {
            match push($chunk, writer)? {
                Ok(n) => n,
                Err(error) => return Ok(Err(error)),
            }
        };
    }
    if let Ok(read) = source.getattr("read") {
        loop {
            let chunk = read.call1((CHUNK,))?;
            // `None` is what a non-blocking raw file returns for "nothing yet": not an end we can
            // tell from one, so it's refused as any wrong chunk is.
            if pushed!(&chunk) == 0 {
                return Ok(Ok(()));
            }
        }
    }
    if let Ok(readinto) = source.getattr("readinto") {
        let buffer = PyByteArray::new_with(py, CHUNK, |_| Ok(()))?;
        loop {
            let n: usize = readinto.call1((&buffer,))?.extract()?;
            if n == 0 {
                return Ok(Ok(()));
            }
            let data = buffer.to_vec();
            let filled =
                data.get(..n).ok_or_else(|| PyValueError::new_err("readinto() returned more than it was given"))?;
            if let Err(error) = writer.write(filled) {
                return Ok(Err(error));
            }
        }
    }
    let Ok(chunks) = source.try_iter() else {
        let kind = source.get_type().qualname()?;
        return Err(PyTypeError::new_err(format!(
            "read=True needs a binary file object, an iterable of bytes chunks, or bytes; got {kind}"
        )));
    };
    for chunk in chunks {
        pushed!(&chunk?);
    }
    Ok(Ok(()))
}

impl HandleConfig {
    /// `set` or `add` (`add`) of a value read from `source`. The source is read once, to its end,
    /// before any cache operation; only the commit is retried.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn put_stream(
        &self,
        py: Python<'_>,
        handle: &StoreHandle,
        key: Key<'_>,
        source: &Bound<'_, PyAny>,
        expire: Option<f64>,
        tag: Option<Tag<'_>>,
        add: bool,
        retry: bool,
        compress: Compress,
    ) -> PyResult<bool> {
        let store = &*handle.store;
        // Before the first chunk: a source is Python code, and none runs under the write lock.
        if store.held_by_this_thread() {
            return Err(PyRuntimeError::new_err(
                "a value can't be stored from a source (read=True) inside this thread's transaction on the cache",
            ));
        }
        let op = if add { Op::Add } else { Op::Set };
        // The writer stores a value that doesn't shrink as it is, and a small one in the database.
        let mut writer = StreamWriter::new(store.directory(), compress.level(store, true));
        let fed = match feed(py, source, &mut writer)? {
            Ok(()) => writer.finish(),
            Err(error) => Err(error),
        };
        let streamed = match fed {
            Ok(streamed) => streamed,
            Err(error) => {
                let now = self.now(py)?;
                return Ok(self.attempt::<bool>(py, store, op, now, Err(error))?.unwrap_or(false));
            }
        };
        // `expire` counts from the commit, so the clock is read on each attempt, after the source.
        match streamed {
            Streamed::Inline(bytes) => retrying(py, retry, || {
                let value = Value::Bytes { mode: MODE_BYTES, data: &bytes };
                let now = self.now(py)?;
                let stored = handle.run(self.timeout, |timeout| {
                    if add {
                        store.add_tagged(timeout, key, value, expire, tag, now)
                    } else {
                        store.set_tagged(timeout, key, value, expire, tag, now)
                    }
                });
                Ok(self.attempt(py, store, op, now, stored)?.unwrap_or(false))
            }),
            Streamed::File(file) => retrying(py, retry, || {
                let now = self.now(py)?;
                let timeout = self.timeout;
                // One release around the commit's rename and unlinks (plan 37, decision 1).
                let stored = crate::detach(py, || {
                    handle.run(timeout, |timeout| {
                        store.commit_streamed(timeout, key, &file, MODE_BYTES, add, expire, tag, now)
                    })
                });
                Ok(self.attempt(py, store, op, now, stored)?.unwrap_or(false))
            }),
        }
    }

    /// `get(key, read=True)`: a reader over the live `bytes` value of `key`, or the default.
    pub(super) fn get_reader(
        &self,
        py: Python<'_>,
        handle: &StoreHandle,
        key: Key<'_>,
        default: Option<Py<PyAny>>,
        wants: Wants,
    ) -> PyResult<Py<PyAny>> {
        match self.open_reader(py, handle, key, wants.tag)? {
            Some(hit) => {
                let reader = Py::new(py, hit.value)?.into_any();
                wants.answer(py, reader, hit.expire_time, hit.tag.as_ref())
            }
            None => wants.answer(py, default.unwrap_or_else(|| py.None()), None, None),
        }
    }

    /// `read(key)`: as `get(key, read=True)`, but a miss raises `KeyError(key)`.
    pub(super) fn read_reader(
        &self,
        py: Python<'_>,
        handle: &StoreHandle,
        key: &Bound<'_, PyAny>,
        name: Key<'_>,
    ) -> PyResult<Py<PyAny>> {
        match self.open_reader(py, handle, name, false)? {
            Some(hit) => Ok(Py::new(py, hit.value)?.into_any()),
            None => Err(PyKeyError::new_err(key.clone().unbind())),
        }
    }

    fn open_reader(
        &self,
        py: Python<'_>,
        handle: &StoreHandle,
        key: Key<'_>,
        with_tag: bool,
    ) -> PyResult<Option<Hit<ValueReader>>> {
        let store = &*handle.store;
        let now = self.now(py)?;
        // Any mode but `bytes`, compressed or not, is refused, so its file is never opened.
        let opened = handle.run(self.timeout, |timeout| {
            let refused = |mode| mode != MODE_BYTES && mode != PACKED_BYTES;
            store.get_decoded(timeout, key, now, with_tag, refused, Open)
        });
        let Some(found) = self.attempt(py, store, Op::Get, now, opened)? else { return Ok(None) };
        let Some(Hit { value, expire_time, version, tag, key: stored_key }) = found else {
            store.stats().record(false);
            return Ok(None);
        };
        let content = match value {
            Opened::Inline(bytes) => Content::Inline(bytes),
            Opened::File { file, len } => Content::File { file, len },
            Opened::Frame { file, len, trusted } => {
                // A frame found damaged part way is deleted as a `get` would delete it, which is
                // under every policy but 'raise'.
                let delete = !matches!(self.on_decode_error, DecodePolicy::Raise);
                let damage = Damage { store: Arc::downgrade(&handle.store), version, delete };
                Content::Frame(Frame::new(file, len, trusted, damage).map_err(to_py_err)?)
            }
            Opened::Damaged => {
                // A row that can't be a compressed value: what a `get` of it does.
                let (mode, e) = (PACKED_BYTES, damaged_frame());
                self.decode_failed(py, store, handle.shard, key, Op::Get, mode, e, Row::Stored(version))?;
                store.stats().record(false);
                return Ok(None);
            }
            // A mode this build doesn't know may be a later release's `bytes`: a value that can't be
            // read here, as `get` finds it (`ForeignValueError`, or a miss that keeps the row), and
            // never a `TypeError` that no `on_decode_error` or `durable` handle could answer.
            Opened::Other(mode) if crate::codec::Mode::from_column(mode).is_none() => {
                let e = crate::codec::refusal(mode);
                self.decode_failed(py, store, handle.shard, key, Op::Get, mode, e, Row::Stored(version))?;
                store.stats().record(false);
                return Ok(None);
            }
            Opened::Other(mode) => {
                store.stats().record(true);
                return Err(PyTypeError::new_err(format!(
                    "read=True and read() return a reader over a bytes value; this key holds {}",
                    mode_name(mode)
                )));
            }
        };
        store.stats().record(true);
        Ok(Some(Hit { value: ValueReader::new(content), expire_time, version, tag, key: stored_key }))
    }
}

/// What kind of value a mode is, for the `TypeError` a reader of a non-`bytes` value gets.
fn mode_name(mode: i64) -> &'static str {
    use diskcache_oxide_core::schema::{MODE_INT, MODE_PICKLE, MODE_REAL, MODE_STR};
    match unpacked(mode).unwrap_or(mode) {
        MODE_STR => "a str",
        MODE_INT => "an int",
        MODE_REAL => "a float",
        MODE_PICKLE => "a pickled value",
        _ => "a value that isn't bytes",
    }
}

/// The decoder behind a reader: keeps a `bytes` value's file open, copies an inline one, and
/// reports any other mode without touching its value.
struct Open;

/// What [`Open`] found in a row.
enum Opened {
    Inline(Vec<u8>),
    File {
        file: OpenedFile,
        len: u64,
    },
    /// A compressed value: `len` is the value's length as the row records it, and `trusted` whether
    /// the file is long enough for that to be believed before the frame has been read.
    Frame {
        file: OpenedFile,
        len: u64,
        trusted: bool,
    },
    /// A row marked compressed that can't be: no file, or no length.
    Damaged,
    /// A value of another mode.
    Other(i64),
}

impl Decode<Opened> for Open {
    fn value(&mut self, mode: i64, value: ValueRef<'_>) -> CoreResult<Opened> {
        Ok(match value {
            ValueRef::Blob(bytes) if mode == MODE_BYTES => Opened::Inline(bytes.to_vec()),
            // A compressed value is always a file: the core passes nothing for a row without one.
            _ if mode == PACKED_BYTES => Opened::Damaged,
            _ => Opened::Other(mode),
        })
    }

    fn file(&mut self, mode: i64, file: OpenedFile) -> CoreResult<Option<Opened>> {
        if mode != MODE_BYTES && mode != PACKED_BYTES {
            return Ok(Some(Opened::Other(mode)));
        }
        // The row's length is untrusted until the file agrees with it; a short file is a miss.
        let Some(size) = file.len()? else { return Ok(None) };
        Ok(Some(match file.encoding() {
            Encoding::Raw => Opened::File { file, len: size },
            Encoding::Zstd(Some(len)) => {
                Opened::Frame { file, len, trusted: len <= size.saturating_mul(compress::TRUSTED_RATIO) }
            }
            Encoding::Zstd(None) => Opened::Damaged,
        }))
    }
}

/// What a reader reads from.
enum Content {
    Inline(Vec<u8>),
    File { file: OpenedFile, len: u64 },
    Frame(Frame),
}

/// A compressed value being read: one zstd frame, taken from its start to its end, once.
struct Frame {
    file: OpenedFile,
    /// The value's length as its row records it. Until the frame has ended exactly there it is
    /// the row's word, not a fact.
    len: u64,
    /// Whether the file is long enough for `len` to be allocated at once.
    trusted: bool,
    /// Held across a read, with the interpreter released inside it: the pieces of a frame only
    /// come in order. Always taken with `lock_py_attached`, which gives the interpreter up to wait.
    state: Mutex<FrameState>,
    damage: Damage,
}

struct FrameState {
    inflater: compress::Inflater,
    /// The frame has been read to its end and its checksum agreed.
    ended: bool,
    /// A read failed, which leaves the inflater part way through nothing it can resume. Also set
    /// for as long as a read is under way and cleared only when it has moved the position on, so a
    /// read that leaves early for any reason (no memory, a panic) leaves the frame failed instead of
    /// an inflater that is ahead of the position, whose next bytes would be handed out as the wrong
    /// ones.
    failed: Option<Failed>,
}

#[derive(Clone, Copy)]
enum Failed {
    Damaged,
    Io,
}

/// What a reader does about a frame it finds damaged part way through.
struct Damage {
    /// Weak: a reader left open doesn't keep its cache's store alive.
    store: Weak<Store>,
    version: Version,
    delete: bool,
}

impl Frame {
    fn new(file: OpenedFile, len: u64, trusted: bool, damage: Damage) -> CoreResult<Self> {
        let state = FrameState { inflater: file.inflater()?, ended: false, failed: None };
        Ok(Self { file, len, trusted, state: Mutex::new(state), damage })
    }

    /// The next `want` bytes (all that is left if `None`) as a new `bytes`, moving `position` on.
    fn read(&self, py: Python<'_>, position: &AtomicU64, want: Option<u64>) -> PyResult<Py<PyBytes>> {
        // A poisoned lock is a read that panicked part way: `failed` is still set, so it is safe.
        let mut state = self.state.lock_py_attached(py).unwrap_or_else(PoisonError::into_inner);
        let (start, take) = self.next(&mut state, position, want)?;
        // A whole value the row can't be trusted on is checked first, with nothing kept: after
        // that its length is a fact, and it is inflated straight into its `bytes`, held once.
        let whole = start == 0 && take as u64 == self.len;
        let exact = self.trusted || take <= CHUNK || (whole && self.checked(&mut state)?);
        let bytes = if exact {
            let mut outcome = Ok(Inflated::Filled);
            let bytes = PyBytes::new_with(py, take, |buf| {
                outcome = self.fill(&mut state, buf, start);
                Ok(())
            })?;
            self.settle(&mut state, outcome)?;
            bytes
        } else {
            // The row claims more than the file could plausibly hold, and this is a piece of it:
            // grow with the data, so a damaged row can't make this allocate much more than is
            // really there.
            let mut value = Vec::new();
            while value.len() < take {
                let (at, step) = (value.len(), CHUNK.min(take - value.len()));
                value.try_reserve(step).map_err(|_| PyMemoryError::new_err(()))?;
                value.resize(at + step, 0);
                let outcome = self.fill(&mut state, &mut value[at..], start + at as u64);
                self.settle(&mut state, outcome)?;
            }
            PyBytes::new_with(py, value.len(), |buf| {
                buf.copy_from_slice(&value);
                Ok(())
            })?
        };
        Self::done(&mut state, position, start + take as u64);
        Ok(bytes.unbind())
    }

    /// Up to `room` bytes, for `readinto`.
    fn read_piece(&self, py: Python<'_>, position: &AtomicU64, room: usize) -> PyResult<Vec<u8>> {
        let mut state = self.state.lock_py_attached(py).unwrap_or_else(PoisonError::into_inner);
        let (start, take) = self.next(&mut state, position, Some(room as u64))?;
        let mut piece = Vec::new();
        piece.try_reserve_exact(take).map_err(|_| PyMemoryError::new_err(()))?;
        piece.resize(take, 0);
        let outcome = self.fill(&mut state, &mut piece, start);
        self.settle(&mut state, outcome)?;
        Self::done(&mut state, position, start + take as u64);
        Ok(piece)
    }

    /// Where the next read starts and how long it is, or the error an earlier failure left. Marks
    /// the frame failed until [`Frame::done`] says the read finished.
    fn next(&self, state: &mut FrameState, position: &AtomicU64, want: Option<u64>) -> PyResult<(u64, usize)> {
        match state.failed {
            Some(Failed::Damaged) => return Err(damaged_frame()),
            Some(Failed::Io) => {
                return Err(PyOSError::new_err("an earlier read of this value failed; open the key again"));
            }
            None => {}
        }
        state.failed = Some(Failed::Io);
        let start = position.load(Ordering::Acquire);
        let left = self.len.saturating_sub(start);
        let take = want.map_or(left, |want| want.min(left));
        // A piece is a `bytes` object: it can't be longer than an allocation.
        Ok((start, usize::try_from(take).unwrap_or(usize::MAX).min(isize::MAX.unsigned_abs())))
    }

    /// The read that [`Frame::next`] began has handed over its bytes: the position moves on and the
    /// frame is whole again.
    fn done(state: &mut FrameState, position: &AtomicU64, end: u64) {
        position.store(end, Ordering::Release);
        state.failed = None;
    }

    /// Whether the whole frame is a sound value of the recorded length, read through and thrown
    /// away. A frame that isn't is settled as damage.
    fn checked(&self, state: &mut FrameState) -> PyResult<bool> {
        let outcome = self.file.check_frame();
        self.settle(state, outcome)?;
        Ok(true)
    }

    /// Inflates the bytes from `start` into `buf`. The piece that reaches the recorded length also
    /// checks that the frame ends there, so a value is never handed out whole without its checksum.
    fn fill(&self, state: &mut FrameState, buf: &mut [u8], start: u64) -> CoreResult<Inflated> {
        let last = !state.ended && start + buf.len() as u64 == self.len;
        if buf.is_empty() && !last {
            return Ok(Inflated::Filled);
        }
        let outcome = self.file.inflate(&mut state.inflater, buf, last)?;
        state.ended |= last && outcome == Inflated::Filled;
        Ok(outcome)
    }

    /// Turns a failed read into its error, and remembers it: the frame can't be picked up again.
    fn settle(&self, state: &mut FrameState, outcome: CoreResult<Inflated>) -> PyResult<()> {
        match outcome {
            Ok(Inflated::Filled) => Ok(()),
            Ok(Inflated::Damaged) => {
                state.failed = Some(Failed::Damaged);
                // Bytes this reader already handed out can't be taken back, so this always raises,
                // whatever the decode policy; the policy only decides whether the value goes.
                if self.damage.delete
                    && let Some(store) = self.damage.store.upgrade()
                {
                    let _ = store.delete_version_nowait(self.damage.version);
                }
                Err(damaged_frame())
            }
            // The file is no longer the length it had when the reader opened: nothing in oxide
            // changes a value file, so this is the disk or someone else's hand.
            Ok(Inflated::Short) => {
                state.failed = Some(Failed::Io);
                Err(PyOSError::new_err("the value file ended early"))
            }
            Err(error) => {
                state.failed = Some(Failed::Io);
                Err(to_py_err(error))
            }
        }
    }
}

impl Content {
    fn len(&self) -> u64 {
        match self {
            Content::Inline(bytes) => bytes.len() as u64,
            Content::File { len, .. } => *len,
            Content::Frame(frame) => frame.len,
        }
    }

    /// Fills `buf` from `offset`. The caller only asks for bytes inside the length, so a short read
    /// means the file changed under an open reader, which nothing in oxide does.
    fn read_exact_at(&self, buf: &mut [u8], offset: u64) -> PyResult<()> {
        if buf.is_empty() {
            // Nothing to read, wherever the position is: a reader may sit past the end, as a file's may.
            return Ok(());
        }
        match self {
            Content::Inline(bytes) => {
                let start = usize::try_from(offset).unwrap_or(usize::MAX);
                let from = start.checked_add(buf.len()).and_then(|end| bytes.get(start..end));
                buf.copy_from_slice(from.ok_or_else(|| PyOSError::new_err("the value ended early"))?);
                Ok(())
            }
            Content::File { file, .. } => {
                // The interpreter is released inside (the core's blocker), with no lock held here.
                if file.read_at(buf, offset).map_err(to_py_err)? == buf.len() {
                    Ok(())
                } else {
                    Err(PyOSError::new_err("the value file ended early"))
                }
            }
            // A frame has no offsets to read at: its readers go through `Frame::read`.
            Content::Frame(_) => Err(PyOSError::new_err("a compressed value is read in order")),
        }
    }
}

/// An open, read-only binary stream over one stored `bytes` value: what `cache.get(key,
/// read=True)` and `cache.read(key)` return. It reads the version of the value that was stored when
/// it was opened, whatever happens to the key afterwards, and holds one file descriptor until it
/// is closed (none for a small value kept in the database). Over a compressed value it reads
/// forwards only: `seekable()` is False and `seek()` raises.
#[pyclass(frozen, module = "diskcache_oxide")]
pub struct ValueReader {
    /// `None` once closed. Locked only for the moment it takes to clone or clear the `Arc`, never
    /// across a read or a call into Python, so a thread waiting for it can't hold up one that needs
    /// the interpreter back.
    content: Mutex<Option<Arc<Content>>>,
    len: u64,
    position: AtomicU64,
    /// The process that opened it: a forked child must not use a lock another thread of the parent
    /// may have held at the fork.
    pid: u32,
}

impl std::fmt::Debug for ValueReader {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ValueReader").field("len", &self.len).finish_non_exhaustive()
    }
}

impl ValueReader {
    fn new(content: Content) -> Self {
        Self {
            len: content.len(),
            content: Mutex::new(Some(Arc::new(content))),
            position: AtomicU64::new(0),
            pid: std::process::id(),
        }
    }

    fn here(&self) -> PyResult<()> {
        if self.pid == std::process::id() {
            Ok(())
        } else {
            Err(PyRuntimeError::new_err(
                "this reader was opened before fork() and can't be used in the child; open the key again",
            ))
        }
    }

    /// The content, or `ValueError` once closed (as a closed file raises).
    fn open(&self, py: Python<'_>) -> PyResult<Arc<Content>> {
        self.here()?;
        let content = self.content.lock_py_attached(py).unwrap_or_else(std::sync::PoisonError::into_inner);
        content.clone().ok_or_else(|| PyValueError::new_err("I/O operation on closed reader"))
    }

    /// Takes the next `want` bytes (all that is left if `None`) for this caller alone, moving the
    /// position past them: where they start and how many there are. Two threads reading one reader
    /// each get their own consecutive piece.
    fn claim(&self, want: Option<u64>) -> (u64, usize) {
        let mut start = self.position.load(Ordering::Acquire);
        loop {
            let left = self.len.saturating_sub(start);
            let take = want.map_or(left, |want| want.min(left));
            // A piece is a `bytes` object: it can't be longer than an allocation.
            let take = usize::try_from(take).unwrap_or(usize::MAX).min(isize::MAX.unsigned_abs());
            match self.position.compare_exchange_weak(start, start + take as u64, Ordering::AcqRel, Ordering::Acquire) {
                Ok(_) => return (start, take),
                Err(now) => start = now,
            }
        }
    }

    fn read_bytes(&self, py: Python<'_>, want: Option<u64>) -> PyResult<Py<PyBytes>> {
        let content = self.open(py)?;
        if let Content::Frame(frame) = &*content {
            return frame.read(py, &self.position, want);
        }
        let (start, take) = self.claim(want);
        // Straight into the new object: nothing else can see it until this returns it.
        Ok(PyBytes::new_with(py, take, |buf| content.read_exact_at(buf, start))?.unbind())
    }
}

/// A `size` argument: `None` or a negative number is "everything left".
fn wanted(size: Option<i64>) -> Option<u64> {
    size.and_then(|size| u64::try_from(size).ok())
}

#[pymethods]
impl ValueReader {
    #[pyo3(signature = (size = None, /))]
    fn read(&self, py: Python<'_>, size: Option<i64>) -> PyResult<Py<PyBytes>> {
        self.read_bytes(py, wanted(size))
    }

    #[pyo3(signature = (size = None, /))]
    fn read1(&self, py: Python<'_>, size: Option<i64>) -> PyResult<Py<PyBytes>> {
        self.read_bytes(py, wanted(size))
    }

    fn readall(&self, py: Python<'_>) -> PyResult<Py<PyBytes>> {
        self.read_bytes(py, None)
    }

    #[pyo3(signature = (buffer, /))]
    fn readinto(&self, py: Python<'_>, buffer: &Bound<'_, PyAny>) -> PyResult<usize> {
        let content = self.open(py)?;
        let target = PyBuffer::<u8>::get(buffer)?;
        if target.readonly() {
            return Err(PyTypeError::new_err("readinto() needs a writable buffer"));
        }
        // Through a buffer of our own: writing into the caller's while detached would need unsafe.
        let piece = if let Content::Frame(frame) = &*content {
            frame.read_piece(py, &self.position, target.len_bytes())?
        } else {
            let (start, take) = self.claim(Some(target.len_bytes() as u64));
            let mut piece = Vec::new();
            piece.try_reserve_exact(take).map_err(|_| PyMemoryError::new_err(()))?;
            piece.resize(take, 0);
            content.read_exact_at(&mut piece, start)?;
            piece
        };
        let take = piece.len();
        if take == target.len_bytes() {
            target.copy_from_slice(py, &piece)?;
        } else {
            // The value ended inside the buffer: fill its front through a slice of it.
            let view = PyMemoryView::from(buffer)?;
            view.set_item(
                pyo3::types::PySlice::new(py, 0, isize::try_from(take).unwrap_or(isize::MAX), 1),
                PyBytes::new(py, &piece),
            )?;
        }
        Ok(take)
    }

    #[pyo3(signature = (offset, whence = 0, /))]
    fn seek(&self, py: Python<'_>, offset: i64, whence: i32) -> PyResult<u64> {
        if matches!(&*self.open(py)?, Content::Frame(_)) {
            let unsupported = py.import("io")?.getattr("UnsupportedOperation")?;
            return Err(PyErr::from_value(
                unsupported.call1(("a compressed value is read forwards only: seek() isn't supported",))?,
            ));
        }
        let base = match whence {
            0 => 0,
            1 => self.position.load(Ordering::Acquire),
            2 => self.len,
            _ => return Err(PyValueError::new_err(format!("invalid whence ({whence}, should be 0, 1 or 2)"))),
        };
        let target =
            i64::try_from(base).ok().and_then(|base| base.checked_add(offset)).and_then(|to| u64::try_from(to).ok());
        let Some(target) = target else { return Err(PyValueError::new_err("negative seek position")) };
        self.position.store(target, Ordering::Release);
        Ok(target)
    }

    fn tell(&self, py: Python<'_>) -> PyResult<u64> {
        self.open(py)?;
        Ok(self.position.load(Ordering::Acquire))
    }

    fn seekable(&self, py: Python<'_>) -> PyResult<bool> {
        self.open(py).map(|content| !matches!(&*content, Content::Frame(_)))
    }

    fn readable(&self, py: Python<'_>) -> PyResult<bool> {
        self.open(py).map(|_| true)
    }

    fn writable(&self, py: Python<'_>) -> PyResult<bool> {
        self.open(py).map(|_| false)
    }

    /// The value's length in bytes, as stored when the reader was opened.
    fn __len__(&self) -> usize {
        usize::try_from(self.len).unwrap_or(usize::MAX)
    }

    #[getter]
    fn closed(&self, py: Python<'_>) -> bool {
        self.pid == std::process::id()
            && self.content.lock_py_attached(py).unwrap_or_else(std::sync::PoisonError::into_inner).is_none()
    }

    /// Closes the reader and its descriptor. Closing twice is fine; in a forked child it does
    /// nothing (the child's copy of the descriptor closes with the child).
    fn close(&self, py: Python<'_>) {
        if self.pid != std::process::id() {
            return;
        }
        let taken = self.content.lock_py_attached(py).unwrap_or_else(std::sync::PoisonError::into_inner).take();
        // Dropped outside the lock: the last reference closes the file.
        drop(taken);
    }

    fn __enter__(slf: Bound<'_, Self>) -> PyResult<Bound<'_, Self>> {
        slf.get().open(slf.py())?;
        Ok(slf)
    }

    #[pyo3(signature = (exc_type, exc, tb, /))]
    fn __exit__(&self, py: Python<'_>, exc_type: &Bound<'_, PyAny>, exc: &Bound<'_, PyAny>, tb: &Bound<'_, PyAny>) {
        let _ = (exc_type, exc, tb);
        self.close(py);
    }

    fn __iter__(slf: Bound<'_, Self>) -> PyResult<Bound<'_, Self>> {
        slf.get().open(slf.py())?;
        Ok(slf)
    }

    /// The next piece, up to 1 MiB: iteration is in chunks, not lines, since a value is bytes of
    /// any kind.
    fn __next__(&self, py: Python<'_>) -> PyResult<Py<PyBytes>> {
        let piece = self.read_bytes(py, Some(CHUNK as u64))?;
        if piece.bind(py).as_bytes().is_empty() { Err(PyStopIteration::new_err(())) } else { Ok(piece) }
    }

    fn __repr__(&self, py: Python<'_>) -> String {
        let state = if self.closed(py) { "closed" } else { "open" };
        format!("<diskcache_oxide.ValueReader {state}, {} bytes>", self.len)
    }
}
