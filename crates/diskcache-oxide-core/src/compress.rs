//! zstd for value files (plan 36): every call into the library is in this module.
//!
//! A compressed value file is one standard zstd frame (RFC 8878) with its content checksum, so
//! any zstd tool can read one. Both directions run on zstd's raw stream operations with this
//! module's own buffers, and the decoder does its own positional reads, so the two kinds of failure
//! never mix: an error from zstd means the frame is damaged, and an error from the file is I/O.
//!
//! Nothing here releases the interpreter or touches the fork gate; `spill` wraps each call.

use std::fs::File;
use std::io::{self, ErrorKind};

use zstd::stream::raw::{CParameter, DParameter, Decoder, Encoder, Operation};
use zstd::zstd_safe::OutBuffer;

/// The lowest level a cache may ask for.
pub const MIN_LEVEL: i32 = 1;
/// The highest: past it zstd buys a little space for many times the write time and tens of MiB of
/// tables a stream (plan 35's measurements).
pub const MAX_LEVEL: i32 = 9;
/// zstd's own default.
pub const DEFAULT_LEVEL: i32 = 3;

/// The window every frame is written with, and the most a frame may ask of a reader: 2 MiB. It is
/// level 3's own window, so the default level writes what stock zstd would, and it bounds what a
/// reader allocates whatever the level, or the damage, of the frame it is given.
pub const WINDOW_LOG: u32 = 21;

/// The largest window a reader accepts: 16 MiB, eight times what this build writes. A frame that
/// asks for more reads as damaged, and under `on_decode_error='miss'` is deleted, so the margin is
/// what lets a later release write a bigger window (a higher level's own, or long-range matching)
/// without this one destroying its values during a rolling deploy. It is also the most a damaged
/// header can make one read allocate.
pub const MAX_WINDOW_LOG: u32 = 24;

/// A whole-value read allocates from the row's recorded length only when that is at most this
/// many times the file's own length; past it the value is inflated into a buffer that grows with
/// the data. So a damaged row costs at most this multiple of what is really on disk.
pub const TRUSTED_RATIO: u64 = 32;

/// A value is stored compressed only if its first part (up to [`HOLD`] bytes) shrinks to at most
/// `4 / 5` of itself, a fifth smaller. Every read of a compressed value pays to inflate it and a
/// reader of one can't seek, which a smaller saving doesn't earn.
const WORTH: (u64, u64) = (4, 5);

/// How much of a value the writer looks at before deciding: 1 MiB.
pub const HOLD: usize = 1024 * 1024;

/// zstd's recommended output buffer for a compressor is a block and its header; this is a block.
const CHUNK: usize = 128 * 1024;

/// Whether `packed` bytes are few enough, for `raw` bytes in, to store the value compressed.
#[must_use]
pub fn is_worth(raw: usize, packed: usize) -> bool {
    (packed as u128) * u128::from(WORTH.1) <= (raw as u128) * u128::from(WORTH.0)
}

/// A frame being written: bytes in, pieces of the frame out to a sink.
pub(crate) struct Deflater {
    encoder: Encoder<'static>,
    out: Box<[u8]>,
}

impl std::fmt::Debug for Deflater {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Deflater").finish_non_exhaustive()
    }
}

impl Deflater {
    /// A frame at `level` ([`MIN_LEVEL`] to [`MAX_LEVEL`]; anything else is clamped). `whole` is
    /// the value's length when the writer already has all of it: zstd then sizes its window to the
    /// value (a 64 KiB value costs a reader 64 KiB of window, not 2 MiB) and records the length in
    /// the frame. Writing any other number of bytes fails at [`Deflater::finish`].
    pub(crate) fn new(level: i32, whole: Option<u64>) -> io::Result<Self> {
        let mut encoder = Encoder::new(level.clamp(MIN_LEVEL, MAX_LEVEL))?;
        encoder.set_parameter(CParameter::WindowLog(WINDOW_LOG))?;
        encoder.set_parameter(CParameter::ChecksumFlag(true))?;
        if whole.is_some() {
            encoder.set_pledged_src_size(whole)?;
        }
        Ok(Self { encoder, out: vec![0; CHUNK].into_boxed_slice() })
    }

    /// Compresses all of `input`. zstd keeps up to a block back, so the sink may get nothing.
    pub(crate) fn write(&mut self, mut input: &[u8], sink: &mut dyn FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
        while !input.is_empty() {
            let status = self.encoder.run_on_buffers(input, &mut self.out)?;
            input = input.get(status.bytes_read..).unwrap_or_default();
            sink(self.out.get(..status.bytes_written).unwrap_or_default())?;
        }
        Ok(())
    }

