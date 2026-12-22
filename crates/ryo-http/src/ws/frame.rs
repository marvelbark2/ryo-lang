//! The codec of RFC 6455 §5, without input or output: a [`Decoder`] of what
//! a client sends and the encoding of what the server sends.
//!
//! # The decoder
//!
//! It takes bytes cut anywhere, one slice after another, and gives whole
//! messages and control frames. What it gives depends on the bytes alone,
//! never on where they were cut (the fuzz target `frames` checks this).
//!
//! A frame is judged as early as its bytes allow and in their order: the
//! reserved bits and the opcode with the first byte, the mask bit and a
//! control frame's length with the second, a length not in its shortest form
//! and a message over the limit once the length is read. So a message too
//! large is refused from the frame header that takes it over the limit, with
//! nothing of that frame stored.
//!
//! **Memory.** A decoder holds one message in progress and nothing for each
//! fragment: fragments are joined as they arrive. The buffer of a message in
//! progress has room for at most twice the payload bytes that have arrived,
//! or 64 bytes; the length a header announces reserves nothing. So a client
//! pays for the memory it takes, at two for one, however many or small its
//! fragments, and the message handed over is cut to its exact size. A
//! control frame's payload is held in place (125 bytes).
//!
//! **Copies.** Each payload byte is copied once, from the slice it arrived
//! in to its message's buffer, and unmasked there. Unmasking in the
//! transport's own buffer, so as to keep its slices, was rejected: the
//! buffer is shared with what arrives next, and one small message would keep
//! a 64 KiB read alive.
//!
//! **UTF-8.** Text is checked as it arrives, up to the last whole character,
//! so invalid text fails with the first byte that cannot be right, whatever
//! the fragments; a character may be split between two of them.

use std::fmt;

use bytes::{BufMut, Bytes, BytesMut};

use super::close::{CloseCause, CloseCode, ClosePayload};
use super::message::{Message, Text};

/// Longest payload of a control frame (RFC 6455 §5.5).
pub const CONTROL_MAX: usize = 125;

/// Longest header of a frame from a client: two bytes, eight of length and
/// four of mask.
const HEAD_MAX: usize = 14;

/// Smallest buffer of a message whose length is not known.
const SMALL: usize = 64;

const FIN: u8 = 0x80;
const RESERVED: u8 = 0x70;
const MASKED: u8 = 0x80;

const CONTINUATION: u8 = 0x0;
const TEXT: u8 = 0x1;
const BINARY: u8 = 0x2;
const CLOSE: u8 = 0x8;
const PING: u8 = 0x9;
const PONG: u8 = 0xa;

/// What a client's bytes held.
#[derive(Debug, PartialEq, Eq)]
pub enum Event<'d> {
    /// A whole message.
    Message(Message),
    /// A ping, to be answered with a pong of the same payload.
    Ping(&'d [u8]),
    /// A pong.
    Pong(&'d [u8]),
    /// The client's Close, with its code and reason if it gave any. What
    /// follows it is discarded.
    Close(Option<ClosePayload>),
}

/// Why a client's bytes were refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Violation {
    /// A reserved bit is set; no extension is ever negotiated that would
    /// give it a meaning.
    ReservedBits,
    /// An opcode that RFC 6455 reserves.
    ReservedOpcode(u8),
    /// A frame that is not masked.
    Unmasked,
    /// A fragmented control frame.
    FragmentedControl,
    /// A control frame of more than [`CONTROL_MAX`] bytes.
    LongControl,
    /// A length not in its shortest form, or with its highest bit set.
    BadLength,
    /// A continuation with no message in progress.
    NothingToContinue,
    /// A new message inside another.
    UnfinishedMessage,
    /// A Close whose payload is one byte, or whose code may not be sent.
    BadClose,
    /// Text, or the reason of a Close, that is not UTF-8.
    InvalidUtf8,
    /// A message over the limit.
    TooLarge,
}

