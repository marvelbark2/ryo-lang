//! `ryo.toml` parsed into a tree whose keys and values keep their byte
//! ranges, so that every diagnostic can point at what it is about.
//!
//! **How the spans are obtained.** The `toml` crate (0.8) parses with
//! `toml_edit` and hands spans to a deserializer through the protocol of
//! `serde_spanned`: a request for a struct with a reserved name and three
//! reserved fields is answered with a map holding the start, the end and the
//! value. `toml::Spanned<T>` cannot be used directly here, because a table
//! that the source never writes (the `app` of a dotted key `app.origin`, the
//! `server` of a header `[server.headers]`) has no span, and for such a value
//! the deserializer answers the request with the plain table, which
//! `Spanned<T>` rejects. So this module speaks the protocol itself and takes
//! either answer: a value with a span, or a plain value without one.
//!
//! The reserved names below are those of `serde_spanned` 0.6 (the version
//! the lock file pins under `toml` 0.8). They are that crate's unstable
//! interface; the unit test `spans_arrive` fails if they stop working, rather
//! than letting every diagnostic silently lose its position.
//!
//! Cost: one pass of the `toml` parser, then one allocation per key and value.
//! A table keeps its entries in a `Vec`, in the parser's order; the reader
//! looks keys up by a linear scan, which for the handful of keys a section of
//! `ryo.toml` holds is faster than a map.

use ryo_base::TextRange;
use serde::de::{self, DeserializeSeed, Deserializer, IgnoredAny, MapAccess, SeqAccess, Visitor};
use std::fmt;
use std::ops::Range;

/// `serde_spanned::__unstable::NAME`.
const SPANNED_NAME: &str = "$__serde_spanned_private_Spanned";
/// `serde_spanned::__unstable::START_FIELD`.
const START_FIELD: &str = "$__serde_spanned_private_start";
/// `serde_spanned::__unstable::END_FIELD`.
const END_FIELD: &str = "$__serde_spanned_private_end";
/// `serde_spanned::__unstable::VALUE_FIELD`.
const VALUE_FIELD: &str = "$__serde_spanned_private_value";
/// The fields of the protocol, in the order `serde_spanned` asks for them.
const SPANNED_FIELDS: &[&str] = &[START_FIELD, END_FIELD, VALUE_FIELD];
/// `toml_datetime::__unstable::FIELD`: a datetime arrives as a map with this
/// one key.
const DATETIME_FIELD: &str = "$__toml_private_datetime";

/// A TOML value with the range it occupies in the text, when it has one.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Node {
    pub(super) kind: Kind,
    /// The value's range: a string with its quotes, a table with its header
    /// or braces. `None` for a table the source never writes.
    pub(super) span: Option<TextRange>,
}

/// What a [`Node`] holds. Floats and datetimes are never valid in
/// `ryo.toml`, so only their presence is kept.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Kind {
    String(String),
    Integer(i64),
    Float,
    Boolean(bool),
    Datetime,
    Array(Vec<Node>),
    Table(Vec<Entry>),
}

impl Kind {
    /// The TOML type, as a diagnostic names it.
    pub(super) fn describe(&self) -> &'static str {
        match self {
            Kind::String(_) => "a string",
            Kind::Integer(_) => "an integer",
            Kind::Float => "a float",
            Kind::Boolean(_) => "a boolean",
            Kind::Datetime => "a date or time",
            Kind::Array(_) => "an array",
            Kind::Table(_) => "a table",
        }
    }
}

/// One key of a table and its value.
#[derive(Debug, Clone, PartialEq)]
pub(super) struct Entry {
    pub(super) key: String,
    /// The key's range in the text (one segment of a dotted key).
    pub(super) key_span: Option<TextRange>,
    pub(super) value: Node,
}

/// A text that is not TOML, with the parser's message and position.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ParseError {
    pub(super) message: String,
    pub(super) span: Option<TextRange>,
}

