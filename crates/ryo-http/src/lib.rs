//! Listeners, TLS, HTTP/1.1 and HTTP/2, bodies, compression, WebSocket frames and assets. Knows no Ryo type (plan ch. 4.8).

//! `unsafe` code is permitted in this crate (plan ch. 4.5); each block carries a `// SAFETY:` comment.

pub mod api;
pub mod body;
pub mod compress;
pub mod disconnect;
pub mod files;
pub mod h1;
pub mod h2;
pub mod h3;
pub mod limits;
pub mod listen;
pub mod shutdown;
pub mod tls;
pub mod ws;
