//! What is left of a body that was read: the body, and the files as ranges of
//! it.

use std::collections::BTreeSet;
use std::fmt;
use std::io;
use std::sync::Arc;

use ryo_rt::abi::{Owned, Val};
use ryo_rt::desc::{DescId, TypeDesc};
use ryo_rt::handle::{Resource, new_object, with_resource};
use ryo_rt::region::RegionHost;

use super::Parts;
use super::file::Kept;
use crate::form::Pairs;
use crate::text::{FieldsId, Program, Shape};

/// A range of a body that is kept. It can be read as often as one likes, by
/// many at a time and on any thread. Each count of it keeps the whole body.
#[derive(Clone)]
pub struct Content {
    place: Place,
    /// Where it begins in the body.
    start: u64,
    len: u64,
}

/// Where a body is.
#[derive(Clone)]
pub(super) enum Place {
    Memory(Arc<Vec<u8>>),
    File(Arc<Kept>),
}

impl Content {
    /// The whole of a body of `len` bytes.
    pub(super) fn whole(place: Place, len: u64) -> Content {
        Content {
            place,
            start: 0,
            len,
        }
    }

    /// How many bytes it has.
    pub fn len(&self) -> u64 {
        self.len
    }

    /// Whether it has none.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// At most `len` bytes from `at`: fewer only where the content ends, and
    /// none from there on.
    ///
    /// If the body is in a file, each call that has something to read is one
    /// job, which begins when the future is first polled. A caller who wants
    /// all of a long content asks for one block after the other, as
    /// [`put_bytes`](super::put_bytes) does. The future holds no borrow, and
    /// dropping it cancels nothing but the wait.
    pub fn read(
        &self,
        at: u64,
        len: usize,
    ) -> impl Future<Output = io::Result<Vec<u8>>> + Send + use<> {
        let at = at.min(self.len);
        let len = (self.len - at).min(len as u64) as usize;
        let (place, from) = (self.place.clone(), self.start + at);
        async move {
            match place {
                _ if len == 0 => Ok(Vec::new()),
                Place::Memory(bytes) => Ok(bytes[from as usize..][..len].to_vec()),
                Place::File(file) => file.read(from, len).await,
            }
        }
    }

    /// Where the body is that it is a range of.
    #[cfg(test)]
    pub(super) fn place(&self) -> &Place {
        &self.place
    }

    /// All of it, if it is in memory.
    pub(super) fn in_memory(&self) -> Option<&[u8]> {
        match &self.place {
            Place::Memory(bytes) => Some(&bytes[self.start as usize..][..self.len as usize]),
            Place::File(_) => None,
        }
    }
}

/// Where it is and how long, and no byte of it.
impl fmt::Debug for Content {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let place = match self.place {
            Place::Memory(_) => "memory",
            Place::File(_) => "file",
        };
        f.debug_struct("Content")
            .field("place", &format_args!("{place}"))
            .field("start", &self.start)
            .field("len", &self.len)
            .finish()
    }
}

/// A form whose body was read. It is kept outside of any region, by whoever
/// runs the turn, so that each run of the turn can decode it anew.
///
/// Cloning it counts. The body goes with the last `Multipart` and the last
/// [`Upload`] of it.
#[derive(Clone)]
pub struct Multipart(Arc<Form>);

struct Form {
    pairs: Pairs<'static>,
    files: Vec<Upload>,
    body: Content,
}

impl Multipart {
    /// The form with these parts in `body`.
    pub(super) fn new(parts: Parts, body: Content) -> Multipart {
        let files = parts.files.into_iter().map(|file| Upload {
            filename: file.filename,
            media: file.media,
            content: Content {
                place: body.place.clone(),
                start: file.range.start,
                len: file.range.end - file.range.start,
            },
        });
        Multipart(Arc::new(Form {
            pairs: parts.pairs,
            files: files.collect(),
            body,
        }))
    }

    /// The names with their texts and the numbers of their files, for
    /// [`form::read`](crate::form::read()).
    pub fn pairs(&self) -> &Pairs<'static> {
        &self.0.pairs
    }

    /// The whole body, byte by byte as it was received.
    pub fn body(&self) -> &Content {
        &self.0.body
    }

    /// Gives [`form::read`](crate::form::read()) the files that it asks for:
    /// for each a new object of the type `upload` in the region of `host`,
    /// which is that of the values that are read. [`upload_type`] says what
    /// type a program wants.
    ///
    /// It gives `None` for a number that no file has, and if `upload` is not
    /// the type of a handle in the table of `host`.
    pub fn files<'a, 'r>(
        &'a self,
        host: &'a RegionHost<'r>,
        upload: &'r TypeDesc,
    ) -> impl FnMut(u32) -> Option<Owned<'r>> + use<'a, 'r> {
        move |n| {
            let file = self.0.files.get(n as usize)?;
            new_object(host, upload, Box::new(file.clone())).ok()
        }
    }
}

/// How much of each there is.
impl fmt::Debug for Multipart {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Multipart")
            .field("pairs", &self.0.pairs.len())
            .field("files", &self.0.files)
            .field("body", &self.0.body)
            .finish()
    }
}

/// What an object of the type `Upload` holds (§15.5(2)): the file, and what the
/// client says of it, of which nobody has looked at a word (§15.5(3)).
#[derive(Clone)]
pub struct Upload {
    filename: Arc<str>,
    media: Arc<str>,
    content: Content,
}

impl Upload {
    /// What the object `v` holds; `None` if it is no `Upload`, or one that is
    /// closed.
    pub fn of(v: Val<'_>) -> Option<Upload> {
        with_resource(v, |upload: &mut Upload| upload.clone())
    }

    /// The name that the client gives the file. Never use it as a path.
    pub fn filename(&self) -> &str {
        &self.filename
    }

    /// The media type that the client gives the file.
    pub fn media(&self) -> &str {
        &self.media
    }

    /// Its bytes.
    pub fn content(&self) -> &Content {
        &self.content
    }
}

/// Closing one gives up its count of the body, and waits for nothing.
impl Resource for Upload {
    fn close(self: Box<Self>) {}
}

/// Without the name and the media type.
impl fmt::Debug for Upload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Upload")
            .field("content", &self.content)
            .finish_non_exhaustive()
    }
}

/// The type of the files that `program` reads, at any depth; `None` if there is
/// no place for one. Only a form with a boundary can fill such a program
/// (§12.4(5), §15.5(1)).
pub fn upload_type(program: &Program) -> Option<DescId> {
    let mut seen = BTreeSet::from([program.root()]);
    let mut left = vec![program.root()];
    while let Some(id) = left.pop() {
        let node = &program[id];
        let fields = |id: FieldsId| program[id].list.iter().map(|field| field.node);
        let mut next = Vec::new();
        match &node.shape {
            Shape::File => return Some(node.desc),
            Shape::List(item) => next.push(*item),
            Shape::Map { key, value } => next.extend([*key, *value]),
            Shape::Record(record) => next.extend(fields(*record)),
            Shape::Enum(cases) => next.extend(cases.iter().flat_map(|(_, case)| fields(*case))),
            Shape::Error { fields: all, .. } => next.extend(fields(*all)),
            Shape::Text | Shape::Id(_) | Shape::Location(_) | Shape::Other => {}
        }
        left.extend(next.into_iter().filter(|id| seen.insert(*id)));
    }
    None
}
