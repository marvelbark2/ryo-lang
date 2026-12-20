#![no_main]

//! HTTP query-string fuzz target (roadmap #53).
//!
//! Feeds arbitrary UTF-8 into `server::query::parse_query` and
//! `server::query::extract_path_params`.

use libfuzzer_sys::fuzz_target;
use ryo::server::query::{extract_path_params, parse_query};

fuzz_target!(|data: &[u8]| {
    let Ok(s) = std::str::from_utf8(data) else {
        return;
    };
    let _ = parse_query(s);

    // Try the path-param extractor with the same string as both pattern and input,
    // plus split halves, to exercise the matching logic.
    if s.len() >= 2 {
        let mid = s.len() / 2;
        let (a, b) = s.split_at(mid);
        let _ = extract_path_params(a, b);
    }
});
