//! Reading a body while it arrives, and keeping it.

use std::fmt;
use std::future::poll_fn;
use std::path::Path;
use std::sync::Arc;
use std::task::{Context, Poll};

use ryo_rt::abi::Fault;

use super::file::{Kept, given_up};
use super::job::{self, Blocking};
use super::kept::{Content, Place};
use super::{Delimiter, IN_MEMORY, Multipart, Parser, Stopped};

/// The work after which [`read`] lets others have the thread, in bytes.
const TURN: usize = 256 * 1024;

/// What a chunk costs beside its bytes, in bytes. If these alone counted, a
/// source of chunks with one byte each could go on for a very long time.
const PER_CHUNK: usize = 256;

/// Where the bytes of a body come from. It also has the limit of the whole
/// body: beyond it, it gives an error in the place of a chunk.
pub trait Source {
    /// Some bytes that follow one another. A chunk may be empty.
    type Chunk: AsRef<[u8]>;
    /// Why there are no more, although the body has not ended.
    type Error;

    /// The next chunk; `None` after the last one. It is not called again after
    /// that, nor after an error.
    fn poll_chunk(
        &mut self,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Self::Chunk, Self::Error>>>;
}

/// Where bodies are kept.
#[derive(Clone)]
pub struct Storage {
    /// The directory for those that are too large for the memory. The files
    /// there have no name but for a moment, and nobody has to clean it up.
    pub dir: Arc<Path>,
    /// Runs every call that has to do with such a file.
    pub blocking: Arc<dyn Blocking>,
    /// The most bytes of a body that stay in memory, for each body.
    pub in_memory: usize,
}

impl Storage {
    /// With [`IN_MEMORY`] bytes in memory.
    pub fn new(dir: impl Into<Arc<Path>>, blocking: Arc<dyn Blocking>) -> Storage {
        Storage {
            dir: dir.into(),
            blocking,
            in_memory: IN_MEMORY,
        }
    }
}

impl fmt::Debug for Storage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Storage")
            .field("dir", &self.dir)
            .field("in_memory", &self.in_memory)
            .finish_non_exhaustive()
    }
}

/// Reads the whole body from `source`, cuts it into its parts by `delimiter`
/// and keeps it in `storage`. The [notes](super) say how.
///
/// It can be dropped at any time. A write that is under way then goes on
/// without it, and the file goes with that.
pub async fn read<S: Source>(
    mut source: S,
    delimiter: &Delimiter,
    storage: &Storage,
) -> Result<Multipart, Stopped<S::Error>> {
    let mut parser = Parser::new(delimiter);
    let mut keeping = Keeping::new(storage);
    let mut pace = Pace { done: 0 };
    while let Some(chunk) = poll_fn(|cx| source.poll_chunk(cx)).await {
        let chunk = chunk.map_err(Stopped::Source)?;
        let mut rest = chunk.as_ref();
        pace.work(PER_CHUNK).await;
        while !rest.is_empty() {
            let (piece, behind) = rest.split_at(rest.len().min(TURN - pace.done));
            // A body that is refused is not written.
            parser.feed(piece)?;
            keeping.add(piece).await?;
            pace.work(piece.len()).await;
            rest = behind;
        }
    }
    drop(source);
    let parts = parser.finish()?;
    Ok(Multipart::new(parts, keeping.finish().await?))
}

/// Counts work, and gives the thread away in between.
struct Pace {
    /// Since it did so: always less than [`TURN`].
    done: usize,
}

impl Pace {
    async fn work(&mut self, bytes: usize) {
        self.done += bytes;
        if self.done < TURN {
            return;
        }
        self.done = 0;
        let mut waited = false;
        poll_fn(|cx| {
            if std::mem::replace(&mut waited, true) {
                return Poll::Ready(());
            }
            cx.waker().wake_by_ref();
            Poll::Pending
        })
        .await;
    }
}

/// A body on its way to where it is kept.
struct Keeping<'s> {
    storage: &'s Storage,
    /// The last bytes. It never gets larger than the storage allows.
    buffer: Vec<u8>,
    /// `None` as long as the buffer has all of the body.
    file: Option<Arc<Kept>>,
    /// The bytes that the file has.
    written: u64,
}

