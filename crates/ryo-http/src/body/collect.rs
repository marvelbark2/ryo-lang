//! A whole request body as one buffer, kept for every run that decodes it.

use std::fmt;
use std::future::Future;
use std::mem;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use bytes::Bytes;

use super::turn::Turn;
use crate::api::{Body, BodyError};

/// The work of collecting after which the worker thread is given back, in
/// bytes (see [`Turn`]).
const TURN: usize = 256 * 1024;

/// A request body kept whole, exactly as received.
///
/// It is one shared, contiguous buffer: a decoder borrows it
/// ([`bytes`](Kept::bytes)), a program is given all of it, and each run of a
/// retried turn (§19.3(3)) reads it again, none of them copying it. Cloning is
/// cheap and shares the buffer.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct Kept {
    bytes: Bytes,
}

impl Kept {
    /// The body.
    pub fn bytes(&self) -> &Bytes {
        &self.bytes
    }

    /// The body, given up by this handle.
    pub fn into_bytes(self) -> Bytes {
        self.bytes
    }

    /// Its length in bytes.
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Whether the body was empty, or there was none.
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// A new [`Body`] that reads the kept bytes from their start, for a
    /// parser that takes a body (multipart, §15.5) and for each run that
    /// needs one. It shares the buffer, and it can be made any number of
    /// times.
    pub fn to_body(&self) -> Body {
        Body::full(self.bytes.clone())
    }
}

impl fmt::Debug for Kept {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // The length only: a body may hold a password.
        f.debug_struct("Kept")
            .field("len", &self.bytes.len())
            .finish()
    }
}

/// What has been collected so far.
enum Gathered {
    Nothing,
    /// One chunk, as the driver gave it.
    One(Bytes),
    /// More than one, copied together.
    Many(Vec<u8>),
}

impl Gathered {
    fn len(&self) -> usize {
        match self {
            Gathered::Nothing => 0,
            Gathered::One(b) => b.len(),
            Gathered::Many(v) => v.len(),
        }
    }

    /// Adds a chunk. `most` is the longest the body can still become.
    fn push(&mut self, chunk: Bytes, most: u64) {
        let needed = self.len() + chunk.len();
        let buffer = match self {
            Gathered::Nothing => {
                *self = Gathered::One(chunk);
                return;
            }
            Gathered::One(first) => {
                let mut v = Vec::with_capacity(capacity(needed, most));
                v.extend_from_slice(first);
                *self = Gathered::Many(v);
                let Gathered::Many(v) = self else { return };
                v
            }
            Gathered::Many(v) => {
                if needed > v.capacity() {
                    v.reserve_exact(capacity(needed, most) - v.len());
                }
                v
            }
        };
        buffer.extend_from_slice(&chunk);
    }

    fn finish(self) -> Bytes {
        match self {
            Gathered::Nothing => Bytes::new(),
            Gathered::One(b) => b,
            Gathered::Many(mut v) => {
                v.shrink_to_fit();
                Bytes::from(v)
            }
        }
    }
}

/// The capacity for a buffer that must hold `needed` bytes now and `most` at
/// the end: twice what has arrived, but no more than the body can fill.
fn capacity(needed: usize, most: u64) -> usize {
    let most = usize::try_from(most).unwrap_or(usize::MAX);
    needed.saturating_mul(2).min(most).max(needed)
}

/// The future of [`Incoming::collect`](super::Incoming::collect): the whole
/// body, or why it could not be read.
///
/// On a failure, [`BodyError::TooLarge`] included, what was collected is
/// released before the future completes. Dropping the future releases it too
/// and tells the driver to stop reading. Polled again after it completed, it
/// gives an empty body or the same failure.
#[must_use = "futures do nothing unless polled"]
pub struct Collect {
    body: Body,
    gathered: Gathered,
    turn: Turn,
}

impl Collect {
    pub(super) fn new(body: Body) -> Collect {
        Collect {
            body,
            gathered: Gathered::Nothing,
            turn: Turn::new(TURN),
        }
    }

    /// The bytes collected so far.
    pub fn received(&self) -> u64 {
        self.body.received()
    }
}

