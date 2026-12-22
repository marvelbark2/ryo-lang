//! Backend messages, parsed.
//!
//! `postgres-protocol` parses them too, but gives their contents through
//! `fallible-iterator`, which the workspace does not depend on; and it
//! copies each body into a shared buffer, where a view is enough here. No
//! function here panics, whatever the bytes.

use std::borrow::Cow;

use super::wire::WireError;
use crate::api::{Column, DbError, Severity, SqlState, TxStatus, TypeOid};

/// A message of the server in an open session, borrowed from the
/// connection's buffer.
#[derive(Clone, Copy, Debug)]
pub enum Message<'a> {
    /// The answer to a `Parse`.
    ParseComplete,
    /// The answer to a `Bind`.
    BindComplete,
    /// The answer to a `Close`.
    CloseComplete,
    /// The types of a statement's parameters.
    ParameterDescription(ParameterTypes<'a>),
    /// The columns of a result.
    RowDescription(RowDescription<'a>),
    /// The statement returns no rows.
    NoData,
    /// The body of a row, as
    /// [`Rows::push_data_row`](crate::api::Rows::push_data_row) takes it.
    DataRow(&'a [u8]),
    /// A command ended; its tag.
    CommandComplete(&'a str),
    /// A statement of no commands ended.
    EmptyQuery,
    /// A portal reached the row limit of its `Execute`.
    PortalSuspended,
    /// An error.
    Error(ServerFields<'a>),
    /// A notice or warning.
    Notice(ServerFields<'a>),
    /// A notification of a channel this session listens on.
    Notification {
        /// The process of the session that sent it.
        process_id: i32,
        /// The channel.
        channel: &'a str,
        /// The payload.
        payload: &'a str,
    },
    /// A setting of the session changed.
    ParameterStatus {
        /// The setting.
        name: &'a str,
        /// Its value now.
        value: &'a str,
    },
    /// The server answered everything up to a `Sync`.
    Ready(TxStatus),
    /// A statement started a `COPY` to or from the client.
    Copy,
}

impl<'a> Message<'a> {
    pub(super) fn parse(tag: u8, body: &'a [u8]) -> Result<Message<'a>, WireError> {
        let mut reader = Reader { tag, rest: body };
        let message = match tag {
            b'1' => Message::ParseComplete,
            b'2' => Message::BindComplete,
            b'3' => Message::CloseComplete,
            b'n' => Message::NoData,
            b'I' => Message::EmptyQuery,
            b's' => Message::PortalSuspended,
            b't' => {
                let count = usize::from(reader.u16()?);
                Message::ParameterDescription(ParameterTypes(reader.take(4 * count)?))
            }
            b'T' => return Ok(Message::RowDescription(RowDescription::check(body)?)),
            // Checked in full by `Rows::push_data_row`.
            b'D' => return Ok(Message::DataRow(body)),
            b'C' => Message::CommandComplete(reader.text()?),
            b'E' => return Ok(Message::Error(ServerFields::check(tag, body)?)),
            b'N' => return Ok(Message::Notice(ServerFields::check(tag, body)?)),
            b'A' => Message::Notification {
                process_id: reader.i32()?,
                channel: reader.text()?,
                payload: reader.text()?,
            },
            b'S' => Message::ParameterStatus {
                name: reader.text()?,
                value: reader.text()?,
            },
            b'Z' => {
                let [status] = reader.array()?;
                let status = TxStatus::from_ready_for_query(status).ok_or_else(|| {
                    WireError::violation(format!("ReadyForQuery with the status {status:#04x}"))
                })?;
                Message::Ready(status)
            }
            // CopyInResponse, CopyOutResponse, CopyBothResponse, CopyData
            // and CopyDone.
            b'G' | b'H' | b'W' | b'd' | b'c' => return Ok(Message::Copy),
            _ => {
                return Err(WireError::violation(format!(
                    "a message of type `{}` in an open session",
                    char::from(tag).escape_default()
                )));
            }
        };
        reader.end()?;
        Ok(message)
    }
}

/// The parameter types of a statement (the body of a `ParameterDescription`).
#[derive(Clone, Copy, Debug)]
pub struct ParameterTypes<'a>(&'a [u8]);

impl<'a> ParameterTypes<'a> {
    /// The types in order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = TypeOid> + 'a {
        let (oids, _) = self.0.as_chunks::<4>();
        oids.iter().map(|oid| TypeOid(u32::from_be_bytes(*oid)))
    }
}

/// The columns of a result (the body of a `RowDescription`), checked.
#[derive(Clone, Copy, Debug)]
pub struct RowDescription<'a>(&'a [u8]);

impl<'a> RowDescription<'a> {
    fn check(body: &'a [u8]) -> Result<RowDescription<'a>, WireError> {
        let mut reader = Reader {
            tag: b'T',
            rest: body,
        };
        for _ in 0..reader.u16()? {
            column(&mut reader)?;
        }
        reader.end()?;
        Ok(RowDescription(body))
    }

    /// The columns in order.
    pub fn columns(&self) -> Vec<Column> {
        let mut reader = Reader {
            tag: b'T',
            rest: self.0,
        };
        let count = usize::from(reader.u16().unwrap_or(0));
        let mut columns = Vec::with_capacity(count);
        while let Ok(column) = column(&mut reader) {
            columns.push(column.to_column());
        }
        columns
    }
}

/// A field of a `RowDescription`.
struct RawColumn<'a> {
    name: &'a str,
    table: u32,
    number: i16,
    ty: u32,
    modifier: i32,
}

impl RawColumn<'_> {
    fn to_column(&self) -> Column {
        Column::new(self.name, TypeOid(self.ty))
            .with_type_modifier(self.modifier)
            .with_origin(self.table, self.number)
    }
}

fn column<'a>(reader: &mut Reader<'a>) -> Result<RawColumn<'a>, WireError> {
    let name = reader.text()?;
    let table = u32::from_be_bytes(reader.array()?);
    let number = i16::from_be_bytes(reader.array()?);
    let ty = u32::from_be_bytes(reader.array()?);
    // The type's length, which the type decides.
    let [_, _] = reader.array()?;
    let modifier = reader.i32()?;
    // The format: always the binary one that the `Bind` asked for, or, for a
    // statement that is only described, not known yet.
    let [_, _] = reader.array()?;
    Ok(RawColumn {
        name,
        table,
        number,
        ty,
        modifier,
    })
}

