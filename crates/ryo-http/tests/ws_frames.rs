//! The frame decoder and encoder against RFC 6455 §5, §7.4 and §8.1: every
//! expectation is from its text, none from the code.

mod ws_support;

use bytes::{Bytes, BytesMut};
use proptest::prelude::*;
use ryo_http::ws::frame::{
    CONTROL_MAX, Decoder, Event, Violation, encode_close, encode_message, encode_ping, encode_pong,
};
use ryo_http::ws::{CloseCause, CloseCode, ClosePayload, Message};
use ws_support::*;

/// An [`Event`] that owns what it holds.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Seen {
    Message(Message),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close(Option<(u16, String)>),
    Violation(Violation),
}

/// Everything a decoder gives for `pieces`, past violations as far as it
/// goes on.
fn decode_all<'p>(decoder: &mut Decoder, pieces: impl IntoIterator<Item = &'p [u8]>) -> Vec<Seen> {
    let mut seen = Vec::new();
    for mut piece in pieces {
        loop {
            match decoder.decode(&mut piece) {
                Ok(None) => {
                    assert!(piece.is_empty(), "nothing more, though bytes are left");
                    break;
                }
                Ok(Some(event)) => seen.push(match event {
                    Event::Message(m) => Seen::Message(m),
                    Event::Ping(p) => Seen::Ping(p.to_vec()),
                    Event::Pong(p) => Seen::Pong(p.to_vec()),
                    Event::Close(p) => Seen::Close(p.map(|p| (p.code.get(), p.reason))),
                }),
                Err(v) => {
                    seen.push(Seen::Violation(v));
                    if decoder.is_broken() {
                        return seen;
                    }
                }
            }
        }
    }
    seen
}

const LIMIT: usize = 1 << 20;

fn decode(bytes: &[u8]) -> Vec<Seen> {
    decode_all(&mut Decoder::new(LIMIT), [bytes])
}

fn refused(bytes: &[u8]) -> Violation {
    match decode(bytes).as_slice() {
        [Seen::Violation(v)] => *v,
        other => panic!("not one violation: {other:?}"),
    }
}

fn join(frames: &[Vec<u8>]) -> Vec<u8> {
    frames.concat()
}

#[test]
fn the_examples_of_the_rfc_are_read_and_written() {
    // §5.7. The masked ones are a client's.
    let hello = [
        0x81, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58,
    ];
    assert_eq!(decode(&hello), [Seen::Message(text("Hello"))]);
    let pong = [
        0x8a, 0x85, 0x37, 0xfa, 0x21, 0x3d, 0x7f, 0x9f, 0x4d, 0x51, 0x58,
    ];
    assert_eq!(decode(&pong), [Seen::Pong(b"Hello".to_vec())]);

    let written = |f: &dyn Fn(&mut BytesMut)| {
        let mut out = BytesMut::new();
        f(&mut out);
        out.to_vec()
    };
    assert_eq!(
        written(&|o| encode_message(&text("Hello"), o)),
        [0x81, 0x05, 0x48, 0x65, 0x6c, 0x6c, 0x6f]
    );
    let small = written(&|o| encode_message(&binary(vec![7; 256]), o));
    assert_eq!(small[..4], [0x82, 0x7e, 0x01, 0x00]);
    assert_eq!(small.len(), 4 + 256);
    let large = written(&|o| encode_message(&binary(vec![7; 65536]), o));
    assert_eq!(large[..10], [0x82, 0x7f, 0, 0, 0, 0, 0, 1, 0, 0]);
    assert_eq!(large.len(), 10 + 65536);
    assert_eq!(
        written(&|o| encode_pong(b"Hello", o)),
        [0x8a, 0x05, 0x48, 0x65, 0x6c, 0x6c, 0x6f]
    );
    assert_eq!(written(&|o| encode_ping(o)), [0x89, 0x00]);
    assert_eq!(written(&|o| encode_close(None, o)), [0x88, 0x00]);
    let payload = ClosePayload {
        code: CloseCode::GOING_AWAY,
        reason: "bye".to_owned(),
    };
    assert_eq!(
        written(&|o| encode_close(Some(&payload), o)),
        [0x88, 0x05, 0x03, 0xe9, b'b', b'y', b'e']
    );
}

