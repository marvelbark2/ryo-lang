//! Packages, names, the type model, the checker, effects and error sets, web and data rules, HIR and the surface (§4 to §10, §12 to §21, §29.3).

#![forbid(unsafe_code)]

pub mod cache;
pub mod check;
pub mod data;
pub mod decl;
pub mod diag;
pub mod effects;
pub mod errors;
pub mod hir;
pub mod instance;
pub mod jobs;
pub mod literal;
pub mod names;
pub mod out;
pub mod package;
pub mod sig;
pub mod summary;
pub mod toplevel;
pub mod ty;
pub mod web;
