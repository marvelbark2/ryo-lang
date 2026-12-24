//! Owned by T-VM-03 (Function values and native binding).
//!
//! All natives that implement the library: the slices of [`ryo_std::bind`],
//! then those of every other crate, this one last.
//!
//! # To bind a native
//!
//! The lists here are written once. Whoever writes a native changes files of
//! its own module only:
//!
//! 1. Write the native ([`Native`](ryo_rt::abi::Native)). Its `SIG` follows
//!    from the parameters of its entry in `std/sig`, one form after the other
//!    ([`ParamForm`](ryo_rt::abi::ParamForm) has the rules). A type parameter
//!    `T` of the entry is a [`TypeArg`](ryo_rt::abi::TypeArg), numbered from 0
//!    in the order in which the entry declares them.
//! 2. Put its record in `FUNCTIONS` of the module's `natives.rs`, by the symbol
//!    that the entry has behind `native`. The record of a type goes into
//!    `TYPES`, with the class that the entry's `kind` asks for. For
//!    `kind handle` that is `Handle`, unless a value has to outlast its turn: a
//!    handle can be in no constant and in no `let` of a module. A type with
//!    values that belong there has the class `Function`, and a line in `LASTING`
//!    of `check.rs`. If that line is missing, the integrator adds it: it is the
//!    one part of a binding that is outside of the binder's module. For the few
//!    types of `VALUES`, in the same file, the binder chooses between the two.
//! 3. Delete the line of the symbol in `expected-unbound.txt`, beside that
//!    file. An empty list stays where it is.
//! 4. Run `cargo test -p ryo-driver --lib natives`, for `ryo_std` also
//!    `cargo test -p ryo-std --test bind_structure`. An error names the symbol
//!    and the file, and says what to do.
//!
//! Whether a native may wait is said by its entry alone, with the mark `waits`.
//! No record repeats it.
//!
//! # What is compared, and when
//!
//! The tests hold slices, lists and library against each other: each native
//! entry is in one slice or in one list, each slice is in the fixed lists once,
//! and each record is what its entry asks for (`check`). That is the same for
//! every program, so no start of one has to find it out.
//!
//! One thing an entry leaves open: what slot a type has that is not one of the
//! language's own, or an `id<T>`. The entry gives its name and no more, and for
//! an alias, an enum or a type of the program only an image has the answer. So
//! it is compared when one is linked
//! ([`Natives::link`](ryo_vm::native::Natives::link)), with the table that
//! [`records`] makes. `tests/natives_run.rs` links that table to an image, and
//! runs it.
//!
//! A test reads the fixed lists from the source, to know the file of each
//! slice. So each slice stands there by its full path, and the lists keep their
//! form, `static FUNCTIONS: … ];`.
//!
//! # Alternatives rejected
//!
//! - **To compare records and entries when a program starts**: nothing that a
//!   program does can change the answer.
//! - **To state `waits` in the record of a native too**: a second answer, which
//!   could differ from the entry's.
//! - **A map by symbol in place of the list**: a symbol that is there twice
//!   would lose one of its natives without a word.

#[cfg(test)]
mod check;
#[cfg(test)]
mod tests;

use core::fmt;
use std::collections::HashMap;

use ryo_rt::abi::{NativeFn, OpaqueType};
use ryo_sig::{Implementation, Library, Mark, Module};
use ryo_std::bind;
use ryo_vm::native::Record;

/// The functions, slice by slice.
pub fn functions() -> impl Iterator<Item = &'static [NativeFn]> + Clone {
    bind::FUNCTIONS.iter().chain(FUNCTIONS).copied()
}

/// The opaque types, slice by slice.
///
/// No type of the language is among them, because the library has no entry
/// for one. Where such a type takes hooks, as `json`, `html` and maps do,
/// whoever builds an image names them in a call of
/// [`ryo_rt::desc::DescBuilder::set_hooks`].
pub fn types() -> impl Iterator<Item = &'static [OpaqueType]> + Clone {
    bind::TYPES.iter().chain(TYPES).copied()
}

/// The functions, slice by slice in one list, each with what its entry in
/// `library` says of waiting.
///
/// ```no_run
/// use ryo_ir::image::Image;
/// use ryo_vm::native::{LinkError, Natives};
///
/// fn linked(image: &Image) -> Result<Natives, Vec<LinkError>> {
///     let library = ryo_sig::std_library().expect("the library can be read");
///     let records = ryo_driver::natives::records(library).expect("each native has an entry");
///     Natives::link(image, &[&records])
/// }
/// ```
///
/// An error names every symbol that no native function of `library` has. The
/// tests find that in the table as it is, so it comes only from a library that
/// is not the one of this build.
///
/// A symbol that is there twice stays there twice: linking refuses it.
pub fn records(library: &Library<'_>) -> Result<Vec<Record>, NoEntry> {
    joined(library, functions().flatten())
}