impl Future for Collect {
    type Output = Result<Kept, BodyError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = &mut *self;
        loop {
            ready!(this.turn.poll_work(cx));
            match ready!(this.body.poll_chunk(cx)) {
                Some(Ok(chunk)) => {
                    this.turn.chunk(chunk.len());
                    let limit = this.body.current_limit().unwrap_or(u64::MAX);
                    let most = this.body.declared_length().unwrap_or(limit).min(limit);
                    this.gathered.push(chunk, most);
                }
                Some(Err(e)) => {
                    this.gathered = Gathered::Nothing;
                    return Poll::Ready(Err(e));
                }
                None => {
                    let bytes = mem::replace(&mut this.gathered, Gathered::Nothing).finish();
                    return Poll::Ready(Ok(Kept { bytes }));
                }
            }
        }
    }
}

impl fmt::Debug for Collect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Collect")
            .field("body", &self.body)
            .field("collected", &self.gathered.len())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Pushes `n` chunks of `size` bytes and checks what is held after each.
    fn grow(n: usize, size: usize, most: u64) -> Gathered {
        gather(std::iter::repeat_n(size, n), most)
    }

    /// Pushes a chunk of each size. Checks the buffer's capacity after each,
    /// and what was held at the worst moment of it: the old buffer, the new
    /// one and the chunk.
    fn gather(sizes: impl IntoIterator<Item = usize>, most: u64) -> Gathered {
        let mut g = Gathered::Nothing;
        let mut received = 0;
        let held = |g: &Gathered| match g {
            Gathered::Many(v) => v.capacity(),
            one => one.len(),
        };
        for size in sizes {
            let before = held(&g);
            g.push(Bytes::from(vec![b'x'; size]), most);
            received += size;
            assert_eq!(g.len(), received);
            let after = held(&g);
            assert!(
                after <= 2 * received,
                "{after} bytes of capacity for {received} received"
            );
            if after != before {
                let worst = before + after + size;
                assert!(
                    2 * worst <= 7 * received,
                    "{worst} bytes held for {received} received"
                );
            }
        }
        g
    }

    #[test]
    fn capacity_never_exceeds_twice_what_arrived() {
        for size in [1, 7, 1000, 65_536] {
            grow(200, size, u64::MAX);
            grow(200, size, (200 * size) as u64);
        }
    }

    #[test]
    fn chunks_of_growing_sizes_stay_within_the_factor_too() {
        // Each chunk a little longer than all before it: every one of them
        // moves the buffer, the case with the most held at once.
        gather((0..20).map(|n| 1 << n), u64::MAX);
        gather([1000, 1001, 2002, 4004, 8008], u64::MAX);
        gather([3121, 2030, 3242, 2266, 10_770], u64::MAX);
        gather([1, 1 << 20], u64::MAX);
    }

    #[test]
    fn a_length_the_body_reaches_ends_the_doubling_exactly() {
        let g = grow(1000, 1000, 1_000_000);
        let Gathered::Many(v) = &g else {
            panic!("more than one chunk")
        };
        assert_eq!((v.len(), v.capacity()), (1_000_000, 1_000_000));
    }

    #[test]
    fn a_declared_length_alone_reserves_nothing() {
        // 1 TiB declared, two small chunks received.
        let g = grow(2, 10, 1 << 40);
        let Gathered::Many(v) = &g else {
            panic!("more than one chunk")
        };
        assert!(v.capacity() <= 40);
    }

    #[test]
    fn growing_moves_the_buffer_a_logarithmic_number_of_times() {
        let mut g = Gathered::Nothing;
        let mut moves = 0;
        let mut last = 0;
        for _ in 0..100_000 {
            g.push(Bytes::from_static(b"x"), u64::MAX);
            if let Gathered::Many(v) = &g
                && v.capacity() != last
            {
                last = v.capacity();
                moves += 1;
            }
        }
        assert!(moves <= 18, "{moves} moves for 100,000 chunks");
    }

    #[test]
    fn a_finished_body_takes_its_own_length() {
        let g = grow(3, 1000, u64::MAX);
        let Gathered::Many(v) = &g else {
            panic!("more than one chunk")
        };
        assert!(v.capacity() > v.len());
        let kept = g.finish().try_into_mut().expect("the only handle");
        assert_eq!((kept.len(), kept.capacity()), (3000, 3000));
    }

    #[test]
    fn capacity_saturates() {
        assert_eq!(capacity(usize::MAX, u64::MAX), usize::MAX);
        assert_eq!(capacity(10, 4), 10);
        assert_eq!(capacity(10, 15), 15);
        assert_eq!(capacity(10, 100), 20);
    }
}