    /// Ends the block in progress and hands over everything compressed so far, so the sink has
    /// seen what the input given until now costs. The frame goes on.
    pub(crate) fn flush(&mut self, sink: &mut dyn FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
        self.drain(sink, Operation::flush)
    }

    /// Ends the frame: the last block and the checksum.
    pub(crate) fn finish(&mut self, sink: &mut dyn FnMut(&[u8]) -> io::Result<()>) -> io::Result<()> {
        self.drain(sink, |encoder, out| encoder.finish(out, true))
    }

    fn drain(
        &mut self,
        sink: &mut dyn FnMut(&[u8]) -> io::Result<()>,
        mut step: impl FnMut(&mut Encoder<'static>, &mut OutBuffer<'_, [u8]>) -> io::Result<usize>,
    ) -> io::Result<()> {
        loop {
            let (left, written) = {
                let mut out = OutBuffer::around(&mut self.out[..]);
                let left = step(&mut self.encoder, &mut out)?;
                (left, out.pos())
            };
            sink(self.out.get(..written).unwrap_or_default())?;
            if left == 0 {
                return Ok(());
            }
            if written == 0 {
                return Err(io::Error::other("zstd made no progress ending a block"));
            }
        }
    }
}

/// Why a frame couldn't be read.
#[derive(Debug)]
pub enum InflateError {
    /// The file couldn't be read.
    Io(io::Error),
    /// The file ended before its recorded length: replaced or cut since it was opened.
    Short,
    /// The bytes aren't the frame the row describes: zstd refused them, the frame asks for a
    /// bigger window than this build writes, there is data after it, or it holds more or fewer
    /// bytes than the row says.
    Damaged,
}

/// Where a frame is read from.
#[derive(Clone, Copy)]
pub(crate) enum Source<'a> {
    /// A value file, by positional reads.
    File(&'a File),
    /// A frame already in memory (the locked `pop` reads its file under the write lock).
    Bytes(&'a [u8]),
}

impl Source<'_> {
    /// Fills `buf` from `offset`, as far as the source goes.
    fn fill(self, buf: &mut [u8], offset: u64) -> io::Result<usize> {
        match self {
            Source::File(file) => crate::spill::fill_at(file, buf, offset),
            Source::Bytes(bytes) => {
                let from = bytes.get(usize::try_from(offset).unwrap_or(usize::MAX)..).unwrap_or_default();
                let n = from.len().min(buf.len());
                buf.get_mut(..n).unwrap_or_default().copy_from_slice(from.get(..n).unwrap_or_default());
                Ok(n)
            }
        }
    }
}

/// A frame being read from a value file, by positional reads at this reader's own offset (so a
/// handle shared with a forked child or another reader is never moved).
pub struct Inflater {
    decoder: Decoder<'static>,
    input: Box<[u8]>,
    /// The unread part of `input`.
    start: usize,
    end: usize,
    /// Where the next read of the file starts, and where the file ends.
    offset: u64,
    size: u64,
    ended: bool,
}

impl std::fmt::Debug for Inflater {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Inflater").field("offset", &self.offset).field("ended", &self.ended).finish_non_exhaustive()
    }
}

impl Inflater {
    /// A reader for a frame that fills a file of `size` bytes.
    pub(crate) fn new(size: u64) -> io::Result<Self> {
        let mut decoder = Decoder::new()?;
        decoder.set_parameter(DParameter::WindowLogMax(MAX_WINDOW_LOG))?;
        Ok(Self { decoder, input: vec![0; CHUNK].into_boxed_slice(), start: 0, end: 0, offset: 0, size, ended: false })
    }

    /// Inflates into `out` until it is full or the value ends, and says how many bytes it wrote:
    /// fewer than `out.len()` only at the end of the value.
    pub(crate) fn read(&mut self, file: &File, out: &mut [u8]) -> Result<usize, InflateError> {
        self.read_from(Source::File(file), out)
    }

    fn read_from(&mut self, source: Source<'_>, out: &mut [u8]) -> Result<usize, InflateError> {
        let mut written = 0;
        while written < out.len() && !self.ended {
            written += self.step(source, out.get_mut(written..).unwrap_or_default())?;
        }
        Ok(written)
    }