/// Parses `text` and returns the entries of its root table.
pub(super) fn parse(text: &str) -> Result<Vec<Entry>, ParseError> {
    let deserializer = toml::de::Deserializer::new(text);
    match deserializer.deserialize_any(KindVisitor) {
        Ok(Kind::Table(entries)) => Ok(entries),
        // The root of a TOML document is always a table.
        Ok(other) => Err(ParseError {
            message: format!("the document is {}, not a table", other.describe()),
            span: None,
        }),
        Err(e) => Err(ParseError {
            message: e.message().trim().to_owned(),
            span: e.span().and_then(|r| clamp(&r, text.len())),
        }),
    }
}

/// A range of the text as a [`TextRange`], clamped to the text; `None` if
/// it does not fit in `u32` (the source database never holds such a text).
fn clamp(range: &Range<usize>, len: usize) -> Option<TextRange> {
    let end = range.end.min(len);
    let start = range.start.min(end);
    Some(TextRange::new(
        u32::try_from(start).ok()?,
        u32::try_from(end).ok()?,
    ))
}

fn to_range(start: usize, end: usize) -> Option<TextRange> {
    if start > end {
        return None;
    }
    Some(TextRange::new(
        u32::try_from(start).ok()?,
        u32::try_from(end).ok()?,
    ))
}

/// Deserializes one value, asking for its span.
struct NodeSeed;

impl<'de> DeserializeSeed<'de> for NodeSeed {
    type Value = Node;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Node, D::Error> {
        deserializer.deserialize_struct(SPANNED_NAME, SPANNED_FIELDS, NodeVisitor)
    }
}

/// Takes either the span protocol's map or a plain value.
struct NodeVisitor;

impl<'de> Visitor<'de> for NodeVisitor {
    type Value = Node;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a TOML value")
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Node, E> {
        KindVisitor.visit_str(v).map(unspanned)
    }