#[test]
fn lengths_are_read_in_each_form_and_written_in_the_shortest() {
    for n in [
        0, 1, 7, 8, 9, 124, 125, 126, 127, 1000, 65534, 65535, 65536, 65537, 200_000,
    ] {
        let payload: Vec<u8> = (0..n).map(|i| (i * 31 % 251) as u8).collect();
        assert_eq!(
            decode(&frame(BIN, &payload)),
            [Seen::Message(binary(payload.clone()))],
            "{n}"
        );
        let mut out = BytesMut::new();
        encode_message(&binary(payload.clone()), &mut out);
        // `read_frames` refuses a length that is not in its shortest form.
        assert_eq!(
            read_frames(&mut out.to_vec()),
            [Frame::new(BIN, &payload)],
            "{n}"
        );
    }
}

#[test]
fn a_length_in_a_longer_form_than_needed_is_a_breach() {
    let with = |second: u8, length: &[u8]| {
        let mut f = vec![0x82, 0x80 | second];
        f.extend(length);
        f
    };
    for n in [0u16, 1, 125] {
        assert_eq!(refused(&with(126, &n.to_be_bytes())), Violation::BadLength);
    }
    for n in [0u64, 125, 126, 65535, 1 << 63, u64::MAX] {
        assert_eq!(refused(&with(127, &n.to_be_bytes())), Violation::BadLength);
    }
    // The least that needs each form is not.
    assert_eq!(decode(&with(126, &126u16.to_be_bytes())), []);
    assert_eq!(decode(&with(127, &65536u64.to_be_bytes())), []);
}

#[test]
fn reserved_bits_and_opcodes_and_missing_masks_are_refused_at_their_byte() {
    for bits in [0x10, 0x20, 0x40, 0x30, 0x50, 0x60, 0x70] {
        assert_eq!(refused(&[0x81 | bits]), Violation::ReservedBits);
        assert_eq!(refused(&[0x89 | bits]), Violation::ReservedBits);
    }
    for op in [3, 4, 5, 6, 7, 0xb, 0xc, 0xd, 0xe, 0xf] {
        assert_eq!(refused(&[0x80 | op]), Violation::ReservedOpcode(op));
        assert_eq!(refused(&[op]), Violation::ReservedOpcode(op));
    }
    // §5.1: a client's frame is masked, whatever it is.
    for op in [TEXT, BIN, CLOSE, PING, PONG] {
        assert_eq!(refused(&[0x80 | op, 0]), Violation::Unmasked);
    }
}

#[test]
fn control_frames_are_whole_and_short() {
    for op in [CLOSE, PING, PONG] {
        assert_eq!(refused(&[op]), Violation::FragmentedControl);
        for second in [126, 127] {
            assert_eq!(refused(&[0x80 | op, 0x80 | second]), Violation::LongControl);
        }
    }
    let longest = vec![b'x'; CONTROL_MAX];
    assert_eq!(decode(&frame(PING, &longest)), [Seen::Ping(longest)]);
}

#[test]
fn fragments_are_joined_and_control_frames_may_stand_between_them() {
    let bytes = join(&[
        unfinished(TEXT, b"one "),
        frame(PING, b"a"),
        unfinished(CONT, b""),
        unfinished(CONT, b"two "),
        frame(PONG, b"b"),
        frame(CONT, b"three"),
        frame(BIN, b"next"),
    ]);
    assert_eq!(
        decode(&bytes),
        [
            Seen::Ping(b"a".to_vec()),
            Seen::Pong(b"b".to_vec()),
            Seen::Message(text("one two three")),
            Seen::Message(binary("next")),
        ]
    );
    // An empty message is one too, in one frame or several.
    assert_eq!(decode(&frame(TEXT, b"")), [Seen::Message(text(""))]);
    assert_eq!(
        decode(&join(&[unfinished(BIN, b""), frame(CONT, b"")])),
        [Seen::Message(binary(""))]
    );
}

#[test]
fn fragments_out_of_order_are_a_breach() {
    assert_eq!(refused(&frame(CONT, b"x")), Violation::NothingToContinue);
    assert_eq!(
        refused(&unfinished(CONT, b"x")),
        Violation::NothingToContinue
    );
    assert_eq!(
        decode(&join(&[frame(TEXT, b"x"), frame(CONT, b"y")])),
        [
            Seen::Message(text("x")),
            Seen::Violation(Violation::NothingToContinue)
        ]
    );
    for op in [TEXT, BIN] {
        assert_eq!(
            refused(&join(&[unfinished(TEXT, b"x"), frame(op, b"y")])),
            Violation::UnfinishedMessage
        );
    }
}

