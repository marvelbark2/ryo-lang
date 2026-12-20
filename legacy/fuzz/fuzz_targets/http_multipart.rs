#![no_main]

//! HTTP multipart fuzz target (roadmap #53).
//!
//! Feeds arbitrary bytes into `server::multipart::parse_multipart`
//! with a short fixed boundary. Exercises the delimiter-split,
//! header-parse, filename-sanitization, and content-type-sniff paths.

use libfuzzer_sys::fuzz_target;
use ryo::server::multipart::parse_multipart;

fuzz_target!(|data: &[u8]| {
    // Short boundary so the split path runs on small inputs.
    let _ = parse_multipart(data, "X", None);
    // Also try a long, punctuation-heavy boundary.
    let _ = parse_multipart(data, "----WebKitFormBoundary7MA4YWxkTrZu0gW", None);
});