    fn visit_string<E: de::Error>(self, v: String) -> Result<Node, E> {
        KindVisitor.visit_string(v).map(unspanned)
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Node, E> {
        KindVisitor.visit_i64(v).map(unspanned)
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Node, E> {
        KindVisitor.visit_u64(v).map(unspanned)
    }

    fn visit_f64<E: de::Error>(self, v: f64) -> Result<Node, E> {
        KindVisitor.visit_f64(v).map(unspanned)
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Node, E> {
        KindVisitor.visit_bool(v).map(unspanned)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Node, A::Error> {
        KindVisitor.visit_seq(seq).map(unspanned)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Node, A::Error> {
        let Some(first) = map.next_key_seed(KeySeed)? else {
            return Ok(unspanned(Kind::Table(Vec::new())));
        };
        if first.span.is_none() && first.name == START_FIELD {
            let start: usize = map.next_value()?;
            expect_field(&mut map, END_FIELD)?;
            let end: usize = map.next_value()?;
            expect_field(&mut map, VALUE_FIELD)?;
            let kind = map.next_value_seed(KindSeed)?;
            return Ok(Node {
                kind,
                span: to_range(start, end),
            });
        }
        table_after_first_key(first, map).map(unspanned)
    }
}

fn unspanned(kind: Kind) -> Node {
    Node { kind, span: None }
}

fn expect_field<'de, A: MapAccess<'de>>(map: &mut A, field: &'static str) -> Result<(), A::Error> {
    match map.next_key_seed(KeySeed)? {
        Some(key) if key.span.is_none() && key.name == field => Ok(()),
        _ => Err(de::Error::custom(format_args!(
            "the span protocol did not give the field {field}"
        ))),
    }
}

/// Reads the rest of a map whose first key has been read: a datetime if the
/// key is the datetime marker, otherwise a table.
fn table_after_first_key<'de, A: MapAccess<'de>>(first: Key, mut map: A) -> Result<Kind, A::Error> {
    if first.span.is_none() && first.name == DATETIME_FIELD {
        map.next_value::<IgnoredAny>()?;
        return Ok(Kind::Datetime);
    }
    let mut entries = Vec::new();
    let mut key = Some(first);
    while let Some(k) = key {
        let value = map.next_value_seed(NodeSeed)?;
        entries.push(Entry {
            key: k.name,
            key_span: k.span,
            value,
        });
        key = map.next_key_seed(KeySeed)?;
    }
    Ok(Kind::Table(entries))
}

/// Deserializes a value without asking for its span (the inside of the span
/// protocol's map).
struct KindSeed;

impl<'de> DeserializeSeed<'de> for KindSeed {
    type Value = Kind;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Kind, D::Error> {
        deserializer.deserialize_any(KindVisitor)
    }
}

struct KindVisitor;

impl<'de> Visitor<'de> for KindVisitor {
    type Value = Kind;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a TOML value")
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Kind, E> {
        Ok(Kind::String(v.to_owned()))
    }

    fn visit_string<E: de::Error>(self, v: String) -> Result<Kind, E> {
        Ok(Kind::String(v))
    }

    fn visit_i64<E: de::Error>(self, v: i64) -> Result<Kind, E> {
        Ok(Kind::Integer(v))
    }

    fn visit_u64<E: de::Error>(self, v: u64) -> Result<Kind, E> {
        // TOML integers are 64-bit signed; the parser never produces more.
        i64::try_from(v)
            .map(Kind::Integer)
            .map_err(|_| E::custom("integer out of the range of TOML"))
    }

    fn visit_f64<E: de::Error>(self, _v: f64) -> Result<Kind, E> {
        Ok(Kind::Float)
    }

    fn visit_bool<E: de::Error>(self, v: bool) -> Result<Kind, E> {
        Ok(Kind::Boolean(v))
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Kind, A::Error> {
        let mut items = Vec::with_capacity(seq.size_hint().unwrap_or(0));
        while let Some(item) = seq.next_element_seed(NodeSeed)? {
            items.push(item);
        }
        Ok(Kind::Array(items))
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Kind, A::Error> {
        match map.next_key_seed(KeySeed)? {
            None => Ok(Kind::Table(Vec::new())),
            Some(first) => table_after_first_key(first, map),
        }
    }
}

/// A key with its range, when the parser gives one.
struct Key {
    name: String,
    span: Option<TextRange>,
}

/// Deserializes a key, asking for its span.
struct KeySeed;

impl<'de> DeserializeSeed<'de> for KeySeed {
    type Value = Key;

    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Key, D::Error> {
        deserializer.deserialize_struct(SPANNED_NAME, SPANNED_FIELDS, KeyVisitor)
    }
}

struct KeyVisitor;

impl<'de> Visitor<'de> for KeyVisitor {
    type Value = Key;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a TOML key")
    }

    fn visit_str<E: de::Error>(self, v: &str) -> Result<Key, E> {
        Ok(Key {
            name: v.to_owned(),
            span: None,
        })
    }

    fn visit_string<E: de::Error>(self, v: String) -> Result<Key, E> {
        Ok(Key {
            name: v,
            span: None,
        })
    }

    fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Key, A::Error> {
        let (mut start, mut end, mut name) = (None, None, None);
        while let Some(field) = map.next_key::<String>()? {
            match field.as_str() {
                START_FIELD => start = Some(map.next_value::<usize>()?),
                END_FIELD => end = Some(map.next_value::<usize>()?),
                VALUE_FIELD => name = Some(map.next_value::<String>()?),
                other => {
                    return Err(de::Error::custom(format_args!(
                        "unexpected field {other} in a key"
                    )));
                }
            }
        }
        let name = name.ok_or_else(|| de::Error::custom("a key without its text"))?;
        let span = match (start, end) {
            (Some(s), Some(e)) => to_range(s, e),
            _ => None,
        };
        Ok(Key { name, span })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_of(text: &str, span: Option<TextRange>) -> &str {
        let span = span.expect("a span");
        &text[span.start() as usize..span.end() as usize]
    }

    fn entry<'e>(entries: &'e [Entry], key: &str) -> &'e Entry {
        entries
            .iter()
            .find(|e| e.key == key)
            .unwrap_or_else(|| panic!("no key {key}"))
    }

    fn table(node: &Node) -> &[Entry] {
        match &node.kind {
            Kind::Table(entries) => entries,
            other => panic!("not a table: {other:?}"),
        }
    }

    /// Guards the use of `serde_spanned`'s reserved names: if `toml` stops
    /// honouring them, keys and values lose their spans and this fails.
    #[test]
    fn spans_arrive() {
        let text = "[package]\nname = \"lantern\"\nedition = \"1\"\n";
        let root = parse(text).unwrap();
        let package = entry(&root, "package");
        assert_eq!(text_of(text, package.key_span), "package");
        // A header table's span runs from its header to its last value.
        assert_eq!(text_of(text, package.value.span), text.trim_end());
        let name = entry(table(&package.value), "name");
        assert_eq!(text_of(text, name.key_span), "name");
        assert_eq!(text_of(text, name.value.span), "\"lantern\"");
        assert_eq!(name.value.kind, Kind::String("lantern".into()));
    }

    #[test]
    fn dotted_keys_make_tables_without_spans() {
        let text = "app.origin = [\"https://a.test\", \"https://b.test\"]\n";
        let root = parse(text).unwrap();
        let app = entry(&root, "app");
        assert_eq!(text_of(text, app.key_span), "app");
        assert_eq!(app.value.span, None);
        let origin = entry(table(&app.value), "origin");
        assert_eq!(text_of(text, origin.key_span), "origin");
        let Kind::Array(items) = &origin.value.kind else {
            panic!("not an array")
        };
        assert_eq!(text_of(text, items[1].span), "\"https://b.test\"");
    }

    #[test]
    fn implicit_parent_of_a_header() {
        let text = "[server.headers]\n\"x-frame-options\" = \"SAMEORIGIN\"\n";
        let root = parse(text).unwrap();
        let server = entry(&root, "server");
        assert_eq!(server.value.span, None);
        let headers = entry(table(&server.value), "headers");
        assert_eq!(text_of(text, headers.key_span), "headers");
        let h = entry(table(&headers.value), "x-frame-options");
        assert_eq!(text_of(text, h.key_span), "\"x-frame-options\"");
        assert_eq!(text_of(text, h.value.span), "\"SAMEORIGIN\"");
    }

    #[test]
    fn inline_tables_arrays_of_tables_and_scalars() {
        let text = "jobs.queues = { default = 10, mail = 2 }\n\
                    [[dependencies.x]]\ngit = \"g\"\n\
                    [other]\nf = 1.5\nb = true\nd = 1979-05-27T07:32:00Z\n";
        let root = parse(text).unwrap();
        let queues = entry(table(&entry(&root, "jobs").value), "queues");
        assert_eq!(
            text_of(text, queues.value.span),
            "{ default = 10, mail = 2 }"
        );
        assert_eq!(
            entry(table(&queues.value), "mail").value.kind,
            Kind::Integer(2)
        );
        let x = entry(table(&entry(&root, "dependencies").value), "x");
        assert!(matches!(&x.value.kind, Kind::Array(items) if items.len() == 1));
        let other = table(&entry(&root, "other").value);
        assert_eq!(entry(other, "f").value.kind, Kind::Float);
        assert_eq!(entry(other, "b").value.kind, Kind::Boolean(true));
        let d = entry(other, "d");
        assert_eq!(d.value.kind, Kind::Datetime);
        assert_eq!(text_of(text, d.value.span), "1979-05-27T07:32:00Z");
    }

    #[test]
    fn empty_document() {
        assert_eq!(parse("").unwrap(), Vec::new());
        assert_eq!(parse("# only a comment\n").unwrap(), Vec::new());
    }

    #[test]
    fn syntax_errors_carry_a_clamped_span() {
        for text in ["name = \"", "[package\n", "a = 1\na = 2\n", "= 3\n"] {
            let e = parse(text).unwrap_err();
            assert!(!e.message.is_empty(), "{text:?}");
            let span = e.span.expect("a span");
            assert!(span.end() as usize <= text.len(), "{text:?}: {span:?}");
        }
    }

    #[test]
    fn clamp_keeps_ranges_inside_the_text() {
        assert_eq!(clamp(&(3..9), 5), Some(TextRange::new(3, 5)));
        assert_eq!(clamp(&(7..9), 5), Some(TextRange::new(5, 5)));
        assert_eq!(to_range(4, 2), None);
    }
}