/// [`records`] for the natives `functions`.
fn joined<'n>(
    library: &Library<'_>,
    functions: impl Iterator<Item = &'n NativeFn>,
) -> Result<Vec<Record>, NoEntry> {
    // Not the types: an entry of one is no answer for a function.
    let entries = library.modules().iter().flat_map(Module::functions);
    let waits: HashMap<&str, bool> = entries
        .filter_map(|entry| match entry.implementation() {
            Implementation::Native { symbol } => {
                Some((symbol, entry.marks().contains(Mark::Waits)))
            }
            Implementation::Prelude | Implementation::Builtin => None,
        })
        .collect();
    let mut records = Vec::new();
    let mut symbols = Vec::new();
    for native in functions {
        match waits.get(native.symbol()) {
            Some(waits) => records.push(Record::new(*native, *waits)),
            None => symbols.push(native.symbol()),
        }
    }
    if symbols.is_empty() {
        Ok(records)
    } else {
        Err(NoEntry { symbols })
    }
}

/// The natives of the table that the library does not have ([`records`]).
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct NoEntry {
    /// Their symbols, in the order of the table. There is at least one.
    pub symbols: Vec<&'static str>,
}

impl fmt::Display for NoEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "the library has no native function {}",
            self.symbols.join(", ")
        )
    }
}

impl std::error::Error for NoEntry {}

static FUNCTIONS: &[&[NativeFn]] = &[
    ryo_rt::stream::natives::FUNCTIONS,
    ryo_codec::json::natives::FUNCTIONS,
    ryo_codec::multipart::natives::FUNCTIONS,
    ryo_data::held::natives::FUNCTIONS,
    ryo_data::notify::natives::FUNCTIONS,
    ryo_data::once::natives::FUNCTIONS,
    ryo_data::sqllit::natives::FUNCTIONS,
    ryo_data::sudo::natives::FUNCTIONS,
    ryo_data::tx::natives::FUNCTIONS,
    ryo_jobs::event::natives::FUNCTIONS,
    ryo_jobs::run::natives::FUNCTIONS,
    ryo_jobs::schedule::natives::FUNCTIONS,
    ryo_out::client::natives::FUNCTIONS,
    ryo_out::fs::natives::FUNCTIONS,
    ryo_out::http::natives::FUNCTIONS,
    ryo_out::sh::natives::FUNCTIONS,
    ryo_out::storage::natives::FUNCTIONS,
    ryo_web::context::natives::FUNCTIONS,
    ryo_web::deferred::natives::FUNCTIONS,
    ryo_web::forms::natives::FUNCTIONS,
    ryo_web::markup::natives::FUNCTIONS,
    ryo_web::middleware::natives::FUNCTIONS,
    ryo_web::response::natives::FUNCTIONS,
    ryo_web::session::natives::FUNCTIONS,
    ryo_web::socket::natives::FUNCTIONS,
    ryo_web::stream::natives::FUNCTIONS,
    crate::assets::natives::FUNCTIONS,
    crate::config::natives::FUNCTIONS,
    crate::mail::natives::FUNCTIONS,
    crate::observe::natives::FUNCTIONS,
    crate::test::natives::FUNCTIONS,
    crate::test::doubles::natives::FUNCTIONS,
    crate::test::request::natives::FUNCTIONS,
];

static TYPES: &[&[OpaqueType]] = &[
    ryo_rt::stream::natives::TYPES,
    ryo_codec::json::natives::TYPES,
    ryo_codec::multipart::natives::TYPES,
    ryo_data::held::natives::TYPES,
    ryo_data::notify::natives::TYPES,
    ryo_data::once::natives::TYPES,
    ryo_data::sqllit::natives::TYPES,
    ryo_data::sudo::natives::TYPES,
    ryo_data::tx::natives::TYPES,
    ryo_jobs::event::natives::TYPES,
    ryo_jobs::run::natives::TYPES,
    ryo_jobs::schedule::natives::TYPES,
    ryo_out::client::natives::TYPES,
    ryo_out::fs::natives::TYPES,
    ryo_out::http::natives::TYPES,
    ryo_out::sh::natives::TYPES,
    ryo_out::storage::natives::TYPES,
    ryo_web::context::natives::TYPES,
    ryo_web::deferred::natives::TYPES,
    ryo_web::forms::natives::TYPES,
    ryo_web::markup::natives::TYPES,
    ryo_web::middleware::natives::TYPES,
    ryo_web::response::natives::TYPES,
    ryo_web::session::natives::TYPES,
    ryo_web::socket::natives::TYPES,
    ryo_web::stream::natives::TYPES,
    crate::assets::natives::TYPES,
    crate::config::natives::TYPES,
    crate::mail::natives::TYPES,
    crate::observe::natives::TYPES,
    crate::test::natives::TYPES,
    crate::test::doubles::natives::TYPES,
    crate::test::request::natives::TYPES,
];