/// The fields of an `ErrorResponse` or `NoticeResponse`, checked.
///
/// [`ServerFields::to_error`] is the one place where a [`DbError`] is made
/// from what the server sent. A caller that needs more of it, such as the
/// position in the statement (`P`), reads the field itself.
#[derive(Clone, Copy, Debug)]
pub struct ServerFields<'a>(&'a [u8]);

impl<'a> ServerFields<'a> {
    pub(super) fn check(tag: u8, body: &'a [u8]) -> Result<ServerFields<'a>, WireError> {
        let mut reader = Reader { tag, rest: body };
        loop {
            let [field] = reader.array()?;
            if field == 0 {
                break;
            }
            reader.bytes()?;
        }
        reader.end()?;
        Ok(ServerFields(body))
    }

    /// The field with this code (for example `b'C'`, the SQLSTATE), if the
    /// server sent it. Before a session is open the text may be in the
    /// server's own encoding, so bytes that are not UTF-8 are replaced.
    pub fn get(&self, code: u8) -> Option<Cow<'a, str>> {
        let mut reader = Reader {
            tag: b'E',
            rest: self.0,
        };
        while let Ok([field]) = reader.array()
            && field != 0
        {
            let value = reader.bytes().ok()?;
            if field == code {
                return Some(String::from_utf8_lossy(value));
            }
        }
        None
    }

    /// The error, classified by its code and severity. An error without a
    /// code or a severity breaks the protocol, and nothing can be said about
    /// the session after it: it is a lost connection.
    pub fn to_error(&self) -> DbError {
        let code = self.get(b'C').and_then(|code| SqlState::parse(&code));
        let severity = self
            .get(b'V')
            .or_else(|| self.get(b'S'))
            .and_then(|severity| Severity::parse(&severity));
        let (Some(code), Some(severity)) = (code, severity) else {
            return DbError::connection_lost(
                "protocol violation: an error without a code or a severity",
            );
        };
        let mut error = DbError::server(code, severity, self.get(b'M').unwrap_or_default());
        type Set = fn(DbError, Cow<'_, str>) -> DbError;
        let fields: [(u8, Set); 7] = [
            (b'D', |e, v| e.with_detail(v)),
            (b'H', |e, v| e.with_hint(v)),
            (b's', |e, v| e.with_schema(v)),
            (b't', |e, v| e.with_table(v)),
            (b'c', |e, v| e.with_column(v)),
            (b'd', |e, v| e.with_data_type(v)),
            (b'n', |e, v| e.with_constraint(v)),
        ];
        for (field, set) in fields {
            if let Some(value) = self.get(field) {
                error = set(error, value);
            }
        }
        error
    }
}

/// Reads the parts of a body in order.
pub(super) struct Reader<'a> {
    pub(super) tag: u8,
    pub(super) rest: &'a [u8],
}

