//! PostgreSQL connections, pool, pipelining, transactions, statement description and notifications. Knows no Ryo type (plan ch. 4.9).

#![forbid(unsafe_code)]

pub mod api;
pub mod conn;
pub mod describe;
pub mod error;
pub mod lane;
pub mod notify;
pub mod pool;
pub mod types;
