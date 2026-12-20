// Parser entry points legitimately thread many parameters (prefix, middleware,
// guards, config slots, …); a context struct would only add indirection.
#![allow(clippy::too_many_arguments)]

pub mod ast;
pub mod builtins_meta;
pub mod fmt;
pub mod interpreter;
pub mod lexer;
pub mod loader;
pub mod optimize;
pub mod parser;
pub mod pretty;
pub mod query_registry;
pub mod resolver;
pub mod stability;
pub mod token;