impl Violation {
    /// The cause the connection closes with: 1007 for bad UTF-8, 1009 for a
    /// message too large, 1002 for everything else.
    pub const fn cause(self) -> CloseCause {
        match self {
            Violation::InvalidUtf8 => CloseCause::Invalid,
            Violation::TooLarge => CloseCause::TooLarge,
            _ => CloseCause::Protocol,
        }
    }
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Violation::ReservedBits => "a reserved bit is set",
            Violation::ReservedOpcode(op) => return write!(f, "opcode {op:#x} is reserved"),
            Violation::Unmasked => "a client's frame is not masked",
            Violation::FragmentedControl => "a control frame is fragmented",
            Violation::LongControl => "a control frame holds more than 125 bytes",
            Violation::BadLength => "a frame's length is not in its shortest form",
            Violation::NothingToContinue => "a continuation without a message",
            Violation::UnfinishedMessage => "a message inside another",
            Violation::BadClose => "a close frame's code is not valid",
            Violation::InvalidUtf8 => "text is not valid UTF-8",
            Violation::TooLarge => "a message is too large",
        })
    }
}

impl std::error::Error for Violation {}

/// A frame whose header has been read.
#[derive(Clone, Copy, Debug)]
struct Frame {
    opcode: u8,
    fin: bool,
    /// Payload bytes still to come.
    left: u64,
    /// The mask, turned so that it applies to the next byte.
    mask: [u8; 4],
}

/// The message in progress.
#[derive(Debug)]
struct Partial {
    text: bool,
    payload: Vec<u8>,
    /// How much of `payload` is known to be UTF-8.
    valid: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    /// Messages are kept.
    Keep,
    /// Messages are skipped; control frames are still given.
    Skip,
    /// The client's Close was read: the rest means nothing.
    Closed,
    /// The framing is broken: where the next frame begins is unknown.
    Broken(Violation),
}

/// What one step of the decoder found, before the payload of a control
/// frame is borrowed.
enum Found {
    Message(Message),
    Ping,
    Pong,
    Close(Option<ClosePayload>),
}

/// The decoder of a client's frames. See the module's documentation.
#[derive(Debug)]
pub struct Decoder {
    max: usize,
    state: State,
    head: [u8; HEAD_MAX],
    head_len: u8,
    frame: Option<Frame>,
    message: Option<Partial>,
    control: [u8; CONTROL_MAX],
    control_len: u8,
}

impl Decoder {
    /// A decoder for messages of at most `max` bytes, all fragments counted
    /// together. Control frames do not count.
    pub fn new(max: usize) -> Decoder {
        Decoder {
            max,
            state: State::Keep,
            head: [0; HEAD_MAX],
            head_len: 0,
            frame: None,
            message: None,
            control: [0; CONTROL_MAX],
            control_len: 0,
        }
    }