impl<'s> Keeping<'s> {
    fn new(storage: &'s Storage) -> Keeping<'s> {
        Keeping {
            storage,
            buffer: Vec::new(),
            file: None,
            written: 0,
        }
    }

    /// Adds `bytes`. If the buffer is full, this takes until it is written.
    async fn add(&mut self, mut bytes: &[u8]) -> Result<(), Fault> {
        let most = self.storage.in_memory.max(1);
        while !bytes.is_empty() {
            let (now, later) = bytes.split_at(bytes.len().min(most - self.buffer.len()));
            let len = self.buffer.len() + now.len();
            if len > self.buffer.capacity() {
                let room = len.max(self.buffer.capacity().saturating_mul(2)).min(most);
                self.buffer.reserve_exact(room - self.buffer.len());
            }
            self.buffer.extend_from_slice(now);
            let full = self.buffer.len() == most;
            if full && (self.file.is_some() || !later.is_empty()) {
                self.write().await?;
            }
            bytes = later;
        }
        Ok(())
    }

    /// Writes the buffer to the file, which the first call makes. The buffer
    /// goes to the job and comes back empty.
    async fn write(&mut self) -> Result<(), Fault> {
        let mut buffer = std::mem::take(&mut self.buffer);
        let (len, at) = (buffer.len() as u64, self.written);
        let answer = match self.file.clone() {
            Some(file) => job::run(&*self.storage.blocking, move || {
                file.write(&buffer, at)?;
                buffer.clear();
                Ok((None, buffer))
            }),
            None => {
                let (dir, blocking) = (self.storage.dir.clone(), self.storage.blocking.clone());
                job::run(&*self.storage.blocking, move || {
                    let file = Kept::new(&dir, blocking)?;
                    file.write(&buffer, at)?;
                    buffer.clear();
                    Ok((Some(Arc::new(file)), buffer))
                })
            }
        };
        let (made, buffer) = answer.await.unwrap_or_else(|| Err(given_up("write")))?;
        self.file = made.or(self.file.take());
        self.buffer = buffer;
        self.written += len;
        Ok(())
    }

    /// The body, after its last byte.
    async fn finish(mut self) -> Result<Content, Fault> {
        let fits = self.file.is_none() && self.buffer.len() <= self.storage.in_memory;
        if !fits && !self.buffer.is_empty() {
            self.write().await?;
        }
        let len = self.written + self.buffer.len() as u64;
        let place = match self.file {
            Some(file) => Place::File(file),
            None if self.buffer.capacity() == self.buffer.len() => {
                Place::Memory(Arc::new(self.buffer))
            }
            // Copied for the reason that `Gathered::into_text` gives.
            None => Place::Memory(Arc::new(self.buffer.as_slice().to_vec())),
        };
        Ok(Content::whole(place, len))
    }
}

#[cfg(test)]
mod tests {
    use std::pin::pin;
    use std::task::{Context, Waker};

    use super::*;

    /// None of these bodies needs a job.
    struct NoJobs;

    impl Blocking for NoJobs {
        fn run(&self, _: Box<dyn FnOnce() + Send>) {
            panic!("the body fits in memory");
        }
    }

    fn at_once<F: Future>(future: F) -> F::Output {
        match pin!(future).poll(&mut Context::from_waker(Waker::noop())) {
            Poll::Ready(out) => out,
            Poll::Pending => panic!("nothing is waited for"),
        }
    }

    /// The buffer grows in steps, never beyond what the storage allows, and a
    /// body that stays in it has the memory of its bytes alone.
    #[test]
    fn a_buffer_is_never_larger_than_allowed_and_no_longer_than_its_body() {
        const MOST: usize = 1_000;
        let storage = Storage {
            in_memory: MOST,
            ..Storage::new(std::path::PathBuf::new(), Arc::new(NoJobs))
        };
        for len in [0, 1, 700, MOST] {
            let mut keeping = Keeping::new(&storage);
            let mut rooms = std::collections::BTreeSet::new();
            for n in 0..len {
                at_once(keeping.add(&[n as u8])).unwrap();
                rooms.insert(keeping.buffer.capacity());
            }
            assert!(rooms.len() <= 11 && rooms.iter().all(|room| *room <= MOST));
            let (block, exact) = (keeping.buffer.as_ptr(), keeping.buffer.capacity() == len);
            let content = at_once(keeping.finish()).unwrap();
            assert_eq!(content.len(), len as u64);
            let Place::Memory(bytes) = content.place() else {
                panic!("{content:?}");
            };
            assert_eq!((bytes.len(), bytes.capacity()), (len, len));
            assert_eq!(bytes.as_ptr() == block, exact, "{len} bytes are moved");
        }
    }
}
