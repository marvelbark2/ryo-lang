//! A body coded piece by piece as the connection takes it.

use std::task::{Context, Poll, ready};
use std::vec;

use bytes::Bytes;

use super::accept::Coding;
use super::encoder::{After, EncodeError, Encoder, gather};
use crate::api::{BodyStream, ChunkStream, StreamError};
use crate::body::Turn;

/// The most input coded in one poll, and the work of coding after which the
/// worker thread is given back, in bytes (see [`Turn`]).
pub(super) const SLICE: usize = 32 * 1024;

/// Where the uncoded bytes come from.
pub(super) enum Source {
    /// A producer. Each of its chunks goes out before it is asked for the
    /// next.
    Stream(BodyStream),
    /// Bytes that are all here.
    Slices(vec::IntoIter<Bytes>),
    /// Nothing more: ended, failed, and dropped.
    Ended,
}

/// The coded form of a source.
///
/// It holds the encoder (made at the first poll), what is left of one chunk
/// of the source, and nothing of the output.
pub(super) struct Coded {
    source: Source,
    coding: Coding,
    encoder: Option<Encoder>,
    /// The rest of the chunk being coded.
    rest: Bytes,
    turn: Turn,
}

impl Coded {
    pub(super) fn new(coding: Coding, source: Source) -> Coded {
        Coded {
            source,
            coding,
            encoder: None,
            rest: Bytes::new(),
            turn: Turn::new(SLICE),
        }
    }

    /// Codes the next piece of a producer's chunk, or its end.
    fn poll_stream(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, StreamError>>> {
        let Source::Stream(source) = &mut self.source else {
            return Poll::Ready(None);
        };
        let mut after = After::Flush;
        if self.rest.is_empty() {
            match ready!(source.poll_chunk(cx)) {
                Some(Ok(chunk)) => self.rest = chunk,
                Some(Err(e)) => {
                    // Everything before it has gone out; the coded body is
                    // left without its end, as the response is.
                    self.end();
                    return Poll::Ready(Some(Err(e)));
                }
                None => after = After::Finish,
            }
        }
        let piece = self.rest.split_to(self.rest.len().min(SLICE));
        self.turn.chunk(piece.len());
        let coding = self.coding;
        let encoder = &mut self.encoder;
        let coded = gather(|out| started(encoder, coding)?.write(&piece, after, out));
        if after == After::Finish || coded.is_err() {
            self.end();
        }
        Poll::Ready(Some(coded.map_err(failed)))
    }

    /// Codes the next [`SLICE`] of bytes that are all here.
    fn next_slices(&mut self) -> Option<Result<Bytes, StreamError>> {
        let Source::Slices(slices) = &mut self.source else {
            return None;
        };
        let coding = self.coding;
        let (encoder, rest) = (&mut self.encoder, &mut self.rest);
        let mut room = SLICE;
        let mut after = After::More;
        let coded = gather(|out| {
            let encoder = started(encoder, coding)?;
            while after == After::More {
                if rest.is_empty() {
                    *rest = slices.next().unwrap_or_default();
                }
                let piece = rest.split_to(rest.len().min(room));
                room -= piece.len();
                if rest.is_empty() && slices.as_slice().is_empty() {
                    after = After::Finish;
                } else if room == 0 {
                    after = After::Flush;
                }
                encoder.write(&piece, after, out)?;
            }
            Ok(())
        });
        self.turn.chunk(SLICE - room);
        if after == After::Finish || coded.is_err() {
            self.end();
        }
        Some(coded.map_err(failed))
    }

    /// Lets go of the source, the encoder and the rest of the input at once,
    /// not when the response is dropped.
    fn end(&mut self) {
        self.source = Source::Ended;
        self.encoder = None;
        self.rest = Bytes::new();
    }
}

fn started(encoder: &mut Option<Encoder>, coding: Coding) -> Result<&mut Encoder, EncodeError> {
    Ok(match encoder {
        Some(encoder) => encoder,
        None => encoder.insert(Encoder::for_stream(coding)?),
    })
}

fn failed(EncodeError: EncodeError) -> StreamError {
    StreamError::new("the response could not be compressed")
}

impl ChunkStream for Coded {
    fn poll_chunk(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, StreamError>>> {
        let waits = match &self.source {
            Source::Ended => return Poll::Ready(None),
            Source::Stream(_) => true,
            Source::Slices(_) => false,
        };
        ready!(self.turn.poll_work(cx));
        if waits {
            self.poll_stream(cx)
        } else {
            Poll::Ready(self.next_slices())
        }
    }
}

/// The body of an answer to `HEAD`, which a driver drops unread. Read anyway,
/// it fails rather than pass for an empty body.
pub(super) struct Unsent;

impl ChunkStream for Unsent {
    fn poll_chunk(&mut self, _cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, StreamError>>> {
        Poll::Ready(Some(Err(StreamError::new(
            "the body of an answer to HEAD is not sent",
        ))))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::task::Waker;

    #[test]
    fn the_last_piece_lets_go_of_the_encoder() {
        let long = Bytes::from(vec![b'x'; 2 * SLICE]);
        for coding in Coding::ALL {
            let source = Source::Slices(vec![long.clone(), long.clone()].into_iter());
            let mut coded = Coded::new(coding, source);
            assert!(coded.encoder.is_none(), "made when it is needed");
            let mut cx = Context::from_waker(Waker::noop());
            let mut pieces = 0;
            while !matches!(coded.source, Source::Ended) {
                if let Poll::Ready(piece) = coded.poll_chunk(&mut cx) {
                    piece.unwrap().unwrap();
                    pieces += 1;
                }
            }
            // The client may take long over the last piece.
            assert_eq!(pieces, 4);
            assert!(coded.encoder.is_none() && coded.rest.is_empty());
        }
    }
}