    /// Checks that the value ends here: the frame's checksum holds, nothing more comes out of it,
    /// and the file ends with it. For a reader that has taken every byte the row promised.
    pub(crate) fn end(&mut self, file: &File) -> Result<(), InflateError> {
        self.end_of(Source::File(file))
    }

    fn end_of(&mut self, source: Source<'_>) -> Result<(), InflateError> {
        let mut spare = [0u8; 1];
        while !self.ended {
            if self.step(source, &mut spare)? != 0 {
                return Err(InflateError::Damaged);
            }
        }
        Ok(())
    }

    /// One call into zstd, with more of the file read first if it has used what it was given.
    fn step(&mut self, source: Source<'_>, out: &mut [u8]) -> Result<usize, InflateError> {
        // With the file used up, zstd is still asked once, with nothing: it may hold output it has
        // yet to hand over (a last block bigger than `out`). If it makes no progress either, the
        // frame wanted more than the file has, which the check below calls damage.
        let left = self.size.saturating_sub(self.offset);
        let refilled = self.start == self.end && left > 0;
        if refilled {
            let want = usize::try_from(left).unwrap_or(usize::MAX).min(self.input.len());
            let read =
                source.fill(self.input.get_mut(..want).unwrap_or_default(), self.offset).map_err(InflateError::Io)?;
            if read < want {
                return Err(InflateError::Short);
            }
            self.offset += read as u64;
            (self.start, self.end) = (0, read);
        }
        let input = self.input.get(self.start..self.end).unwrap_or_default();
        let status = self.decoder.run_on_buffers(input, out).map_err(|_| InflateError::Damaged)?;
        self.start += status.bytes_read;
        if status.remaining == 0 {
            // The frame is whole and its checksum held. One frame a file, filling it.
            if self.start != self.end || self.offset != self.size {
                return Err(InflateError::Damaged);
            }
            self.ended = true;
        } else if status.bytes_read == 0 && status.bytes_written == 0 && !refilled {
            // Input it won't take and output it won't give: not a state a sound frame reaches.
            return Err(InflateError::Damaged);
        }
        Ok(status.bytes_written)
    }
}

/// Inflates a whole value file into `out`, which is exactly the recorded length.
pub(crate) fn inflate_exact(file: &File, size: u64, out: &mut [u8]) -> Result<(), InflateError> {
    let mut inflater = Inflater::new(size).map_err(InflateError::Io)?;
    if inflater.read(file, out)? != out.len() {
        return Err(InflateError::Damaged);
    }
    inflater.end(file)
}

/// Inflates a whole value file and keeps nothing: whether it is one sound frame of a value exactly
/// `length` bytes long. For a caller that wants to allocate `length` at once and can't yet believe it.
pub(crate) fn inflate_check(file: &File, size: u64, length: u64) -> Result<(), InflateError> {
    let mut inflater = Inflater::new(size).map_err(InflateError::Io)?;
    let mut scratch = vec![0; CHUNK].into_boxed_slice();
    let mut left = length;
    while left > 0 {
        let want = usize::try_from(left).unwrap_or(usize::MAX).min(scratch.len());
        let read = inflater.read(file, scratch.get_mut(..want).unwrap_or_default())?;
        if read < want {
            return Err(InflateError::Damaged);
        }
        left -= read as u64;
    }
    inflater.end(file)
}

/// Inflates a whole value file whose recorded length is `length`, into a buffer that grows with
/// the data: nothing is allocated on the row's word alone.
pub(crate) fn inflate_growing(file: &File, size: u64, length: u64) -> Result<Vec<u8>, InflateError> {
    inflate_source(Source::File(file), size, length)
}

/// [`inflate_growing`] for a frame already in memory.
pub(crate) fn inflate_bytes(frame: &[u8], length: u64) -> Result<Vec<u8>, InflateError> {
    inflate_source(Source::Bytes(frame), frame.len() as u64, length)
}

fn inflate_source(source: Source<'_>, size: u64, length: u64) -> Result<Vec<u8>, InflateError> {
    let no_memory = || InflateError::Io(ErrorKind::OutOfMemory.into());
    let length = usize::try_from(length).map_err(|_| no_memory())?;
    let mut inflater = Inflater::new(size).map_err(InflateError::Io)?;
    let mut value = Vec::new();
    while value.len() < length {
        // Double, from a chunk up, and never past the recorded length.
        let grow = value.len().max(CHUNK).min(length - value.len());
        value.try_reserve_exact(grow).map_err(|_| no_memory())?;
        let filled = value.len();
        value.resize(filled + grow, 0);
        let read = inflater.read_from(source, value.get_mut(filled..).unwrap_or_default())?;
        if read < grow {
            return Err(InflateError::Damaged);
        }
    }
    inflater.end_of(source)?;
    Ok(value)
}