    /// Reads from the front of `input`, moving it past what was read, up to
    /// the next event; `None` once all of it is read.
    ///
    /// After [`Violation::TooLarge`] and [`Violation::InvalidUtf8`] the
    /// framing still holds: the decoder goes on as if [`Decoder::skip`] had
    /// been called, so that the client's Close can still be found. A Close
    /// that is not valid is still the client's last frame, and what follows
    /// it is discarded. After any other violation the decoder is broken:
    /// every later call fails the same way and reads nothing.
    pub fn decode(&mut self, input: &mut &[u8]) -> Result<Option<Event<'_>>, Violation> {
        let found = self.step(input)?;
        let control = &self.control[..usize::from(self.control_len)];
        Ok(found.map(|found| match found {
            Found::Message(m) => Event::Message(m),
            Found::Ping => Event::Ping(control),
            Found::Pong => Event::Pong(control),
            Found::Close(payload) => Event::Close(payload),
        }))
    }

    /// From now on messages are read past, whatever their size and content,
    /// and neither stored nor given: for a connection that is closing and
    /// waits for the client's Close. Frees the message in progress.
    pub fn skip(&mut self) {
        if self.state == State::Keep {
            self.state = State::Skip;
        }
        if let Some(m) = &mut self.message {
            m.payload = Vec::new();
            m.valid = 0;
        }
    }

    /// Whether the framing is broken, so that nothing more can be read.
    pub fn is_broken(&self) -> bool {
        matches!(self.state, State::Broken(_))
    }

    /// Whether the client's Close was read, valid or not.
    pub fn is_closed(&self) -> bool {
        self.state == State::Closed
    }

    /// The bytes held for the message in progress (its buffer's capacity).
    pub fn held(&self) -> usize {
        self.message.as_ref().map_or(0, |m| m.payload.capacity())
    }

    fn step(&mut self, input: &mut &[u8]) -> Result<Option<Found>, Violation> {
        loop {
            match self.state {
                State::Keep | State::Skip => {}
                State::Closed => {
                    *input = &[];
                    return Ok(None);
                }
                State::Broken(v) => return Err(v),
            }
            let frame = match self.frame {
                Some(frame) => frame,
                None => match self.header(input) {
                    Ok(Some(frame)) => frame,
                    Ok(None) => return Ok(None),
                    Err(v) => return Err(self.fail(v)),
                },
            };
            match self.payload(frame, input) {
                Ok(true) => {}
                Ok(false) => return Ok(None),
                Err(v) => return Err(self.fail(v)),
            }
            self.frame = None;
            match self.finish(frame) {
                Ok(Some(found)) => return Ok(Some(found)),
                Ok(None) => {}
                Err(v) => return Err(self.fail(v)),
            }
        }
    }

    /// Notes a violation: past it, frames can be followed or they cannot.
    fn fail(&mut self, v: Violation) -> Violation {
        match v {
            // The frame's end is known, so the frames after it can be read.
            Violation::TooLarge => self.skip(),
            Violation::InvalidUtf8 if self.state != State::Closed => self.skip(),
            _ => {
                self.message = None;
                if self.state != State::Closed {
                    self.state = State::Broken(v);
                }
            }
        }
        v
    }

    /// Reads a frame's header, a byte or all of it at a time.
    fn header(&mut self, input: &mut &[u8]) -> Result<Option<Frame>, Violation> {
        let had = usize::from(self.head_len);
        let n = input.len().min(HEAD_MAX - had);
        self.head[had..had + n].copy_from_slice(&input[..n]);
        let Some((frame, len)) = self.parse(had + n)? else {
            // Fewer bytes than the longest header: all of them were taken.
            *input = &input[n..];
            self.head_len = (had + n) as u8;
            return Ok(None);
        };
        *input = &input[len - had..];
        self.head_len = 0;
        self.control_len = 0;
        self.frame = Some(frame);
        Ok(Some(frame))
    }

    /// The header in the first `have` bytes of `head`, and its length;
    /// `None` when more bytes are needed. Fails as soon as the bytes there
    /// are cannot begin a frame that is allowed here.
    fn parse(&self, have: usize) -> Result<Option<(Frame, usize)>, Violation> {
        let head = &self.head[..have];
        let Some(&first) = head.first() else {
            return Ok(None);
        };
        if first & RESERVED != 0 {
            return Err(Violation::ReservedBits);
        }
        let fin = first & FIN != 0;
        let opcode = first & 0x0f;
        let control = match opcode {
            CONTINUATION if self.message.is_none() => return Err(Violation::NothingToContinue),
            TEXT | BINARY if self.message.is_some() => return Err(Violation::UnfinishedMessage),
            CONTINUATION | TEXT | BINARY => false,
            CLOSE | PING | PONG if !fin => return Err(Violation::FragmentedControl),
            CLOSE | PING | PONG => true,
            other => return Err(Violation::ReservedOpcode(other)),
        };
        let Some(&second) = head.get(1) else {
            return Ok(None);
        };
        if second & MASKED == 0 {
            return Err(Violation::Unmasked);
        }
        let short = second & !MASKED;
        if control && usize::from(short) > CONTROL_MAX {
            return Err(Violation::LongControl);
        }
        let (length, at) = match short {
            126 => match head.get(2..4) {
                None => return Ok(None),
                Some(b) => {
                    let n = u64::from(u16::from_be_bytes([b[0], b[1]]));
                    if n < 126 {
                        return Err(Violation::BadLength);
                    }
                    (n, 4)
                }
            },
            127 => match head.get(2..10).and_then(|b| b.try_into().ok()) {
                None => return Ok(None),
                Some(b) => {
                    let n = u64::from_be_bytes(b);
                    if n <= u64::from(u16::MAX) || n >> 63 != 0 {
                        return Err(Violation::BadLength);
                    }
                    (n, 10)
                }
            },
            n => (u64::from(n), 2),
        };
        // The limit, before the mask and any of the payload. No sum can
        // overflow: the message so far is within `max`.
        if !control && self.state == State::Keep {
            let so_far = self.message.as_ref().map_or(0, |m| m.payload.len());
            if length > (self.max - so_far) as u64 {
                return Err(Violation::TooLarge);
            }
        }
        let Some(mask) = head.get(at..at + 4).and_then(|m| m.try_into().ok()) else {
            return Ok(None);
        };
        let frame = Frame {
            opcode,
            fin,
            left: length,
            mask,
        };
        Ok(Some((frame, at + 4)))
    }

    /// Reads payload; whether the frame's is complete.
    fn payload(&mut self, frame: Frame, input: &mut &[u8]) -> Result<bool, Violation> {
        // At most what is there, so the cast cannot cut anything off.
        let n = frame.left.min(input.len() as u64) as usize;
        let (bytes, rest) = input.split_at(n);
        *input = rest;
        let mut mask = frame.mask;
        mask.rotate_left(n % 4);
        let left = frame.left - n as u64;
        self.frame = Some(Frame {
            left,
            mask,
            ..frame
        });
        if frame.opcode >= CLOSE {
            let at = usize::from(self.control_len);
            let slot = &mut self.control[at..at + n];
            slot.copy_from_slice(bytes);
            unmask(slot, frame.mask);
            self.control_len += n as u8;
        } else {
            let message = self.message.get_or_insert_with(|| Partial {
                text: frame.opcode == TEXT,
                payload: Vec::new(),
                valid: 0,
            });
            if self.state == State::Keep {
                message.append(bytes, frame, self.max)?;
            }
        }
        Ok(left == 0)
    }

    /// What a frame whose payload is complete amounts to.
    fn finish(&mut self, frame: Frame) -> Result<Option<Found>, Violation> {
        match frame.opcode {
            PING => Ok(Some(Found::Ping)),
            PONG => Ok(Some(Found::Pong)),
            CLOSE => {
                self.state = State::Closed;
                self.message = None;
                let payload = &self.control[..usize::from(self.control_len)];
                Ok(Some(Found::Close(close_payload(payload)?)))
            }
            _ if !frame.fin => Ok(None),
            _ => {
                let Some(message) = self.message.take() else {
                    return Ok(None);
                };
                if self.state != State::Keep {
                    return Ok(None);
                }
                message.finish().map(|m| Some(Found::Message(m)))
            }
        }
    }
}

