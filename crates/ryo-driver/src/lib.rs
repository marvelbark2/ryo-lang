//! The one front-end entry, image build and load, serving and reload (§11.1, §29.1; plan D2).

#![forbid(unsafe_code)]

pub mod against;
pub mod assets;
pub mod bundle;
pub mod check;
pub mod command;
pub mod config;
pub mod deps;
pub mod docs;
pub mod fix;
pub mod fmt;
pub mod from01;
pub mod r#gen;
pub mod image;
pub mod incremental;
pub mod literals;
pub mod mail;
pub mod natives;
pub mod observe;
pub mod serve;
pub mod surface;
pub mod test;

pub use check::check;
