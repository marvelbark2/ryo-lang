//! The decoder against a second one, written from RFC 6455 alone and as
//! plainly as can be: it has the whole input before it, looks at one byte
//! after another, and checks UTF-8 with the table of the Unicode standard.
//! Both must give the same events and refuse the same input at the same
//! byte, wherever the input is cut.

mod ws_support;

use proptest::prelude::*;
use ryo_http::ws::Message;
use ryo_http::ws::frame::{Decoder, Event};
use tokio_tungstenite::tungstenite;
use ws_support::*;

/// What the input holds up to its first breach, each with the number of
/// bytes that had to be read to know it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Seen {
    Text(Vec<u8>),
    Binary(Vec<u8>),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close(Option<(u16, Vec<u8>)>),
    /// The code of the server's answer.
    Breach(u16),
}

/// Whether `s` can begin a text, and whether it is one (Unicode 17, table
/// 3-7).
fn utf8(s: &[u8]) -> (bool, bool) {
    let mut i = 0;
    while i < s.len() {
        let (len, low, high) = match s[i] {
            0x00..=0x7f => (1, 0, 0),
            0xc2..=0xdf => (2, 0x80, 0xbf),
            0xe0 => (3, 0xa0, 0xbf),
            0xed => (3, 0x80, 0x9f),
            0xe1..=0xef => (3, 0x80, 0xbf),
            0xf0 => (4, 0x90, 0xbf),
            0xf1..=0xf3 => (4, 0x80, 0xbf),
            0xf4 => (4, 0x80, 0x8f),
            _ => return (false, false),
        };
        for k in 1..len {
            let (low, high) = if k == 1 { (low, high) } else { (0x80, 0xbf) };
            match s.get(i + k) {
                None => return (true, false),
                Some(b) if !(low..=high).contains(b) => return (false, false),
                Some(_) => {}
            }
        }
        i += len;
    }
    (true, true)
}

/// Reads `input` with a limit of `max` bytes for a message. `shortest` says
/// whether a length in a longer form than needed is a breach, as RFC 6455
/// §5.2 has it.
fn reference(input: &[u8], max: usize, shortest: bool) -> Vec<(usize, Seen)> {
    let mut seen = Vec::new();
    // The message in progress: whether it is text, and its payload.
    let mut message: Option<(bool, Vec<u8>)> = None;
    // How much of it is whole characters.
    let mut characters = 0;
    let mut at = 0;
    // The end of the input is the end of the function, wherever it is met.
    macro_rules! next {
        () => {{
            let Some(&b) = input.get(at) else { return seen };
            at += 1;
            b
        }};
    }
    macro_rules! breach {
        ($code:expr) => {{
            seen.push((at, Seen::Breach($code)));
            return seen;
        }};
    }
    loop {
        let first = next!();
        let (fin, op) = (first & 0x80 != 0, first & 0x0f);
        let sensible = match op {
            0 => message.is_some(),
            1 | 2 => message.is_none(),
            8..=10 => fin,
            _ => false,
        };
        if first & 0x70 != 0 || !sensible {
            breach!(1002);
        }
        let second = next!();
        if second & 0x80 == 0 || (op >= 8 && second & 0x7f > 125) {
            breach!(1002);
        }
        let mut len = u128::from(second & 0x7f);
        for (marker, bytes, least) in [(126, 2, 126), (127, 8, 65536)] {
            if second & 0x7f == marker {
                len = 0;
                for _ in 0..bytes {
                    len = len << 8 | u128::from(next!());
                }
                if (shortest && len < least) || len >= 1 << 63 {
                    breach!(1002);
                }
            }
        }
        if op < 8 {
            let had = message.as_ref().map_or(0, |m| m.1.len());
            if had as u128 + len > max as u128 {
                breach!(1009);
            }
        }
        let mask = [next!(), next!(), next!(), next!()];
        if op < 8 {
            let m = message.get_or_insert((op == 1, Vec::new()));
            for i in 0..len as usize {
                m.1.push(next!() ^ mask[i % 4]);
                if m.0 {
                    let (begins, whole) = utf8(&m.1[characters..]);
                    if !begins {
                        breach!(1007);
                    }
                    if whole {
                        characters = m.1.len();
                    }
                }
            }
            if fin && let Some((text, payload)) = message.take() {
                if text && !utf8(&payload[characters..]).1 {
                    breach!(1007);
                }
                characters = 0;
                let whole = if text { Seen::Text } else { Seen::Binary };
                seen.push((at, whole(payload)));
            }
            continue;
        }
        let mut payload = Vec::new();
        for i in 0..len as usize {
            payload.push(next!() ^ mask[i % 4]);
        }
        match op {
            9 => seen.push((at, Seen::Ping(payload))),
            10 => seen.push((at, Seen::Pong(payload))),
            _ => {
                let close = match payload.len() {
                    0 => None,
                    1 => breach!(1002),
                    _ => {
                        let code = u16::from(payload[0]) << 8 | u16::from(payload[1]);
                        if !matches!(code, 1000..=1003 | 1007..=1014 | 3000..=4999) {
                            breach!(1002);
                        }
                        if !utf8(&payload[2..]).1 {
                            breach!(1007);
                        }
                        Some((code, payload[2..].to_vec()))
                    }
                };
                // Nothing after it means anything.
                seen.push((at, Seen::Close(close)));
                return seen;
            }
        }
    }
}

