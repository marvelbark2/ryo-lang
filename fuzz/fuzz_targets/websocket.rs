#![no_main]

//! WebSocket fuzz target (roadmap #54).
//!
//! Ryo delegates WS framing to `tokio-tungstenite`, so this target
//! focuses on our own handshake computation and message-text dispatch
//! surface — the parts we own.
//!
//! Fuzzed entry points:
//!   1. `tungstenite::handshake::derive_accept_key` over arbitrary
//!      `Sec-WebSocket-Key` header bytes (reused by our upgrade path).
//!   2. UTF-8 validation of incoming text frames, which our Ryo
//!      `on text()` handler path relies on.

use libfuzzer_sys::fuzz_target;
use tungstenite::handshake::derive_accept_key;

fuzz_target!(|data: &[u8]| {
    // Accept-key derivation: must not panic on any byte slice.
    let _ = derive_accept_key(data);

    // Text-frame UTF-8 gate: our handler dispatches `Message::Text(s)`
    // with `s: String`, so fuzz the boundary between raw bytes and
    // the UTF-8 validation that tungstenite performs before handoff.
    let _ = std::str::from_utf8(data);
});
