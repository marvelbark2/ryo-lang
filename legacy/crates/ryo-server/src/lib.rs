// Subjective design lints accepted project-wide: request-pipeline entry points
// take many parameters, and several handler/closure types are irreducibly complex.

pub mod admin;
pub mod graphql;
pub mod graphql_exec;
pub mod http;
mod jit_support;
pub mod multipart;
pub mod query;
pub mod routes;
pub mod tls;
pub mod websocket;