/// What the decoder makes of the same input in pieces that end at `cuts`;
/// each event with the end of the piece it came out of.
fn decoded(input: &[u8], max: usize, cuts: &[usize]) -> Vec<(usize, Seen)> {
    let mut decoder = Decoder::new(max);
    let mut seen = Vec::new();
    let mut from = 0;
    for &to in cuts.iter().chain([&input.len()]) {
        let mut piece = &input[from..to];
        from = to;
        loop {
            let event = match decoder.decode(&mut piece) {
                Ok(None) => break,
                Ok(Some(Event::Message(Message::Text(t)))) => Seen::Text(t.as_bytes().to_vec()),
                Ok(Some(Event::Message(Message::Binary(b)))) => Seen::Binary(b.to_vec()),
                Ok(Some(Event::Ping(p))) => Seen::Ping(p.to_vec()),
                Ok(Some(Event::Pong(p))) => Seen::Pong(p.to_vec()),
                Ok(Some(Event::Close(p))) => {
                    Seen::Close(p.map(|p| (p.code.get(), p.reason.into_bytes())))
                }
                Err(v) => {
                    seen.push((to, Seen::Breach(v.cause().code().get())));
                    return seen;
                }
            };
            seen.push((to, event));
        }
    }
    seen
}

fn same(input: &[u8], max: usize, cuts: &[usize]) {
    let expected = reference(input, max, true);
    // A byte at a time, every event comes with the byte that completes it.
    let each: Vec<usize> = (1..=input.len()).collect();
    assert_eq!(decoded(input, max, &each), expected);
    // In pieces, with the piece that holds that byte.
    let piece_of = |at: usize| {
        cuts.iter()
            .copied()
            .find(|c| *c >= at)
            .unwrap_or(input.len())
    };
    let in_pieces: Vec<_> = expected
        .into_iter()
        .map(|(at, s)| (piece_of(at), s))
        .collect();
    assert_eq!(decoded(input, max, cuts), in_pieces);
}

/// Texts whose characters have every length and lie at the edges of the
/// table, and bytes that are none.
fn payload() -> impl Strategy<Value = Vec<u8>> {
    let piece = prop_oneof![
        6 => prop_oneof![
            Just(&b"a"[..]), Just(&b"\xc2\x80"[..]), Just(&b"\xdf\xbf"[..]), Just(&b"\xe0\xa0\x80"[..]),
            Just(&b"\xed\x9f\xbf"[..]), Just(&b"\xef\xbf\xbf"[..]), Just(&b"\xf0\x90\x80\x80"[..]),
            Just(&b"\xf4\x8f\xbf\xbf"[..]),
        ],
        1 => prop_oneof![
            Just(&b"\x80"[..]), Just(&b"\xc1"[..]), Just(&b"\xe0\x9f"[..]), Just(&b"\xed\xa0"[..]),
            Just(&b"\xf0\x8f"[..]), Just(&b"\xf4\x90"[..]), Just(&b"\xf5"[..]), Just(&b"\xe2\x82"[..]),
        ],
    ];
    prop_oneof![
        8 => proptest::collection::vec(piece, 0..6).prop_map(|p| p.concat()),
        1 => proptest::collection::vec(any::<u8>(), 120..130),
        1 => (65_530usize..65_540).prop_map(|n| vec![b'x'; n]),
    ]
}

