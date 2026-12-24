//! Owned by T-VM-03 (Function values and native binding).
//!
//! All natives that implement the library: the slices of [`ryo_std::bind`],
//! then those of every other crate, this one last.
//!
//! The lists are written once. Whoever writes a native puts its record in
//! the slice of its module and changes nothing here. What a slice still
//! lacks is in the file `expected-unbound.txt` beside it. A test holds these
//! files against the library and the lists, so no native entry is forgotten.
//! It finds the file of each slice by the full path that the slice has here.

#[cfg(test)]
mod tests;

use ryo_rt::abi::{NativeFn, OpaqueType};
use ryo_std::bind;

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
