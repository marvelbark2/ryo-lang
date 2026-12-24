//! Query strings and forms: their names and values, and the parameters made
//! of them (§15.4; task T-CD-02).
//!
//! | For | Use |
//! |---|---|
//! | The pairs of a query string or a form, to look into | [`Pairs`] |
//! | A record, or one input by its name, from pairs | [`read()`] |
//! | The pairs of a value, to send or to show again | [`pairs_of`], [`Pairs::to_query`] |
//! | What a key stands for, before its text is shown again | [`node_of`] |
//!
//! # Pairs
//!
//! [`Pairs`] keep what was submitted, in order. [`Pairs::strict`] is for text
//! that fills parameters and refuses what is not well formed;
//! [`Pairs::lossy`] is for looking only. *Interim*, all of these: the text is
//! cut at `&`, and empty pieces are passed over; the first `=` parts name and
//! value, and a piece without one has an empty value; a text is refused also
//! for a name that nobody reads; and a value keeps every character, a U+0000
//! and the line ends that a browser sends among them.
//!
//! # Reading
//!
//! [`read()`] finds the place of each key in the program first, then goes
//! through the program in the order of the declaration, reads each value by
//! [`ryo_rt::text::form`], and checks it. What it gives is a
//! [`Draft`](crate::text::Draft), whose records are made after every input was
//! read ([`crate::text`] has the two steps).
//!
//! **Keys.** A key is decoded before it is cut at its points, so two spellings
//! of one key are one. It is known if it leads to a value that a form can
//! carry. Any other does nothing at all, *interim* not even make an element:
//! the name of a nested record alone, an element without a field, a field
//! that is not there, an index that has a zero in front. An index may have any
//! number of digits, and is compared by their number and then by themselves.
//!
//! **Values.** The five characters of [`u8::is_ascii_whitespace`] are removed
//! around every value but that of a `str`, also around a `secret`. *Interim:*
//! what is empty after that counts as empty. An `id` whose key is a `str` is
//! no `str`.
//!
//! **What is absent**: a default goes first, then the absence itself where a
//! field is optional, and then `null`. Where none of the three can stand there
//! is a problem. A `bool` has a rule of its own (§15.4(4)). *Interim* readings
//! around it:
//!
//! - A nested record is there if a known key leads into it, whatever the value.
//!   One that is not there and has to be is read as if all its fields were
//!   absent, so the problems stand at the fields.
//! - The record of a whole input is always there, also if it is nullable.
//! - A list that no key gives, and that has to be there, is a problem.
//! - The values of a list of scalars that has to be there are read as required
//!   fields are, an empty one as `null` if the element is nullable, and the
//!   problems of all of them stand at the one key. If the list may be absent, so
//!   may each value: an empty one is passed over, and if nothing is left the
//!   list is absent.
//! - No key leads to a map, to `json` or to an enum with payloads, nor, by the
//!   same reading, to `bytes`, `html`, a list of lists or a list of any of
//!   these. Such a field is read as one that was not sent.
//! - A file goes only to a field for one, and a text to none of these.
//!
//! # Limits
//!
//! At most [`MAX_PAIRS`] pairs, a value of at most [`MAX_DEPTH`] records and
//! lists inside one another, the whole being the first, at most [`MAX_FIELDS`]
//! fields in all its records together, given or not, and at most [`MAX_PATHS`]
//! bytes in the paths of these fields (all *interim*); more is [`BadRequest`].
//! A key that is not known is not looked at for its depth, and opens nothing.
//!
//! # Cost
//!
//! Reading takes O(n log n) for n bytes: every comparison of two indices ends
//! with the shorter one, and names are compared with the program's own only.
//! Memory is linear in the bytes. Beside that, each record that a key leads
//! into costs its fields, whether they were given or not: a few bytes for each
//! while it is read, and then the object, or a problem for each that has to
//! be there. A key can lead into [`MAX_DEPTH`] records, and [`MAX_FIELDS`]
//! bounds them all. A problem shares the way to it with its neighbours, but in
//! a `[FieldError]` each has its path as a text, with every index in it as it
//! was submitted. [`MAX_PATHS`] bounds these texts: a field has one problem, or
//! a few if its type has several checks. Only the values of a list of scalars
//! can have one each with the same path, and each of them came with that path
//! as its key.
//!
//! There is no recursion and no hash. Text without escapes is not copied until
//! it becomes an object of the region. For a record without lists the decoder
//! allocates the pairs, a table of the fields and the draft, and then the
//! objects; twenty fields take less than 3 µs (`benches/form.rs`).
//!
//! # What does not come back
//!
//! [`pairs_of`] writes a value so that [`read()`] gives it again, but for what
//! §15.4 cannot tell apart or not carry:
//!
//! - What is left out: a `secret`, a file, and whatever a form cannot carry.
//! - A field that is absent or `null`, if its default is another value; a
//!   `null` among the elements of a list; an optional field that is `null`
//!   comes back as absent.
//! - An empty text where a value may be absent, as an element that is nullable,
//!   or in a list that may be absent.
//! - An empty list, and a nested record or an element of which nothing is
//!   written.
//! - Blanks around an `id` whose key is a `str`, and such an `id` that is
//!   empty.
//! - A value that does not fulfil what its own type demands, as a default may,
//!   which is not checked: it is refused when it is read, and a `decimal` with
//!   more places than its scale is rounded before that.
//! - A `float` that is `-0.0`, which becomes `0.0`, and the bits of a NaN.
//! - A value of more than [`MAX_PAIRS`] pairs, deeper than [`MAX_DEPTH`], with
//!   more than [`MAX_FIELDS`] fields, or with paths of more than [`MAX_PATHS`]
//!   bytes.
//!
//! # Alternatives rejected
//!
//! - **A map from keys to values**: a list needs all of them, `Form<T>` the
//!   last and `req.query` the first, and names that a client chose would need
//!   a hash with a key, or a tree for twenty entries.
//! - **Asking for each field's key in turn**: the paths of a recursive type
//!   have no end, and the indices are known only from the keys.
//! - **Sorting the pairs by key**: every record would then be found by
//!   searching for the first of its keys, and compared letter by letter with
//!   its neighbours, for a form that has no lists.
//! - **Filling records while the keys are read**: problems would come in the
//!   order of the client's keys, and a key given twice would be read twice.
//! - **A tree of boxed nodes**: one allocation for each record, and a deep one
//!   would be dropped by recursion. Records and lists are numbers here.

#![warn(missing_docs)]

mod pairs;
mod read;
mod tree;
mod write;

pub use pairs::{BadRequest, Given, MAX_PAIRS, Pairs};
pub use read::{Files, Keys, Place, Refused, read};
pub use tree::{MAX_DEPTH, node_of};
pub use write::pairs_of;

pub use crate::text::{MAX_FIELDS, MAX_PATHS};