// Not under Miri, which can't run the C library.
#[cfg(test)]
#[cfg(not(miri))]
mod tests {
    use super::*;
    use crate::testutil::TempDir;

    /// Text-like bytes that zstd shrinks several times over, different at every offset.
    pub(crate) fn text(len: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(len + 64);
        let mut n = 0u64;
        while out.len() < len {
            n += 1;
            out.extend_from_slice(
                format!("{{\"id\": {n}, \"name\": \"item-{}\", \"ok\": true}}\n", n * 7919).as_bytes(),
            );
        }
        out.truncate(len);
        out
    }

    fn frame(level: i32, data: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        let mut sink = |piece: &[u8]| {
            out.extend_from_slice(piece);
            Ok(())
        };
        let mut deflater = Deflater::new(level, None).unwrap();
        for chunk in data.chunks(300_000) {
            deflater.write(chunk, &mut sink).unwrap();
        }
        deflater.finish(&mut sink).unwrap();
        out
    }

    fn file_of(tmp: &TempDir, bytes: &[u8]) -> File {
        let path = tmp.path().join("frame.zst");
        std::fs::write(&path, bytes).unwrap();
        File::open(path).unwrap()
    }

    #[test]
    fn every_level_round_trips_through_both_readers() {
        let tmp = TempDir::new("compress-levels");
        let data = text(3 * HOLD + 17);
        for level in MIN_LEVEL..=MAX_LEVEL {
            let packed = frame(level, &data);
            assert!(packed.len() * 3 < data.len(), "level {level} made {} of {}", packed.len(), data.len());
            let file = file_of(&tmp, &packed);
            let size = packed.len() as u64;
            let mut exact = vec![0u8; data.len()];
            inflate_exact(&file, size, &mut exact).unwrap();
            assert!(exact == data, "level {level}, exact");
            assert!(inflate_growing(&file, size, data.len() as u64).unwrap() == data, "level {level}, growing");
            inflate_check(&file, size, data.len() as u64).unwrap();
            // In pieces that don't line up with anything.
            let mut inflater = Inflater::new(size).unwrap();
            let mut pieces = Vec::new();
            let mut piece = vec![0u8; 77_777];
            loop {
                let n = inflater.read(&file, &mut piece).unwrap();
                pieces.extend_from_slice(&piece[..n]);
                if n < piece.len() {
                    break;
                }
            }
            inflater.end(&file).unwrap();
            assert!(pieces == data, "level {level}, in pieces");
        }
    }

    #[test]
    fn an_empty_value_and_a_one_byte_value_are_frames_too() {
        let tmp = TempDir::new("compress-tiny");
        for data in [&b""[..], &b"x"[..]] {
            let packed = frame(DEFAULT_LEVEL, data);
            let file = file_of(&tmp, &packed);
            let mut exact = vec![0u8; data.len()];
            inflate_exact(&file, packed.len() as u64, &mut exact).unwrap();
            assert_eq!(exact, data);
            assert_eq!(inflate_growing(&file, packed.len() as u64, data.len() as u64).unwrap(), data);
            inflate_check(&file, packed.len() as u64, data.len() as u64).unwrap();
        }
    }

    #[test]
    fn a_wrong_recorded_length_is_damage_and_allocates_no_more_than_the_data() {
        let tmp = TempDir::new("compress-length");
        let data = text(HOLD);
        let packed = frame(DEFAULT_LEVEL, &data);
        let file = file_of(&tmp, &packed);
        let size = packed.len() as u64;
        for wrong in [0, 1, data.len() as u64 - 1, data.len() as u64 + 1, 1 << 40, u64::MAX] {
            assert!(
                matches!(inflate_growing(&file, size, wrong), Err(InflateError::Damaged | InflateError::Io(_))),
                "{wrong}"
            );
            // The check holds a chunk whatever the row says, so it can say "damaged" every time.
            assert!(matches!(inflate_check(&file, size, wrong), Err(InflateError::Damaged)), "{wrong}");
        }
        for wrong in [data.len() - 1, data.len() + 1] {
            let mut out = vec![0u8; wrong];
            assert!(matches!(inflate_exact(&file, size, &mut out), Err(InflateError::Damaged)), "{wrong}");
        }
    }