impl Partial {
    /// Joins a piece of `frame`'s payload to the message, and checks it.
    fn append(&mut self, masked: &[u8], frame: Frame, max: usize) -> Result<(), Violation> {
        let had = self.payload.len();
        let need = had + masked.len();
        if need > self.payload.capacity() {
            // Twice what has arrived, and no more than can still come.
            let most = if frame.fin {
                had + frame.left as usize
            } else {
                max
            };
            let room = need.saturating_mul(2).max(SMALL).min(most);
            self.payload.reserve_exact(room - had);
        }
        self.payload.extend_from_slice(masked);
        unmask(&mut self.payload[had..], frame.mask);
        if self.text {
            // Checked bytes are not looked at again: `valid` stops short of
            // the end only by the first bytes of a character.
            match std::str::from_utf8(&self.payload[self.valid..]) {
                Ok(_) => self.valid = need,
                Err(e) if e.error_len().is_some() => return Err(Violation::InvalidUtf8),
                Err(e) => self.valid += e.valid_up_to(),
            }
        }
        Ok(())
    }

    fn finish(self) -> Result<Message, Violation> {
        if self.text && self.valid != self.payload.len() {
            return Err(Violation::InvalidUtf8);
        }
        // Cut to size: a message may be kept for long.
        let bytes = Bytes::from(self.payload.into_boxed_slice());
        Ok(if self.text {
            Message::Text(Text::checked(bytes))
        } else {
            Message::Binary(bytes)
        })
    }
}