#[test]
fn a_message_over_the_limit_is_refused_from_its_header() {
    // Exactly the limit passes, in one frame or in three.
    let mut d = Decoder::new(10);
    assert_eq!(
        decode_all(&mut d, [&frame(BIN, &[1; 10])[..]]),
        [Seen::Message(binary(vec![1; 10]))]
    );
    let three = join(&[
        unfinished(BIN, &[1; 4]),
        unfinished(CONT, &[1; 6]),
        frame(CONT, b""),
    ]);
    assert_eq!(
        decode_all(&mut d, [&three[..]]),
        [Seen::Message(binary(vec![1; 10]))]
    );
    // One byte more does not, with only the length read: no mask, no payload.
    for len in [11u64, 125, 126, 65535, 65536, 1 << 40, (1 << 63) - 1] {
        let header = head(0x80 | BIN, len);
        let without_mask = &header[..header.len() - 4];
        let mut d = Decoder::new(10);
        assert_eq!(
            decode_all(&mut d, [without_mask]),
            [Seen::Violation(Violation::TooLarge)],
            "{len}"
        );
        assert_eq!(d.held(), 0);
    }
    // All fragments count together, the control frames between them not.
    let mut d = Decoder::new(10);
    let bytes = join(&[
        unfinished(TEXT, b"12345"),
        frame(PING, &[0; 100]),
        unfinished(CONT, b"67890"),
        head(CONT, 1),
    ]);
    assert_eq!(
        decode_all(&mut d, [&bytes[..]]),
        [
            Seen::Ping(vec![0; 100]),
            Seen::Violation(Violation::TooLarge)
        ]
    );
    assert_eq!(d.held(), 0, "what had arrived of it is let go");
    // A limit of nothing lets empty messages through.
    let mut d = Decoder::new(0);
    assert_eq!(
        decode_all(&mut d, [&frame(BIN, b"")[..]]),
        [Seen::Message(binary(""))]
    );
}

#[test]
fn past_a_refused_message_the_frames_are_still_followed() {
    // Too large, or not UTF-8: the client's Close is found behind the rest
    // of the message, and other messages are not given.
    let large = join(&[
        unfinished(BIN, &[1; 50]),
        frame(PING, b"p"),
        frame(CONT, &[1; 50]),
    ]);
    let invalid = join(&[unfinished(TEXT, b"\xff and so on"), frame(CONT, b"\xfe")]);
    for (message, violation) in [
        (large, Violation::TooLarge),
        (invalid, Violation::InvalidUtf8),
    ] {
        let bytes = join(&[
            message,
            frame(TEXT, b"another"),
            close_frame(1000, "done"),
            b"anything at all".to_vec(),
        ]);
        let mut d = Decoder::new(40);
        let seen = decode_all(&mut d, [&bytes[..]]);
        assert_eq!(seen.first(), Some(&Seen::Violation(violation)));
        assert_eq!(
            seen.last(),
            Some(&Seen::Close(Some((1000, "done".to_owned()))))
        );
        assert!(!seen.iter().any(|s| matches!(s, Seen::Message(_))));
        assert_eq!(d.held(), 0);
        assert!(d.is_closed());
    }
}

#[test]
fn a_broken_framing_stays_broken_and_reads_nothing() {
    let mut d = Decoder::new(LIMIT);
    let mut bytes = &frame(3, b"")[..];
    assert_eq!(d.decode(&mut bytes), Err(Violation::ReservedOpcode(3)));
    let good = frame(TEXT, b"x");
    let mut bytes = &good[..];
    assert_eq!(d.decode(&mut bytes), Err(Violation::ReservedOpcode(3)));
    assert_eq!(bytes.len(), good.len());
    assert!(d.is_broken());
}