    #[test]
    fn a_damaged_frame_is_damage_wherever_it_is_hit() {
        let tmp = TempDir::new("compress-damage");
        let data = text(2 * HOLD);
        let packed = frame(DEFAULT_LEVEL, &data);
        let read = |bytes: &[u8]| {
            let file = file_of(&tmp, bytes);
            let mut out = vec![0u8; data.len()];
            inflate_exact(&file, bytes.len() as u64, &mut out)
        };
        read(&packed).unwrap();
        // A flipped bit in the header, the body and the checksum; a cut; bytes after the frame; not a frame.
        for at in [0, 5, packed.len() / 2, packed.len() - 1] {
            let mut bad = packed.clone();
            bad[at] ^= 0x10;
            assert!(matches!(read(&bad), Err(InflateError::Damaged)), "a flip at {at}");
        }
        assert!(matches!(read(&packed[..packed.len() - 4]), Err(InflateError::Damaged)), "the checksum cut off");
        assert!(matches!(read(&packed[..packed.len() / 2]), Err(InflateError::Damaged)), "cut in half");
        let mut longer = packed.clone();
        longer.extend_from_slice(b"more");
        assert!(matches!(read(&longer), Err(InflateError::Damaged)), "bytes after the frame");
        let mut two = packed.clone();
        two.extend_from_slice(&frame(DEFAULT_LEVEL, b"a second frame"));
        assert!(matches!(read(&two), Err(InflateError::Damaged)), "a second frame");
        assert!(matches!(read(&data[..HOLD]), Err(InflateError::Damaged)), "raw bytes, no frame");
        assert!(matches!(read(b""), Err(InflateError::Damaged)), "an empty file");
    }

    #[test]
    fn a_file_shorter_than_its_recorded_size_is_short_not_damaged() {
        let tmp = TempDir::new("compress-short");
        let data = text(2 * HOLD);
        let packed = frame(DEFAULT_LEVEL, &data);
        let file = file_of(&tmp, &packed[..packed.len() / 2]);
        let mut out = vec![0u8; data.len()];
        assert!(matches!(inflate_exact(&file, packed.len() as u64, &mut out), Err(InflateError::Short)));
    }

    #[test]
    fn a_frame_asking_for_a_bigger_window_is_refused() {
        // What another zstd writer could produce: a 128 MiB window. Reading it would let a frame
        // choose how much this process allocates.
        let tmp = TempDir::new("compress-window");
        let data = text(HOLD);
        let mut encoder = Encoder::new(3).unwrap();
        encoder.set_parameter(CParameter::WindowLog(27)).unwrap();
        let mut packed = vec![0u8; data.len()];
        let status = encoder.run_on_buffers(&data, &mut packed).unwrap();
        assert_eq!(status.bytes_read, data.len());
        let mut at = status.bytes_written;
        loop {
            let mut out = OutBuffer::around(&mut packed[at..]);
            let left = encoder.finish(&mut out, true).unwrap();
            at += out.pos();
            if left == 0 {
                break;
            }
        }
        let file = file_of(&tmp, &packed[..at]);
        let mut out = vec![0u8; data.len()];
        assert!(matches!(inflate_exact(&file, at as u64, &mut out), Err(InflateError::Damaged)));
    }

    /// A frame made by stock zstd with `window_log` and, if asked, no checksum.
    fn foreign_frame(data: &[u8], window_log: u32, checksum: bool) -> Vec<u8> {
        let mut encoder = Encoder::new(3).unwrap();
        encoder.set_parameter(CParameter::WindowLog(window_log)).unwrap();
        encoder.set_parameter(CParameter::ChecksumFlag(checksum)).unwrap();
        let mut packed = vec![0u8; data.len() + 1024];
        let status = encoder.run_on_buffers(data, &mut packed).unwrap();
        assert_eq!(status.bytes_read, data.len());
        let mut at = status.bytes_written;
        loop {
            let mut out = OutBuffer::around(&mut packed[at..]);
            let left = encoder.finish(&mut out, true).unwrap();
            at += out.pos();
            if left == 0 {
                break;
            }
        }
        packed.truncate(at);
        packed
    }

