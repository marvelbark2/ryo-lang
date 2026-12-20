//! Outbound HTTP clients, mail, file and object storage, and `sh` (§23, §26.11 to §26.14).

#![forbid(unsafe_code)]

pub mod client;
pub mod fs;
pub mod guard;
pub mod http;
pub mod mail;
pub mod sh;
pub mod storage;
