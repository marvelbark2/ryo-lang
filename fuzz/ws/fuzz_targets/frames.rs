//! Arbitrary bytes in arbitrary pieces, to the frame decoder: it gives the
//! same whatever the cuts, holds no more memory than the module `ws::frame`
//! states, never gives a message over the limit or text that is not UTF-8,
//! and gives nothing after a Close or a broken frame.

#![no_main]

use bytes::Bytes;
use libfuzzer_sys::fuzz_target;
use ryo_http::ws::Message;
use ryo_http::ws::frame::{Decoder, Event, Violation};

#[derive(Debug, PartialEq, Eq)]
enum Seen {
    Text(Bytes),
    Binary(Bytes),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close(Option<(u16, String)>),
    Violation(Violation),
}

/// Everything the decoder gives for `bytes`, cut into pieces of the lengths
/// `cut` gives.
fn decode(max: usize, mut bytes: &[u8], mut cut: impl FnMut() -> usize) -> Vec<Seen> {
    let mut decoder = Decoder::new(max);
    let mut seen = Vec::new();
    let mut fed = 0;
    while !bytes.is_empty() {
        let (mut piece, rest) = bytes.split_at(cut().clamp(1, bytes.len()));
        bytes = rest;
        fed += piece.len();
        loop {
            let had = piece.len();
            let was_closed = decoder.is_closed();
            let event = match decoder.decode(&mut piece) {
                Ok(None) => {
                    assert!(piece.is_empty());
                    break;
                }
                Ok(Some(event)) => match event {
                    Event::Message(Message::Text(t)) => {
                        assert!(std::str::from_utf8(t.as_bytes()).is_ok());
                        assert!(t.as_bytes().len() <= max);
                        Seen::Text(t.into_bytes())
                    }
                    Event::Message(Message::Binary(b)) => {
                        assert!(b.len() <= max);
                        Seen::Binary(b)
                    }
                    Event::Ping(p) => Seen::Ping(p.to_vec()),
                    Event::Pong(p) => Seen::Pong(p.to_vec()),
                    Event::Close(p) => Seen::Close(p.map(|p| (p.code.get(), p.reason))),
                },
                Err(v) => Seen::Violation(v),
            };
            assert!(!was_closed, "{event:?} after a Close");
            assert!(decoder.held() <= (2 * fed).max(64).min(max.max(64)));
            seen.push(event);
            if decoder.is_broken() {
                // It stays so, and takes nothing more.
                let left = piece.len();
                assert!(decoder.decode(&mut piece).is_err());
                assert_eq!(piece.len(), left);
                return seen;
            }
            // Every event but a violation has bytes of its own.
            assert!(piece.len() < had || matches!(seen.last(), Some(Seen::Violation(_))));
        }
        assert!(decoder.held() <= (2 * fed).max(64).min(max.max(64)));
    }
    seen
}

fuzz_target!(|data: &[u8]| {
    let Some((&[a, b, seed], bytes)) = data.split_first_chunk::<3>() else {
        return;
    };
    // Limits from nothing to 64 KiB, the small ones as likely as the rest.
    let max = usize::from(u16::from_be_bytes([a, b])) >> (a & 0x0f);
    let whole = decode(max, bytes, || usize::MAX);
    assert_eq!(whole, decode(max, bytes, || 1));
    // Pieces of many lengths, from the seed (an xorshift).
    let mut state = u32::from(seed) << 8 | 1;
    let cuts = || {
        state ^= state << 13;
        state ^= state >> 17;
        state ^= state << 5;
        (state % 23) as usize
    };
    assert_eq!(whole, decode(max, bytes, cuts));
});