impl<'a> Reader<'a> {
    fn malformed(&self) -> WireError {
        WireError::violation(format!(
            "a malformed message of type `{}`",
            char::from(self.tag).escape_default()
        ))
    }

    pub(super) fn array<const N: usize>(&mut self) -> Result<[u8; N], WireError> {
        let (array, rest) = self
            .rest
            .split_first_chunk::<N>()
            .ok_or_else(|| self.malformed())?;
        self.rest = rest;
        Ok(*array)
    }

    pub(super) fn i32(&mut self) -> Result<i32, WireError> {
        self.array().map(i32::from_be_bytes)
    }

    fn u16(&mut self) -> Result<u16, WireError> {
        self.array().map(u16::from_be_bytes)
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], WireError> {
        let (bytes, rest) = self
            .rest
            .split_at_checked(len)
            .ok_or_else(|| self.malformed())?;
        self.rest = rest;
        Ok(bytes)
    }

    /// The bytes up to the next NUL, which is passed over.
    pub(super) fn bytes(&mut self) -> Result<&'a [u8], WireError> {
        let end = self
            .rest
            .iter()
            .position(|byte| *byte == 0)
            .ok_or_else(|| self.malformed())?;
        let bytes = self.take(end)?;
        self.rest = &self.rest[1..];
        Ok(bytes)
    }

    fn text(&mut self) -> Result<&'a str, WireError> {
        let bytes = self.bytes()?;
        std::str::from_utf8(bytes).map_err(|_| self.malformed())
    }

    pub(super) fn end(&self) -> Result<(), WireError> {
        if self.rest.is_empty() {
            Ok(())
        } else {
            Err(self.malformed())
        }
    }
}

#[cfg(test)]
mod tests {
    use proptest::prelude::*;

    use super::*;

    /// Goes through all that a message gives.
    fn read_all(message: &Message<'_>) {
        match message {
            Message::RowDescription(description) => {
                let announced = u16::from_be_bytes([description.0[0], description.0[1]]);
                assert_eq!(description.columns().len(), usize::from(announced));
            }
            Message::ParameterDescription(types) => {
                assert_eq!(types.iter().count(), types.iter().len())
            }
            Message::Error(fields) | Message::Notice(fields) => {
                let _ = fields.to_error();
                (0..=u8::MAX).for_each(|code| drop(fields.get(code)));
            }
            _ => {}
        }
        let _ = format!("{message:?}");
    }

    /// One body of each kind that has parts.
    const BODIES: [(u8, &[u8]); 8] = [
        (b't', b"\0\x02\0\0\0\x14\0\0\0\x19"),
        (
            b'T',
            b"\0\x01name\0\0\0\0\0\0\0\0\0\0\x14\0\x08\xFF\xFF\xFF\xFF\0\x01",
        ),
        (b'C', b"SELECT 1\0"),
        (b'E', b"SERROR\0VERROR\0C22000\0Mwords\0Dmore\0P7\0\0"),
        (b'N', b"SNOTICE\0C00000\0Mwords\0\0"),
        (b'A', b"\0\0\0\x07channel\0payload\0"),
        (b'S', b"TimeZone\0UTC\0"),
        (b'Z', b"I"),
    ];

    #[test]
    fn every_kind_of_message_is_read() {
        for (tag, body) in BODIES {
            read_all(&Message::parse(tag, body).unwrap());
            // Nothing is missing at the end, and nothing is left over.
            for cut in 0..body.len() {
                assert!(
                    Message::parse(tag, &body[..cut]).is_err(),
                    "{tag} cut at {cut}"
                );
            }
            let longer = [body, b"\0"].concat();
            assert!(Message::parse(tag, &longer).is_err(), "{tag}");
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(4_000))]

        /// No bytes make the parser panic, nor what it gives.
        #[test]
        fn no_bytes_make_a_message_panic(
            tag: u8,
            body in proptest::collection::vec(any::<u8>(), 0..80),
        ) {
            if let Ok(message) = Message::parse(tag, &body) {
                read_all(&message);
            }
        }

        /// Damaged messages get further into the parser.
        #[test]
        fn no_damage_makes_a_message_panic(
            kind in 0..BODIES.len(),
            damage in proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 1..4),
        ) {
            let (tag, body) = BODIES[kind];
            let mut body = body.to_vec();
            for (at, byte) in damage {
                let at = at.index(body.len());
                body[at] = byte;
            }
            if let Ok(message) = Message::parse(tag, &body) {
                read_all(&message);
            }
        }
    }
}
