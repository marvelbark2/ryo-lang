//! The three encoders behind one interface, and the buffers a worker keeps
//! for them.

use std::cell::RefCell;
use std::mem;

use brotli::enc::StandardAlloc;
use brotli::enc::encode::{
    BrotliEncoderOperation, BrotliEncoderParameter, BrotliEncoderStateStruct,
};
use bytes::Bytes;
use flate2::{Compress, Compression, FlushCompress, Status};
use zstd::zstd_safe::zstd_sys::ZSTD_EndDirective;
use zstd::zstd_safe::{CCtx, CParameter, InBuffer, OutBuffer, ResetDirective};

use super::accept::Coding;

/// zstd's level. See the figures on the page of [`compress`](super).
const ZSTD_LEVEL: i32 = 3;
/// The logarithms of a streaming zstd encoder's window and two tables. The
/// level's own values hold 3.6 MiB for each stream; these hold 0.7 MiB, and a
/// long body comes out about a tenth larger. A body coded in one piece has
/// tables chosen for its length instead.
const ZSTD_STREAM: [CParameter; 3] = [
    CParameter::WindowLog(16),
    CParameter::HashLog(15),
    CParameter::ChainLog(14),
];
const GZIP_LEVEL: u32 = 4;
/// The largest window of DEFLATE, 32 KiB.
const GZIP_WINDOW: u8 = 15;
const BROTLI_QUALITY: u32 = 4;
/// The logarithm of brotli's window, 128 KiB.
const BROTLI_WINDOW: u32 = 17;

/// The room given to an encoder at a time.
const ROOM: usize = 4096;

/// The encoder refused to go on. In practice it had no memory: every other
/// cause is a misuse this module does not commit.
#[derive(Clone, Copy, Debug)]
pub(super) struct EncodeError;

/// What to do after the input is taken.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum After {
    /// Nothing: more input follows, and output may wait for it.
    More,
    /// Give out everything taken so far, so that a decoder can read it.
    Flush,
    /// End the coded body.
    Finish,
}

/// One coded body in progress.
pub(super) enum Encoder {
    Zstd(CCtx<'static>),
    Gzip(Compress),
    Brotli(Box<BrotliEncoderStateStruct<StandardAlloc>>),
}

fn zstd() -> Result<CCtx<'static>, EncodeError> {
    let mut context = CCtx::try_create().ok_or(EncodeError)?;
    set(&mut context, CParameter::CompressionLevel(ZSTD_LEVEL))?;
    Ok(context)
}

fn set(context: &mut CCtx<'_>, parameter: CParameter) -> Result<(), EncodeError> {
    context
        .set_parameter(parameter)
        .map(drop)
        .map_err(|_| EncodeError)
}

fn gzip() -> Compress {
    Compress::new_gzip(Compression::new(GZIP_LEVEL), GZIP_WINDOW)
}

/// `length` is the body's when known; it picks smaller tables for a short
/// one.
fn brotli(length: usize) -> Encoder {
    let mut state = BrotliEncoderStateStruct::new(StandardAlloc::default());
    state.set_parameter(BrotliEncoderParameter::BROTLI_PARAM_QUALITY, BROTLI_QUALITY);
    state.set_parameter(BrotliEncoderParameter::BROTLI_PARAM_LGWIN, BROTLI_WINDOW);
    state.set_parameter(
        BrotliEncoderParameter::BROTLI_PARAM_SIZE_HINT,
        u32::try_from(length).unwrap_or(0),
    );
    Encoder::Brotli(Box::new(state))
}

impl Encoder {
    /// An encoder for a body of unknown or large size, fed in pieces.
    pub(super) fn for_stream(coding: Coding) -> Result<Encoder, EncodeError> {
        Ok(match coding {
            Coding::Zstd => {
                let mut context = zstd()?;
                for parameter in ZSTD_STREAM {
                    set(&mut context, parameter)?;
                }
                Encoder::Zstd(context)
            }
            Coding::Gzip => Encoder::Gzip(gzip()),
            Coding::Brotli => brotli(0),
        })
    }

    /// Codes `input`, all of it, and appends the output to `out`.
    pub(super) fn write(
        &mut self,
        input: &[u8],
        after: After,
        out: &mut Vec<u8>,
    ) -> Result<(), EncodeError> {
        match self {
            Encoder::Zstd(context) => write_zstd(context, input, after, out),
            Encoder::Gzip(state) => write_gzip(state, input, after, out),
            Encoder::Brotli(state) => write_brotli(state, input, after, out),
        }
    }
}

fn write_zstd(
    context: &mut CCtx<'_>,
    input: &[u8],
    after: After,
    out: &mut Vec<u8>,
) -> Result<(), EncodeError> {
    let directive = match after {
        After::More => ZSTD_EndDirective::ZSTD_e_continue,
        After::Flush => ZSTD_EndDirective::ZSTD_e_flush,
        After::Finish => ZSTD_EndDirective::ZSTD_e_end,
    };
    let mut input = InBuffer::around(input);
    loop {
        out.reserve(ROOM);
        let at = out.len();
        // What is still to come out, not counting input not taken yet.
        let left = context
            .compress_stream2(&mut OutBuffer::around_pos(out, at), &mut input, directive)
            .map_err(|_| EncodeError)?;
        let done = match after {
            After::More => input.pos == input.src.len(),
            After::Flush | After::Finish => left == 0,
        };
        if done {
            return Ok(());
        }
    }
}