/// Mostly a client that keeps the rules: messages cut into fragments at any
/// byte, with control frames between them; then, now and then, a byte that
/// is changed.
fn stream() -> impl Strategy<Value = Vec<u8>> {
    let control = prop_oneof![
        4 => (prop_oneof![Just(PING), Just(PONG)], proptest::collection::vec(any::<u8>(), 0..126))
            .prop_map(|(op, p)| frame(op, &p)),
        1 => prop_oneof![
            Just(vec![]), Just(vec![3]), Just(b"\x03\xe8".to_vec()), Just(b"\x03\xed".to_vec()),
            Just(b"\x03\xe8bye \xe2\x82\xac".to_vec()), Just(b"\x03\xe8\xe2\x82".to_vec()),
            Just(b"\x13\x88".to_vec()), Just(b"\x0f\xa0".to_vec()),
        ].prop_map(|p| frame(CLOSE, &p)),
    ];
    let cuts = proptest::collection::vec(any::<proptest::sample::Index>(), 0..5);
    let message = (
        any::<bool>(),
        payload(),
        cuts,
        proptest::option::of(control),
    )
        .prop_map(|(text, payload, cuts, control)| {
            let mut at: Vec<usize> = cuts.iter().map(|i| i.index(payload.len() + 1)).collect();
            at.extend([0, payload.len()]);
            at.sort_unstable();
            let last = at.len() - 2;
            let mut bytes = Vec::new();
            for (i, w) in at.windows(2).enumerate() {
                let op = match i {
                    0 if text => TEXT,
                    0 => BIN,
                    _ => CONT,
                };
                let fin = if i == last { 0x80 } else { 0 };
                bytes.extend(raw(fin | op, &payload[w[0]..w[1]]));
                if i == last / 2 {
                    bytes.extend(control.iter().flatten());
                }
            }
            bytes
        });
    let change = proptest::option::weighted(0.4, (any::<proptest::sample::Index>(), 0..8u32));
    (proptest::collection::vec(message, 1..5), change).prop_map(|(messages, change)| {
        let mut bytes = messages.concat();
        if let Some((i, bit)) = change {
            // Among the first bytes, where headers are.
            let i = i.index(bytes.len().min(200));
            bytes[i] ^= 1 << bit;
        }
        bytes
    })
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: ProptestConfig::default().cases.max(1000),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn two_decoders_agree_on_every_event_and_its_byte(
        bytes in stream(),
        cuts in proptest::collection::vec(any::<proptest::sample::Index>(), 0..12),
        max in prop_oneof![Just(1usize << 20), 0usize..40],
    ) {
        let mut cuts: Vec<usize> = cuts.iter().map(|i| i.index(bytes.len() + 1)).collect();
        cuts.sort_unstable();
        same(&bytes, max, &cuts);
    }

    #[test]
    fn tungstenite_takes_what_the_reference_takes(bytes in stream()) {
        agree(&bytes);
    }
}

#[test]
fn tungstenite_reads_a_length_in_a_longer_form_than_needed() {
    // The one point where it is less strict than RFC 6455 §5.2.
    let mut bytes = vec![0x82, 0x80 | 126, 0, 5, 0, 0, 0, 0];
    bytes.extend(b"hello");
    same(&bytes, 100, &[]);
    assert_eq!(reference(&bytes, 100, true), [(4, Seen::Breach(1002))]);
    assert_eq!(
        reference(&bytes, 100, false),
        [(13, Seen::Binary(b"hello".to_vec()))]
    );
    agree(&bytes);
}

/// Checks that tungstenite, as a server, makes of `bytes` what the reference
/// does, but for the reason of a breach.
fn agree(bytes: &[u8]) {
    let role = tungstenite::protocol::Role::Server;
    let io = Reads(std::io::Cursor::new(bytes.to_vec()));
    let mut theirs = tungstenite::WebSocket::from_raw_socket(io, role, None);
    for (_, expected) in reference(bytes, 1 << 20, false) {
        let got = match theirs.read() {
            Ok(tungstenite::Message::Text(t)) => Seen::Text(t.as_bytes().to_vec()),
            Ok(tungstenite::Message::Binary(b)) => Seen::Binary(b.to_vec()),
            Ok(tungstenite::Message::Ping(p)) => Seen::Ping(p.to_vec()),
            Ok(tungstenite::Message::Pong(p)) => Seen::Pong(p.to_vec()),
            // How it reports a code that is not allowed on the wire.
            Ok(tungstenite::Message::Close(Some(c))) if c.reason == "Protocol violation" => {
                Seen::Breach(0)
            }
            Ok(tungstenite::Message::Close(c)) => {
                Seen::Close(c.map(|c| (c.code.into(), c.reason.as_bytes().to_vec())))
            }
            Ok(tungstenite::Message::Frame(f)) => panic!("{f:?}"),
            Err(_) => Seen::Breach(0),
        };
        let expected = match expected {
            Seen::Breach(_) => Seen::Breach(0),
            other => other,
        };
        assert_eq!(got, expected);
    }
}

/// A stream that is read from, and whose writes go nowhere.
struct Reads(std::io::Cursor<Vec<u8>>);

impl std::io::Read for Reads {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0.read(buf)
    }
}

impl std::io::Write for Reads {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}
