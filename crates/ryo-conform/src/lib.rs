//! The conformance case format, runner and report by rule (§1.3, §29.8; task T-CF-01).

#![forbid(unsafe_code)]

pub mod case;
pub mod fuzz;
pub mod http;
pub mod measure;
pub mod modes;
pub mod querydiff;
pub mod release;
pub mod report;