    #[test]
    fn a_frame_with_a_window_up_to_the_readers_limit_is_read() {
        // What a later release may write: this one must read it, not call it damaged.
        let tmp = TempDir::new("compress-window-ok");
        let data = text(3 * HOLD);
        for window_log in [WINDOW_LOG + 1, MAX_WINDOW_LOG] {
            let packed = foreign_frame(&data, window_log, true);
            let file = file_of(&tmp, &packed);
            let mut out = vec![0u8; data.len()];
            inflate_exact(&file, packed.len() as u64, &mut out).unwrap();
            assert!(out == data, "window log {window_log}");
        }
        let packed = foreign_frame(&data, MAX_WINDOW_LOG + 1, true);
        let file = file_of(&tmp, &packed);
        let mut out = vec![0u8; data.len()];
        assert!(matches!(inflate_exact(&file, packed.len() as u64, &mut out), Err(InflateError::Damaged)));
    }

    #[test]
    fn a_frame_without_a_checksum_reads_in_small_pieces_to_its_end() {
        // Nothing after the last block makes zstd take more input, so the file is used up while
        // output is still owed: the reader has to ask again with nothing before calling it damage.
        let tmp = TempDir::new("compress-no-checksum");
        let data = text(5 * 128 * 1024);
        for checksum in [false, true] {
            let packed = foreign_frame(&data, WINDOW_LOG, checksum);
            let file = file_of(&tmp, &packed);
            let mut inflater = Inflater::new(packed.len() as u64).unwrap();
            let mut pieces = Vec::new();
            let mut piece = vec![0u8; 1000];
            while pieces.len() < data.len() {
                let want = piece.len().min(data.len() - pieces.len());
                assert_eq!(inflater.read(&file, &mut piece[..want]).unwrap(), want, "checksum {checksum}");
                pieces.extend_from_slice(&piece[..want]);
            }
            inflater.end(&file).unwrap();
            assert!(pieces == data, "checksum {checksum}");
            inflate_check(&file, packed.len() as u64, data.len() as u64).unwrap();
        }
    }

    #[test]
    fn a_value_written_whole_records_its_length_and_asks_for_no_more_window_than_it_is() {
        let data = text(100_000);
        let mut out = Vec::new();
        let mut sink = |piece: &[u8]| {
            out.extend_from_slice(piece);
            Ok(())
        };
        let mut deflater = Deflater::new(DEFAULT_LEVEL, Some(data.len() as u64)).unwrap();
        deflater.write(&data, &mut sink).unwrap();
        deflater.finish(&mut sink).unwrap();
        assert_eq!(zstd::zstd_safe::get_frame_content_size(&out).unwrap(), Some(data.len() as u64));
        assert_eq!(inflate_bytes(&out, data.len() as u64).unwrap(), data);
        // A pledge that isn't kept fails the frame, so a wrong length can never be recorded.
        let mut short = Deflater::new(DEFAULT_LEVEL, Some(data.len() as u64 + 1)).unwrap();
        let mut nowhere = |_: &[u8]| Ok(());
        short.write(&data, &mut nowhere).unwrap();
        assert!(short.finish(&mut nowhere).is_err());
    }

    #[test]
    fn worth_is_a_fifth_smaller() {
        assert!(is_worth(1_000, 800));
        assert!(!is_worth(1_000, 801));
        assert!(is_worth(0, 0));
        assert!(!is_worth(0, 9), "an empty frame is longer than nothing");
        assert!(!is_worth(usize::MAX, usize::MAX));
    }

    #[test]
    fn a_flush_shows_what_the_input_so_far_costs() {
        let data = text(HOLD);
        let mut seen = 0;
        let mut sink = |piece: &[u8]| {
            seen += piece.len();
            Ok(())
        };
        let mut deflater = Deflater::new(DEFAULT_LEVEL, None).unwrap();
        deflater.write(&data, &mut sink).unwrap();
        deflater.flush(&mut sink).unwrap();
        assert!(seen > 1_000 && is_worth(data.len(), seen), "{seen} bytes for {}", data.len());
        let mut random = vec![0u8; HOLD];
        getrandom::getrandom(&mut random).unwrap();
        let mut seen = 0;
        let mut sink = |piece: &[u8]| {
            seen += piece.len();
            Ok(())
        };
        let mut deflater = Deflater::new(DEFAULT_LEVEL, None).unwrap();
        deflater.write(&random, &mut sink).unwrap();
        deflater.flush(&mut sink).unwrap();
        assert!(!is_worth(random.len(), seen), "random bytes shrank to {seen}");
    }
}
