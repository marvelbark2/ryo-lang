//! Parent module; its children are owned by the tasks named in their own files.

pub mod build;
pub mod check;
pub mod client;
pub mod db;
pub mod deps;
pub mod dev;
pub mod env;
pub mod fix;
pub mod fmt;
pub mod jobs;
pub mod lsp;
pub mod migrate;
pub mod routes;
pub mod run;
pub mod test;