/// The payload of a Close: nothing, or a code and a reason (RFC 6455
/// §5.5.1).
fn close_payload(payload: &[u8]) -> Result<Option<ClosePayload>, Violation> {
    let Some((code, reason)) = payload.split_first_chunk::<2>() else {
        return if payload.is_empty() {
            Ok(None)
        } else {
            Err(Violation::BadClose)
        };
    };
    let code = CloseCode::new(u16::from_be_bytes(*code)).map_err(|_| Violation::BadClose)?;
    let reason = std::str::from_utf8(reason).map_err(|_| Violation::InvalidUtf8)?;
    Ok(Some(ClosePayload {
        code,
        reason: reason.to_owned(),
    }))
}

/// Applies `mask` (or takes it away: it is the same), its first byte to the
/// first of `bytes`.
fn unmask(bytes: &mut [u8], mask: [u8; 4]) {
    let [a, b, c, d] = mask;
    let wide = u64::from_ne_bytes([a, b, c, d, a, b, c, d]);
    let (words, rest) = bytes.as_chunks_mut::<8>();
    for word in words {
        *word = (u64::from_ne_bytes(*word) ^ wide).to_ne_bytes();
    }
    for (byte, m) in rest.iter_mut().zip(mask.into_iter().cycle()) {
        *byte ^= m;
    }
}

/// The part of a message a frame carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Part {
    /// All of it.
    Whole,
    /// The first bytes; more follow in other frames.
    First,
    /// Neither the first bytes nor the last.
    Middle,
    /// The last bytes.
    Last,
}

/// Writes a server's data frame, unmasked as RFC 6455 §5.1 has it.
pub(super) fn encode_data(text: bool, part: Part, payload: &[u8], out: &mut BytesMut) {
    let opcode = match part {
        Part::Middle | Part::Last => CONTINUATION,
        Part::Whole | Part::First if text => TEXT,
        Part::Whole | Part::First => BINARY,
    };
    let fin = match part {
        Part::Whole | Part::Last => FIN,
        Part::First | Part::Middle => 0,
    };
    out.reserve(HEAD_MAX + payload.len());
    out.put_u8(fin | opcode);
    // The shortest of the three forms (RFC 6455 §5.2).
    match payload.len() {
        n if n < 126 => out.put_u8(n as u8),
        n if n <= usize::from(u16::MAX) => {
            out.put_u8(126);
            out.put_u16(n as u16);
        }
        n => {
            out.put_u8(127);
            out.put_u64(n as u64);
        }
    }
    out.put_slice(payload);
}

/// Writes `message` as one frame of a server.
pub fn encode_message(message: &Message, out: &mut BytesMut) {
    let text = matches!(message, Message::Text(_));
    encode_data(text, Part::Whole, message.as_bytes(), out);
}

fn encode_control(opcode: u8, payload: &[u8], out: &mut BytesMut) {
    assert!(
        payload.len() <= CONTROL_MAX,
        "a control frame holds at most {CONTROL_MAX} bytes"
    );
    out.reserve(2 + payload.len());
    out.put_u8(FIN | opcode);
    out.put_u8(payload.len() as u8);
    out.put_slice(payload);
}

/// Writes a server's ping. It is empty: a client's pong is not told from
/// another (`ws` counts any bytes as an answer), so there is nothing to put
/// in it.
pub fn encode_ping(out: &mut BytesMut) {
    encode_control(PING, &[], out);
}

/// Writes a server's pong, with the payload of the ping it answers.
///
/// # Panics
///
/// If `payload` holds more than [`CONTROL_MAX`] bytes, which no
/// [`Event::Ping`] does.
pub fn encode_pong(payload: &[u8], out: &mut BytesMut) {
    encode_control(PONG, payload, out);
}

/// Writes a server's Close, empty without a payload.
///
/// # Panics
///
/// If the reason holds more than [`REASON_MAX`](super::REASON_MAX) bytes,
/// which neither a [`Close`](super::Close)'s nor one that was read does.
pub fn encode_close(payload: Option<&ClosePayload>, out: &mut BytesMut) {
    let mut bytes = [0; CONTROL_MAX];
    let len = payload.map_or(0, |p| {
        assert!(p.reason.len() <= CONTROL_MAX - 2, "the reason is too long");
        bytes[..2].copy_from_slice(&p.code.get().to_be_bytes());
        bytes[2..2 + p.reason.len()].copy_from_slice(p.reason.as_bytes());
        2 + p.reason.len()
    });
    encode_control(CLOSE, &bytes[..len], out);
}
