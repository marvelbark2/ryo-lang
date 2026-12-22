//! What is written reads back. Messages, pings and a Close are made of the
//! input; as a client writes them, by hand and in any fragments, the
//! decoder gives them back; and as the encoder writes them, a reader made by
//! hand does, which refuses a mask, a reserved bit and a length that is not
//! in its shortest form.

#![no_main]

use bytes::{Bytes, BytesMut};
use libfuzzer_sys::fuzz_target;
use ryo_http::ws::frame::{
    CONTROL_MAX, Decoder, Event, encode_close, encode_message, encode_ping, encode_pong,
};
use ryo_http::ws::{CloseCode, ClosePayload, Message, REASON_MAX, Text};

#[allow(dead_code, reason = "a part of what the tests use")]
#[path = "../../../crates/ryo-http/tests/ws_support/memory.rs"]
mod memory;

use memory::{BIN, CLOSE, CONT, Frame, PING, PONG, TEXT, close_frame, frame, raw, read_frames};

#[derive(Clone, Debug, PartialEq)]
enum Said {
    Message(Message),
    Ping(Vec<u8>),
    Pong(Vec<u8>),
    Close(Option<(u16, String)>),
}

/// Takes things off the front of the input.
struct Input<'d>(&'d [u8]);

impl<'d> Input<'d> {
    fn byte(&mut self) -> u8 {
        let Some((&b, rest)) = self.0.split_first() else {
            return 0;
        };
        self.0 = rest;
        b
    }

    fn bytes(&mut self, n: usize) -> &'d [u8] {
        let (bytes, rest) = self.0.split_at(n.min(self.0.len()));
        self.0 = rest;
        bytes
    }

    /// A payload: what is there, or repeated up to a length that needs a
    /// longer form.
    fn payload(&mut self) -> Vec<u8> {
        let (kind, n) = (self.byte(), usize::from(self.byte()));
        let bytes = self.bytes(n);
        match kind & 7 {
            0 => bytes.repeat(64),
            1 => bytes.repeat(1024),
            _ => bytes.to_vec(),
        }
    }

    fn text(&mut self, max: usize) -> String {
        let n = usize::from(self.byte());
        let mut s = String::from_utf8_lossy(self.bytes(n)).into_owned();
        while s.len() > max {
            s.pop();
        }
        s
    }
}

/// Writes a message as a client does, cut as the input says, sometimes with
/// a ping in the cut.
fn fragments(input: &mut Input<'_>, message: &Message, out: &mut Vec<u8>, said: &mut Vec<Said>) {
    let mut op = match message {
        Message::Text(_) => TEXT,
        Message::Binary(_) => BIN,
    };
    let mut rest = &message.as_bytes()[..];
    for _ in 0..input.byte() % 5 {
        let (part, after) = rest.split_at(usize::from(input.byte()).min(rest.len()));
        rest = after;
        out.extend(raw(op, part));
        op = CONT;
        if input.byte() & 1 == 0 {
            out.extend(frame(PING, b"between"));
            said.push(Said::Ping(b"between".to_vec()));
        }
    }
    out.extend(raw(0x80 | op, rest));
    said.push(Said::Message(message.clone()));
}

fuzz_target!(|data: &[u8]| {
    let mut input = Input(data);
    let mut client = Vec::new();
    let mut server = BytesMut::new();
    let mut expected = Vec::new();
    let mut frames = Vec::new();
    while !input.0.is_empty() && expected.last().is_none_or(|s| !matches!(s, Said::Close(_))) {
        match input.byte() % 8 {
            0 => {
                let mut p = input.payload();
                p.truncate(CONTROL_MAX);
                client.extend(frame(PING, &p));
                encode_pong(&p, &mut server);
                frames.push(Frame::new(PONG, &p));
                expected.push(Said::Ping(p));
            }
            1 => {
                let mut p = input.payload();
                p.truncate(CONTROL_MAX);
                client.extend(frame(PONG, &p));
                encode_ping(&mut server);
                frames.push(Frame::new(PING, ""));
                expected.push(Said::Pong(p));
            }
            2 => {
                let code = u16::from_be_bytes([input.byte(), input.byte()]);
                if let Ok(code) = CloseCode::new(code) {
                    let reason = input.text(REASON_MAX);
                    client.extend(close_frame(code.get(), &reason));
                    frames.push(Frame::close(code.get(), &reason));
                    expected.push(Said::Close(Some((code.get(), reason.clone()))));
                    encode_close(Some(&ClosePayload { code, reason }), &mut server);
                } else {
                    client.extend(frame(CLOSE, b""));
                    encode_close(None, &mut server);
                    frames.push(Frame::new(CLOSE, ""));
                    expected.push(Said::Close(None));
                }
            }
            n => {
                let message = if n & 1 == 0 {
                    let text = Message::Text(Text::from(input.text(usize::MAX)));
                    frames.push(Frame::new(TEXT, text.as_bytes()));
                    text
                } else {
                    let binary = Message::Binary(Bytes::from(input.payload()));
                    frames.push(Frame::new(BIN, binary.as_bytes()));
                    binary
                };
                encode_message(&message, &mut server);
                fragments(&mut input, &message, &mut client, &mut expected);
            }
        }
    }

    let mut decoder = Decoder::new(usize::MAX);
    let mut seen = Vec::new();
    let mut bytes = &client[..];
    while let Some(event) = decoder
        .decode(&mut bytes)
        .expect("a client that keeps the rules")
    {
        seen.push(match event {
            Event::Message(m) => Said::Message(m),
            Event::Ping(p) => Said::Ping(p.to_vec()),
            Event::Pong(p) => Said::Pong(p.to_vec()),
            Event::Close(p) => Said::Close(p.map(|p| (p.code.get(), p.reason))),
        });
    }
    assert_eq!(seen, expected);
    assert_eq!(decoder.held(), 0);

    let mut server = server.to_vec();
    assert_eq!(read_frames(&mut server), frames);
    assert!(server.is_empty());
});