fn write_gzip(
    state: &mut Compress,
    input: &[u8],
    after: After,
    out: &mut Vec<u8>,
) -> Result<(), EncodeError> {
    let flush = match after {
        After::More => FlushCompress::None,
        After::Flush => FlushCompress::Sync,
        After::Finish => FlushCompress::Finish,
    };
    let start = state.total_in();
    let mut taken = 0;
    loop {
        out.reserve(ROOM);
        let status = state
            .compress_vec(&input[taken..], out, flush)
            .map_err(|_| EncodeError)?;
        taken = usize::try_from(state.total_in() - start).map_err(|_| EncodeError)?;
        let done = match after {
            After::Finish => status == Status::StreamEnd,
            // Room left over means nothing waited for room.
            After::More | After::Flush => taken == input.len() && out.len() < out.capacity(),
        };
        if done {
            return Ok(());
        }
    }
}

fn write_brotli(
    state: &mut BrotliEncoderStateStruct<StandardAlloc>,
    input: &[u8],
    after: After,
    out: &mut Vec<u8>,
) -> Result<(), EncodeError> {
    let operation = match after {
        After::More => BrotliEncoderOperation::BROTLI_OPERATION_PROCESS,
        After::Flush => BrotliEncoderOperation::BROTLI_OPERATION_FLUSH,
        After::Finish => BrotliEncoderOperation::BROTLI_OPERATION_FINISH,
    };
    let mut left = input.len();
    let mut taken = 0;
    loop {
        // No output buffer: the output is taken from the encoder's own below.
        let went_on = state.compress_stream(
            operation,
            &mut left,
            input,
            &mut taken,
            &mut 0,
            &mut [],
            &mut 0,
            &mut None,
            &mut |_, _, _, _| (),
        );
        if !went_on {
            return Err(EncodeError);
        }
        while state.has_more_output() {
            let mut size = 0;
            let ready = state.take_output(&mut size);
            // The slice may run on past what is ready.
            out.extend_from_slice(ready.get(..size).ok_or(EncodeError)?);
        }
        let done = match after {
            After::More | After::Flush => left == 0,
            After::Finish => state.is_finished(),
        };
        if done {
            return Ok(());
        }
    }
}

/// What one worker keeps between bodies: the state of the two encoders that
/// can start again without allocating (zstd's grows with the longest body it
/// coded, to 0.9 MiB; gzip's is 0.4 MiB; each made at first use), and the
/// buffer output is gathered in before it is copied out at its exact size.
#[derive(Default)]
struct Reused {
    zstd: Option<CCtx<'static>>,
    gzip: Option<Compress>,
    out: Vec<u8>,
}

thread_local! {
    static REUSED: RefCell<Reused> = RefCell::default();
}

/// Codes a body in one piece. `length` is the sum of `parts`. `None` if the
/// coded form is not shorter, or could not be made.
pub(super) fn whole<'a>(
    coding: Coding,
    parts: impl Iterator<Item = &'a [u8]>,
    length: usize,
) -> Option<Bytes> {
    REUSED.with_borrow_mut(|reused| {
        let Reused { zstd, gzip, out } = reused;
        out.clear();
        let coded = match coding {
            Coding::Zstd => whole_zstd(zstd, parts, length, out),
            Coding::Gzip => whole_gzip(gzip, parts, out),
            Coding::Brotli => {
                let mut encoder = brotli(length);
                write_all(parts, |part, after| encoder.write(part, after, out))
            }
        };
        (coded.is_ok() && out.len() < length).then(|| Bytes::copy_from_slice(out))
    })
}

fn write_all<'a>(
    parts: impl Iterator<Item = &'a [u8]>,
    mut write: impl FnMut(&[u8], After) -> Result<(), EncodeError>,
) -> Result<(), EncodeError> {
    let mut parts = parts.peekable();
    while let Some(part) = parts.next() {
        let last = parts.peek().is_none();
        write(part, if last { After::Finish } else { After::More })?;
    }
    Ok(())
}

fn whole_zstd<'a>(
    kept: &mut Option<CCtx<'static>>,
    parts: impl Iterator<Item = &'a [u8]>,
    length: usize,
    out: &mut Vec<u8>,
) -> Result<(), EncodeError> {
    // Taken, and put back only after a success: a context that failed starts
    // over as a new one.
    let mut context = match kept.take() {
        Some(context) => context,
        None => zstd()?,
    };
    context
        .reset(ResetDirective::SessionOnly)
        .and_then(|_| context.set_pledged_src_size(Some(length as u64)))
        .map_err(|_| EncodeError)?;
    write_all(parts, |part, after| {
        write_zstd(&mut context, part, after, out)
    })?;
    *kept = Some(context);
    Ok(())
}

fn whole_gzip<'a>(
    kept: &mut Option<Compress>,
    parts: impl Iterator<Item = &'a [u8]>,
    out: &mut Vec<u8>,
) -> Result<(), EncodeError> {
    let mut state = kept.take().unwrap_or_else(gzip);
    state.reset();
    write_all(parts, |part, after| {
        write_gzip(&mut state, part, after, out)
    })?;
    *kept = Some(state);
    Ok(())
}

/// Runs `write` with an empty output buffer and returns what it wrote, at its
/// exact size.
///
/// The buffer is taken from the worker while `write` runs, since `write`
/// drops input chunks, and what a chunk's owner does then is not known here.
pub(super) fn gather(
    write: impl FnOnce(&mut Vec<u8>) -> Result<(), EncodeError>,
) -> Result<Bytes, EncodeError> {
    let mut out = REUSED.with_borrow_mut(|reused| mem::take(&mut reused.out));
    out.clear();
    let coded = write(&mut out).map(|()| Bytes::copy_from_slice(&out));
    REUSED.with_borrow_mut(|reused| reused.out = out);
    coded
}