#[test]
fn text_is_checked_as_it_arrives() {
    // Table 3-7 of the Unicode standard: the shortest, longest and forbidden
    // sequences of each length.
    let good: &[&[u8]] = &[
        b"\x00",
        b"\x7f",
        b"\xc2\x80",
        b"\xdf\xbf",
        b"\xe0\xa0\x80",
        b"\xed\x9f\xbf",
        b"\xee\x80\x80",
        b"\xef\xbf\xbf",
        b"\xf0\x90\x80\x80",
        b"\xf4\x8f\xbf\xbf",
    ];
    let bad: &[&[u8]] = &[
        b"\x80",
        b"\xbf",
        b"\xc0",
        b"\xc1",
        b"\xf5",
        b"\xff",
        b"\xc2\x7f",
        b"\xe0\x9f",
        b"\xed\xa0",
        b"\xe1\x80\x41",
        b"\xf0\x8f",
        b"\xf4\x90",
        b"\xf1\x80\x80\xc0",
    ];
    for g in good {
        let s = std::str::from_utf8(g).unwrap();
        // In one frame, and with a frame for each byte.
        assert_eq!(decode(&frame(TEXT, g)), [Seen::Message(text(s))]);
        let mut pieces = vec![unfinished(TEXT, b"")];
        pieces.extend(g.iter().map(|b| unfinished(CONT, &[*b])));
        pieces.push(frame(CONT, b""));
        assert_eq!(decode(&join(&pieces)), [Seen::Message(text(s))]);
        // Cut short at the end of the message, it is not text.
        for cut in 1..g.len() {
            assert_eq!(
                decode(&frame(TEXT, &g[..cut])),
                [Seen::Violation(Violation::InvalidUtf8)]
            );
        }
    }
    for b in bad {
        // Refused with its last byte, though the message goes on.
        let mut bytes = head(TEXT, 1000);
        bytes.extend(raw(0, &[b"ok ", *b].concat())[6..].iter());
        let (last, before) = bytes.split_last().unwrap();
        let mut d = Decoder::new(LIMIT);
        assert_eq!(decode_all(&mut d, [before]), [], "{b:x?}");
        assert_eq!(
            decode_all(&mut d, [&[*last][..]]),
            [Seen::Violation(Violation::InvalidUtf8)],
            "{b:x?}"
        );
        // In a binary message the same bytes are nobody's business.
        assert_eq!(decode(&frame(BIN, b)), [Seen::Message(binary(*b))]);
    }
}

#[test]
fn a_close_holds_nothing_or_a_code_that_may_be_sent() {
    // §7.4.1 and §7.4.2, and the IANA registry for 1012 to 1014.
    let allowed = |c: u16| matches!(c, 1000..=1003 | 1007..=1014 | 3000..=4999);
    for code in 0..=u16::MAX {
        let seen = decode(&close_frame(code, ""));
        if allowed(code) {
            assert_eq!(seen, [Seen::Close(Some((code, String::new())))]);
        } else {
            assert_eq!(seen, [Seen::Violation(Violation::BadClose)], "{code}");
        }
        assert_eq!(CloseCode::new(code).is_ok(), allowed(code), "{code}");
    }
    assert_eq!(decode(&frame(CLOSE, b"")), [Seen::Close(None)]);
    assert_eq!(
        decode(&frame(CLOSE, b"\x03")),
        [Seen::Violation(Violation::BadClose)]
    );
    let longest = "é".repeat(61) + "x";
    assert_eq!(
        decode(&close_frame(4999, &longest)),
        [Seen::Close(Some((4999, longest)))]
    );
    assert_eq!(
        decode(&frame(CLOSE, b"\x03\xe8\xff")),
        [Seen::Violation(Violation::InvalidUtf8)]
    );
}

#[test]
fn what_follows_a_close_is_discarded_even_after_a_bad_one() {
    let mut d = Decoder::new(LIMIT);
    let bytes = join(&[close_frame(1000, ""), frame(TEXT, b"late"), vec![0xff; 100]]);
    assert_eq!(
        decode_all(&mut d, [&bytes[..]]),
        [Seen::Close(Some((1000, String::new())))]
    );
    let mut d = Decoder::new(LIMIT);
    let bytes = join(&[close_frame(1005, ""), vec![0xff; 100]]);
    assert_eq!(
        decode_all(&mut d, [&bytes[..]]),
        [Seen::Violation(Violation::BadClose)]
    );
    assert!(d.is_closed() && !d.is_broken());
}

#[test]
fn each_violation_has_the_code_the_rfc_gives_it() {
    for (violation, cause, code) in [
        (Violation::TooLarge, CloseCause::TooLarge, 1009),
        (Violation::InvalidUtf8, CloseCause::Invalid, 1007),
        (Violation::ReservedBits, CloseCause::Protocol, 1002),
        (Violation::ReservedOpcode(3), CloseCause::Protocol, 1002),
        (Violation::Unmasked, CloseCause::Protocol, 1002),
        (Violation::FragmentedControl, CloseCause::Protocol, 1002),
        (Violation::LongControl, CloseCause::Protocol, 1002),
        (Violation::BadLength, CloseCause::Protocol, 1002),
        (Violation::NothingToContinue, CloseCause::Protocol, 1002),
        (Violation::UnfinishedMessage, CloseCause::Protocol, 1002),
        (Violation::BadClose, CloseCause::Protocol, 1002),
    ] {
        assert_eq!(violation.cause(), cause);
        assert_eq!(cause.code().get(), code);
    }
}

