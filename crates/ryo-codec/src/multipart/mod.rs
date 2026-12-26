//! Forms with files: `multipart/form-data`, cut into its parts while it
//! arrives, and the `Upload` values made of it (§12.4(5), §15.4, §15.5; task
//! T-CD-03).
//!
//! | For | Use |
//! |---|---|
//! | What separates the parts of a body | [`Delimiter::of`] |
//! | Reading a body from the network, and keeping it | [`read()`] with a [`Source`] and a [`Storage`] |
//! | Only finding the parts, without I/O | [`Parser`] |
//! | The parameters of a handler, in each run of a turn | [`Multipart::pairs`] and [`Multipart::files`], for [`form::read`](crate::form::read()) |
//! | Whether a handler takes files at all | [`upload_type`] |
//! | The body, or one file, as a `bytes` | [`put_bytes`] |
//! | A file, for whoever streams or saves it | [`Upload::of`], then [`Content::read`] |
//!
//! # The way of a body
//!
//! [`read()`] takes a chunk from the source, shows it to the [`Parser`], and
//! then puts it behind the others. The parser remembers texts, and of a file
//! only where it begins and ends. So a body is stored once, in the form in which
//! the client has sent it, and everything else points into it: a file is a
//! [`Content`] with an offset and a length, and `req.body()` (§12.7(4)) is the
//! one that has all of it.
//!
//! A [`Multipart`] belongs to no region. A turn that is tried again (§19.3(3))
//! decodes it once more in the region of the new run, and gets new objects over
//! the old bytes. An object counts the body and nothing else, so it works for
//! as long as its region does, also when the `Multipart` is gone by then.
//!
//! # Where a part ends
//!
//! By RFC 7578 and RFC 2046 §5.1, taken strictly. A line end is CR and LF, and
//! nothing else is one. If the boundary is `cut`, then `--cut` separates parts
//! where a line begins, which is also the first byte of the body, and the line
//! end in front belongs to the separator. After an empty content there need not
//! be two line ends: that of the empty line in the head will do.
//!
//! - Behind the boundary stand either two hyphens, and the form is over, or
//!   spaces and tabs and a line end, and a head follows. *Interim:* anything
//!   else is malformed, so a boundary that is the beginning of a longer word in
//!   a file is an error of the client, which has to choose another one.
//! - *Interim:* the text in front of the first separator and the text behind
//!   the last one mean nothing. They are read and stored with the rest, as the
//!   limit of the source counts them.
//! - A form can have no part at all. One whose last separator is missing was
//!   cut off, and is malformed.
//! - *Interim:* in a head no line begins with two hyphens and the boundary, not
//!   even one that has a colon later on (RFC 2046 §5.1.1). `--cut--: a` would
//!   pass for a header, but there are readers for which the form is over at this
//!   place, so it is malformed.
//!
//! The boundary comes out of the `Content-Type`. *Interim:* without quotes it
//! may have every character but a blank and a semicolon, since clients leave
//! the quotes out where the grammar wants them.
//!
//! # Heads
//!
//! What a head means is *interim* where the RFCs leave it open or clients do
//! not follow them:
//!
//! - It is UTF-8 without control characters, save the tab. Each line has a name
//!   and a colon; blanks around the value do not count; a value does not go on
//!   in the next line.
//! - There is one `Content-Disposition`. It is `form-data` and has a `name`,
//!   which may be empty. That, a `filename` and a `Content-Type` are given once
//!   at most. A `Content-Transfer-Encoding` may only say that nothing was
//!   encoded. All else is skipped, and with it the parameter `filename*`.
//! - Parameters are parted by semicolons; there may be too many of these, and
//!   blanks beside them, but none beside the `=`. The name of a parameter is a
//!   token, as that of a header is. In quotes a backslash only protects a quote.
//!   In any other place it is a backslash, because of clients that send
//!   `C:\scans\1.png`. A `%22` stays as it is: one client writes it for a quote,
//!   and in the name of another's file it is these three characters.
//! - A part is a file because it has a `filename`, and for no other reason. A
//!   text is UTF-8, even if its head claims something else.
//! - An empty `filename` over an empty content is what an input sends in which
//!   no file was chosen. That becomes an empty text, and then §15.4(3) decides.
//!   If only one of the two is empty, it is a file.
//! - The type of a file that has none is `application/octet-stream`. A
//!   `Content-Type` with an empty value is given, and empty.
//!
//! Name and type of a file are the client's word (§15.5(3)). They are passed on
//! letter by letter, and used for nothing here.
//!
//! What a form makes of its parts is no business of this module: the pairs are
//! in the order of the body, and [`form`](crate::form) has the rules about keys
//! that are repeated, unknown or of the wrong kind.
//!
//! # Which error
//!
//! The one that the earliest byte shows, and nothing is read after it
//! (*interim*). How the network has cut the body therefore plays no part. If
//! one byte shows two, a limit goes first, and then what began earlier. What
//! can only be known at the end of something, such as a head without a name,
//! counts at that end; a character that is not UTF-8 counts at the byte which
//! breaks it.
//!
//! # Limits
//!
//! The route's limit for the body is the source's to enforce (§15.5(4)); its
//! error comes back unchanged, also if the form was over by then. *Interim*
//! limits of this module, against a body that is small and dear:
//!
//! - [`MAX_PAIRS`](crate::form::MAX_PAIRS) parts. The line that would begin one
//!   more is the error.
//! - [`MAX_HEAD`] bytes for each head.
//! - [`MAX_TEXT`] bytes for all that has to be in memory from the first to the
//!   last byte: texts, names, file names and media types.
//!
//! No file is too large, and there are never too many of them, as long as the
//! body is allowed. What a request takes meanwhile is a buffer of
//! [`Storage::in_memory`] bytes, a chunk, a head and the texts, whatever the
//! size of its files; and for each part, of which there are not many, the few
//! words that say what it is. No text and no name keeps room that it does not
//! use, so [`MAX_TEXT`] holds for the memory too. Only while a long text moves
//! to a larger place is it there twice.
//!
//! # The file of a body
//!
//! A body that does not fit in the buffer moves to a temporary file, one
//! buffer after the other. The source is not asked for more until a write has
//! ended, and so a slow disk slows the client down.
//!
//! The file loses its name right after it was made. From then on it lives as
//! long as its descriptor, of which a request has one however many files the
//! form has, and there is nothing that a crash could leave behind. *Interim:*
//! a process that is killed between the two calls leaves an empty file, and
//! nobody looks for these. Another user cannot guess the name, and could
//! neither open the file nor put a link in its place.
//!
//! All who read share the descriptor. Each call says from where, so nobody
//! moves a cursor of somebody else. The descriptor goes with the last count,
//! which can be a `Multipart`, an `Upload` in a region, a `Content`, or a job.
//!
//! *Interim:* whatever goes wrong with the file is the fault `internal`. It
//! says what was done and the kind of the error, and no path. This is for Unix.
//! On other systems the module compiles, and a body has to fit in the buffer.
//!
//! # Jobs
//!
//! No system call for a file is made on the thread that runs the turn. Each is
//! a job for [`Blocking`], whose contract is at [`Blocking::run`]; closing the
//! file is one too, since the system then frees all its blocks. Whoever waits
//! for a job learns of its end by a waker, and also learns if it has panicked
//! or was thrown away. Whoever stops waiting does not stop the job: it finishes
//! for nobody, and drops its count.
//!
//! [`read()`] can have the thread for long if the source always has a chunk
//! ready. *Interim:* after 256 KiB it lets the others go first, once. A chunk
//! counts 256 bytes more than it has, as a million tiny ones are work too, and
//! a very long one is parsed in pieces.
//!
//! # Cost
//!
//! The time grows with the bytes, whatever they are. In a file the parser looks
//! for a CR with a hyphen two bytes later, at 32 places together, and compares
//! from there. A boundary has no CR in it, so the search goes on behind all
//! that was the same, and never comes back. The worst that a client can do is
//! to put such a pair everywhere: then the 32 places are looked at once for
//! each of them.
//!
//! Nothing is allocated for the contents of files, except what grows with
//! their number. Each part takes its name, and the text or the two strings of
//! the file; lines of heads all use one buffer. [`read()`] has the buffer of
//! the storage, which goes to each write and comes back, and allocates for each
//! job the job and the place of its answer. `benches/multipart.rs` measures
//! these.
//!
//! # What the callers have to do
//!
//! *The pipeline of requests* (T-WR-02, §12.5):
//!
//! 1. Look at the media type. If it is another one and [`upload_type`] finds a
//!    type in the program of the body, answer 415 (*interim*, for a body that
//!    could be read otherwise). If it is this one, call [`Delimiter::of`].
//! 2. Make a [`Source`] of the body, which enforces `max_body`, and one
//!    [`Storage`] for the server, in the system's directory for temporary files
//!    (*interim*) and with the runtime's pool for blocking calls.
//! 3. Await [`read()`] in the turn's `Task::until_signal`, once: before the
//!    first run, or when the handler asks for the body. Of the three ways to
//!    stop, [`Stopped::Source`] has an answer of its own,
//!    [`Stopped::BadRequest`] is a 400 and [`Stopped::Fault`] a 500.
//! 4. Keep the [`Multipart`] beside the turn, and in each run give its pairs and
//!    files to [`form::read`](crate::form::read()), and its body to
//!    [`put_bytes`] for `req.body()`.
//!
//! *Streams and storage* (T-OT-04): `u.stream` and `u.save` take the
//! [`Upload::content`] of [`Upload::of`] and read it block by block, each block
//! when the one before was taken. A save is a copy, since a file without a name
//! cannot be moved. Neither the file name nor the media type is fit for a path
//! or for an answer to a browser without a check.
//!
//! # Alternatives rejected
//!
//! - **One temporary file for each file of the form**: ten thousand empty ones
//!   would take as many descriptors, and the body as it was sent, which
//!   `req.body()` wants, would have to be stored beside them.
//! - **A file that keeps its name**, removed by a guard: a crash leaves it, and
//!   something has to sweep the directory. It would save `u.save` a copy, but
//!   only within one file system.
//! - **Unlinked from the start** (`O_TMPFILE`): Linux alone has it, and not on
//!   every file system.
//! - **A write for each chunk**: small chunks would each be a job, and a job
//!   costs more than they do.
//! - **Reading on while a block is written**: a second buffer for each request,
//!   for a client that is seldom faster than the disk.
//! - **A parser that hands out events** instead of positions: each caller would
//!   have to put the pieces together, and a file would be copied to be stored.
//! - **Searching for the whole separator** by a table of shifts: such a table is
//!   made for each boundary, and what it could skip is less than what comes in
//!   one vector.
//! - **Mending what is broken**, such as line ends of one byte or a missing end:
//!   two readers of one body would then see different parts, which is how a
//!   filter in front of the server is passed.
//! - **Mapping the file into memory**: it needs `unsafe`, and a disk that fails
//!   would kill the process.

#![warn(missing_docs)]

mod bad;
mod delimiter;
mod file;
mod gathered;
mod head;
mod job;
mod kept;
pub mod natives;
mod params;
mod parser;
mod read;

pub use bad::{BadRequest, Stopped};
pub use delimiter::Delimiter;
pub use job::Blocking;
pub use kept::{Content, Multipart, Upload, upload_type};
pub use natives::put_bytes;
pub use parser::{FilePart, Parser, Parts};
pub use read::{Source, Storage, read};

/// The most bytes of the head of a part, with its empty line (*interim*).
pub const MAX_HEAD: usize = 16 * 1024;

/// The most bytes that the texts of a form have together with the names, the
/// file names and the media types of its parts (*interim*). All of these are in
/// memory; the files are not among them.
pub const MAX_TEXT: usize = 8 * 1024 * 1024;

/// The most bytes of a body that stay in memory, unless a [`Storage`] says
/// otherwise (*interim*).
pub const IN_MEMORY: usize = 256 * 1024;

/// What a file is whose client names no media type (*interim*).
const NO_MEDIA: &str = "application/octet-stream";