#[test]
fn fragments_cost_no_more_than_the_bytes_they_carry() {
    // A hundred thousand empty fragments: nothing.
    let mut d = Decoder::new(LIMIT);
    let mut bytes = &join(&[unfinished(BIN, b"")])[..];
    assert_eq!(d.decode(&mut bytes), Ok(None));
    let empty = unfinished(CONT, b"").repeat(1000);
    for _ in 0..100 {
        let mut bytes = &empty[..];
        assert_eq!(d.decode(&mut bytes), Ok(None));
        assert_eq!(d.held(), 0);
    }
    // Fragments of one byte: at most two for one.
    for i in 1..=5000usize {
        let one = unfinished(CONT, b"x");
        assert_eq!(d.decode(&mut &one[..]), Ok(None));
        assert!(d.held() >= i && d.held() <= (2 * i).max(64), "{i}");
    }
    // A header that announces much, and little that comes.
    let mut d = Decoder::new(1 << 30);
    let mut bytes = head(0x80 | BIN, 1 << 30);
    bytes.extend([0; 100]);
    assert_eq!(d.decode(&mut &bytes[..]), Ok(None));
    assert!(d.held() <= 200, "{}", d.held());
}

/// Frames that are mostly right, sometimes not, and a limit in the way.
fn stream() -> impl Strategy<Value = Vec<u8>> {
    let payload = prop_oneof![
        proptest::collection::vec(any::<u8>(), 0..200),
        "\\PC{0,60}".prop_map(String::into_bytes),
    ];
    let first = prop_oneof![
        9 => prop_oneof![
            Just(0x81u8), Just(0x82), Just(0x01), Just(0x02), Just(0x00), Just(0x80),
            Just(0x89), Just(0x8a)
        ],
        1 => prop_oneof![Just(0x88u8), any::<u8>()],
    ];
    let one = (first, payload).prop_map(|(f, p)| raw(f, &p));
    proptest::collection::vec(one, 1..12).prop_map(|frames| frames.concat())
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: ProptestConfig::default().cases.max(2000),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn the_result_does_not_depend_on_the_cuts(
        bytes in stream(),
        cuts in proptest::collection::vec(any::<proptest::sample::Index>(), 0..20),
        limit in prop_oneof![Just(LIMIT), 0usize..300],
    ) {
        let whole = decode_all(&mut Decoder::new(limit), [&bytes[..]]);
        let single = decode_all(&mut Decoder::new(limit), bytes.chunks(1));
        prop_assert_eq!(&whole, &single);
        let mut at: Vec<usize> = cuts.iter().map(|i| i.index(bytes.len() + 1)).collect();
        at.extend([0, bytes.len()]);
        at.sort_unstable();
        let pieces = at.windows(2).map(|w| &bytes[w[0]..w[1]]);
        prop_assert_eq!(&whole, &decode_all(&mut Decoder::new(limit), pieces));
    }

    #[test]
    fn a_message_reads_back_whatever_its_fragments(
        payload in proptest::collection::vec(any::<u8>(), 0..5000),
        cuts in proptest::collection::vec(any::<proptest::sample::Index>(), 0..8),
        pings in proptest::collection::vec(any::<bool>(), 9),
    ) {
        let mut at: Vec<usize> = cuts.iter().map(|i| i.index(payload.len() + 1)).collect();
        at.extend([0, payload.len()]);
        at.sort_unstable();
        let last = at.len() - 2;
        let mut bytes = Vec::new();
        for (i, w) in at.windows(2).enumerate() {
            if pings[i % pings.len()] {
                bytes.extend(frame(PING, b"between"));
            }
            let op = if i == 0 { BIN } else { CONT };
            let fin = if i == last { 0x80 } else { 0 };
            bytes.extend(raw(fin | op, &payload[w[0]..w[1]]));
        }
        let mut seen = decode(&bytes);
        seen.retain(|s| *s != Seen::Ping(b"between".to_vec()));
        prop_assert_eq!(seen, vec![Seen::Message(Message::Binary(Bytes::from(payload)))]);
    }
}
