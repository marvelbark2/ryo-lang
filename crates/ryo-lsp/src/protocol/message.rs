//! What a body says: which message it is, and as much of its params as the
//! server needs.
//!
//! A body is gone through several times, each time for one thing: whether it
//! is JSON at all, which members it has, and then for each member that counts.
//! So a mistake in one does not hide the others, and a request whose params do
//! not fit still gets its answer. Going through costs little, for nothing is
//! built of what is passed over, and `serde_json` passes over a value of any
//! depth without recursion. What it builds it follows 128 levels deep; no
//! message comes near that.
//!
//! Rejected: *reading a body into a [`serde_json::Value`]*. 32 MiB of `{}` are
//! gigabytes then. *Enums that try one shape after the other* (`untagged`) make
//! the same of it, and a mistake deep inside becomes "no variant fits".
//! *Counting a string that holds half a surrogate pair*, as an editor in
//! JavaScript can send it: no text of this program can hold that, so the
//! params do not fit.
//!
//! What goes out is put together from JSON that is text already, so that an
//! answer of a mebibyte is not built twice.

use super::uri;
use ryo_base::Encoding;
use serde::de::value::MapAccessDeserializer;
use serde::de::{DeserializeSeed, Deserializer, Error, IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Serialize, Serializer};
use std::fmt;
use std::marker::PhantomData;

/// The codes of errors.
pub(crate) mod code {
    /// A body is no JSON.
    pub(crate) const NO_JSON: i32 = -32700;
    /// A message that is none, or that does not belong here.
    pub(crate) const INVALID: i32 = -32600;
    /// A request that this server does not know.
    pub(crate) const UNKNOWN: i32 = -32601;
    /// Params that do not fit.
    pub(crate) const UNFIT: i32 = -32602;
    /// The server has made a mistake.
    pub(crate) const INTERNAL: i32 = -32603;
    /// A request before `initialize`.
    pub(crate) const TOO_EARLY: i32 = -32002;
    /// A request that was cancelled.
    pub(crate) const CANCELLED: i32 = -32800;
}

/// What the answer to a request is found by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Id {
    Number(i128),
    Text(String),
}

impl Serialize for Id {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Id::Number(number) => serializer.serialize_i128(*number),
            Id::Text(text) => serializer.serialize_str(text),
        }
    }
}

impl<'de> Deserialize<'de> for Id {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Id, D::Error> {
        struct Ids;
        impl Visitor<'_> for Ids {
            type Value = Id;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a string or an integer")
            }
            fn visit_i64<E: Error>(self, number: i64) -> Result<Id, E> {
                Ok(Id::Number(number.into()))
            }
            fn visit_u64<E: Error>(self, number: u64) -> Result<Id, E> {
                Ok(Id::Number(number.into()))
            }
            fn visit_str<E: Error>(self, text: &str) -> Result<Id, E> {
                Ok(Id::Text(text.to_owned()))
            }
        }
        deserializer.deserialize_any(Ids)
    }
}

/// Something that the client sends.
#[derive(Debug, PartialEq)]
pub(crate) enum Message {
    /// It wants an answer.
    Request(Id, Request),
    /// It wants none.
    Notification(Notification),
    /// It is an answer itself, to the request with this id.
    Response(Option<Id>),
    /// It is no message. This is the error to answer with.
    Fault(Option<Id>, i32, String),
}

/// What is asked for.
#[derive(Debug, PartialEq)]
pub(crate) enum Request {
    /// The `Err` says why its params do not fit. When it comes a second time
    /// they do not matter.
    Initialize(Result<Client, String>),
    Shutdown,
    /// The symbols of the document with this URI.
    Symbols(String),
    /// Its folds.
    Folds(String),
    /// Its layout.
    Layout(String),
    /// Something with params that do not fit, and why they do not.
    Unfit(String),
    /// The name of something that the server does not know.
    Unknown(String),
}

/// What there is to know.
#[derive(Debug, PartialEq)]
pub(crate) enum Notification {
    Initialized,
    Exit,
    /// The request with this id needs no result.
    Cancel(Id),
    Open {
        uri: String,
        version: i64,
        text: String,
    },
    /// A document has another text, or only another version.
    Change {
        uri: String,
        version: i64,
        text: Option<String>,
    },
    Save(String),
    Close(String),
    /// The files with these URIs were written or removed.
    Watched(Vec<String>),
    /// Something with params that do not fit, and why they do not.
    Unfit(String),
    /// Something that the server does not know.
    Unknown,
}

/// What `initialize` says about the client, as far as it matters.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Client {
    /// The unit of its columns.
    pub(crate) encoding: Encoding,
    /// Whether it takes symbols with children.
    pub(crate) children: bool,
    /// Whether it takes places that a diagnostic is related to.
    pub(crate) related: bool,
    /// Whether it can be asked to watch files.
    pub(crate) watches: bool,
    /// Whether it then takes a directory together with a pattern.
    pub(crate) watches_directories: bool,
    /// The URIs of its workspace folders.
    pub(crate) folders: Vec<String>,
}

/// Reads a body.
pub(crate) fn read(body: &[u8]) -> Message {
    let no_json = |why: &dyn fmt::Display| {
        let why = format!("this is no JSON: {why}");
        Message::Fault(None, code::NO_JSON, short(&why))
    };
    let text = match str::from_utf8(body) {
        Ok(text) => text,
        Err(error) => return no_json(&error),
    };
    if let Err(error) = serde_json::from_str::<IgnoredAny>(text) {
        return no_json(&error);
    }
    let invalid = |id, why: &str| Message::Fault(id, code::INVALID, why.to_owned());
    let Ok(Members { id, method, answer }) = serde_json::from_str(text) else {
        return invalid(None, "a message is an object");
    };
    let id = match id.then(|| member::<Id>(text, "id")) {
        None => None,
        Some(Ok(id)) => Some(id),
        Some(Err(_)) => return invalid(None, "an `id` is a string or an integer"),
    };
    if !method {
        return match answer {
            true => Message::Response(id),
            false => invalid(id, "a message has a `method`, a `result` or an `error`"),
        };
    }
    let Ok(method) = member::<String>(text, "method") else {
        return invalid(id, "a `method` is a string");
    };
    match id {
        Some(id) => Message::Request(id, request(&method, text)),
        None => Message::Notification(notification(&method, text)),
    }
}

fn request(method: &str, text: &str) -> Request {
    let about = |ask: fn(String) -> Request| match params::<About>(method, text) {
        Ok(about) => ask(about.text_document.0.uri),
        Err(why) => Request::Unfit(why),
    };
    match method {
        "initialize" => {
            let initialize = params::<Initialize>(method, text);
            Request::Initialize(initialize.map(Initialize::client))
        }
        "shutdown" => Request::Shutdown,
        "textDocument/documentSymbol" => about(Request::Symbols),
        "textDocument/foldingRange" => about(Request::Folds),
        "textDocument/formatting" => about(Request::Layout),
        method => Request::Unknown(short(method)),
    }
}

fn notification(method: &str, text: &str) -> Notification {
    let read = match method {
        "initialized" => Ok(Notification::Initialized),
        "exit" => Ok(Notification::Exit),
        "$/cancelRequest" => {
            params::<Cancel>(method, text).map(|cancel| Notification::Cancel(cancel.id))
        }
        "textDocument/didOpen" => params::<Open>(method, text).and_then(|open| {
            let Object(Item { uri, version, text }) = open.text_document;
            match uri.len() {
                ..=uri::LONGEST => Ok(Notification::Open { uri, version, text }),
                _ => Err(format!(
                    "the params of `{method}` do not fit: a URI has at most {} KiB",
                    uri::LONGEST >> 10
                )),
            }
        }),
        "textDocument/didChange" => params::<Change>(method, text).map(|change| {
            let Object(Versioned { uri, version }) = change.text_document;
            let text = change.content_changes.0;
            Notification::Change { uri, version, text }
        }),
        "textDocument/didSave" => {
            params::<About>(method, text).map(|about| Notification::Save(about.text_document.0.uri))
        }
        "textDocument/didClose" => params::<About>(method, text)
            .map(|about| Notification::Close(about.text_document.0.uri)),
        "workspace/didChangeWatchedFiles" => params::<Watched>(method, text).map(|watched| {
            let uris = watched.changes.into_iter().map(|one| one.0.uri);
            Notification::Watched(uris.collect())
        }),
        _ => Ok(Notification::Unknown),
    };
    read.unwrap_or_else(Notification::Unfit)
}

/// The params of a message that has this method. If they do not fit, a
/// sentence that says so.
fn params<'de, T: Deserialize<'de>>(method: &str, text: &'de str) -> Result<T, String> {
    let params = member::<Object<T>>(text, "params");
    let unfit = |error| short(&format!("the params of `{method}` do not fit: {error}"));
    params.map(|params| params.0).map_err(unfit)
}

/// At most the first 200 characters of a text: what the client has sent can be
/// of any length, and somebody is to read this.
fn short(text: &str) -> String {
    match text.char_indices().nth(200) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    }
}

/// Which members a message has, whatever they are.
#[derive(Default)]
struct Members {
    id: bool,
    method: bool,
    /// Whether it has a `result` or an `error`.
    answer: bool,
}

impl<'de> Deserialize<'de> for Members {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Members, D::Error> {
        struct All;
        impl<'de> Visitor<'de> for All {
            type Value = Members;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Members, A::Error> {
                let mut found = Members::default();
                while let Some(name) =
                    map.next_key_seed(Which(&["id", "method", "result", "error"]))?
                {
                    match name {
                        Some(0) => found.id = true,
                        Some(1) => found.method = true,
                        Some(_) => found.answer = true,
                        None => {}
                    }
                    map.next_value::<IgnoredAny>()?;
                }
                Ok(found)
            }
        }
        deserializer.deserialize_map(All)
    }
}

/// The member `name` of the object `text`: the last, if there are several.
fn member<'de, T: Deserialize<'de>>(text: &'de str, name: &str) -> serde_json::Result<T> {
    struct Member<'a, T>(&'a str, PhantomData<T>);
    impl<'de, T: Deserialize<'de>> Visitor<'de> for Member<'_, T> {
        type Value = T;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an object")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<T, A::Error> {
            let mut found = None;
            while let Some(name) = map.next_key_seed(Which(&[self.0]))? {
                match name {
                    Some(_) => found = Some(map.next_value()?),
                    None => drop(map.next_value::<IgnoredAny>()?),
                }
            }
            found.ok_or_else(|| Error::custom("there are none"))
        }
    }
    let mut deserializer = serde_json::Deserializer::from_str(text);
    deserializer.deserialize_map(Member(name, PhantomData))
}

/// Reads a name, and says which of these it is. As bytes, so that a name that
/// is no text at all is just another one.
struct Which<'a>(&'a [&'a str]);

impl<'de> DeserializeSeed<'de> for Which<'_> {
    type Value = Option<usize>;
    fn deserialize<D: Deserializer<'de>>(self, deserializer: D) -> Result<Self::Value, D::Error> {
        deserializer.deserialize_bytes(self)
    }
}

impl Visitor<'_> for Which<'_> {
    type Value = Option<usize>;
    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a name")
    }
    fn visit_bytes<E: Error>(self, name: &[u8]) -> Result<Self::Value, E> {
        Ok(self.0.iter().position(|one| one.as_bytes() == name))
    }
    fn visit_str<E: Error>(self, name: &str) -> Result<Self::Value, E> {
        self.visit_bytes(name.as_bytes())
    }
}

/// A `T` that is written as an object. `serde` takes an array for a struct too.
struct Object<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for Object<T> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Object<T>, D::Error> {
        struct Objects<T>(PhantomData<T>);
        impl<'de, T: Deserialize<'de>> Visitor<'de> for Objects<T> {
            type Value = Object<T>;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, map: A) -> Result<Object<T>, A::Error> {
                T::deserialize(MapAccessDeserializer::new(map)).map(Object)
            }
        }
        deserializer.deserialize_map(Objects(PhantomData))
    }
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Initialize {
    capabilities: Object<Capabilities>,
    root_uri: Option<String>,
    workspace_folders: Option<Vec<Object<Named>>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Capabilities {
    general: Option<Object<General>>,
    text_document: Option<Object<TextDocument>>,
    workspace: Option<Object<Workspace>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct General {
    position_encodings: Option<Encodings>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct TextDocument {
    document_symbol: Option<Object<DocumentSymbol>>,
    publish_diagnostics: Option<Object<PublishDiagnostics>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DocumentSymbol {
    hierarchical_document_symbol_support: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PublishDiagnostics {
    related_information: Option<bool>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Workspace {
    did_change_watched_files: Option<Object<DidChangeWatchedFiles>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct DidChangeWatchedFiles {
    dynamic_registration: Option<bool>,
    relative_pattern_support: Option<bool>,
}

impl Initialize {
    fn client(self) -> Client {
        let Object(Capabilities {
            general,
            text_document,
            workspace,
        }) = self.capabilities;
        let encodings = general.and_then(|general| general.0.position_encodings);
        let (symbol, publish) = match text_document {
            Some(Object(document)) => (document.document_symbol, document.publish_diagnostics),
            None => (None, None),
        };
        let children = symbol.and_then(|symbol| symbol.0.hierarchical_document_symbol_support);
        let related = publish.and_then(|publish| publish.0.related_information);
        let watched = workspace.and_then(|workspace| workspace.0.did_change_watched_files);
        let (watches, directories) = match watched {
            Some(Object(one)) => (one.dynamic_registration, one.relative_pattern_support),
            None => (None, None),
        };
        Client {
            encoding: match encodings {
                Some(Encodings { utf_8: true }) => Encoding::Utf8,
                _ => Encoding::Utf16,
            },
            children: children == Some(true),
            related: related == Some(true),
            watches: watches == Some(true),
            watches_directories: directories == Some(true),
            folders: match self.workspace_folders {
                Some(folders) => folders.into_iter().map(|one| one.0.uri).collect(),
                None => self.root_uri.into_iter().collect(),
            },
        }
    }
}

/// A list of encodings.
struct Encodings {
    /// Whether it has `utf-8`.
    utf_8: bool,
}

impl<'de> Deserialize<'de> for Encodings {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Encodings, D::Error> {
        struct All;
        impl<'de> Visitor<'de> for All {
            type Value = Encodings;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a list of encodings")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut all: A) -> Result<Encodings, A::Error> {
                let mut utf_8 = false;
                while let Some(one) = all.next_element_seed(Which(&["utf-8"]))? {
                    utf_8 |= one.is_some();
                }
                Ok(Encodings { utf_8 })
            }
        }
        deserializer.deserialize_seq(All)
    }
}

/// Something that is about one document.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct About {
    text_document: Object<Named>,
}

/// A document, a folder or a file, by its URI.
#[derive(Deserialize)]
struct Named {
    uri: String,
}

#[derive(Deserialize)]
struct Cancel {
    id: Id,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Open {
    text_document: Object<Item>,
}

#[derive(Deserialize)]
struct Item {
    uri: String,
    version: i64,
    text: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Change {
    text_document: Object<Versioned>,
    content_changes: Changes,
}

#[derive(Deserialize)]
struct Versioned {
    uri: String,
    version: i64,
}

#[derive(Deserialize)]
struct Whole {
    range: Option<IgnoredAny>,
    text: String,
}

/// A list of changes, each of which gives a whole text: the last one, for the
/// others are gone by then.
struct Changes(Option<String>);

impl<'de> Deserialize<'de> for Changes {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Changes, D::Error> {
        struct All;
        impl<'de> Visitor<'de> for All {
            type Value = Changes;
            fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str("a list of changes")
            }
            fn visit_seq<A: SeqAccess<'de>>(self, mut all: A) -> Result<Changes, A::Error> {
                let mut last = None;
                while let Some(Object(Whole { range, text })) = all.next_element()? {
                    if range.is_some() {
                        return Err(Error::custom("a change has a `range`"));
                    }
                    last = Some(text);
                }
                Ok(Changes(last))
            }
        }
        deserializer.deserialize_seq(All)
    }
}

#[derive(Deserialize)]
struct Watched {
    changes: Vec<Object<Named>>,
}

/// `value` as JSON. Everything that is sent is made of strings, numbers, lists
/// and structs, so there is nothing that could fail.
pub(crate) fn json(value: &(impl Serialize + ?Sized)) -> String {
    serde_json::to_string(value).expect("every value of the protocol has a form in JSON")
}

/// The answer to the request `id`. `result` is JSON.
pub(crate) fn answer(id: &Id, result: &str) -> String {
    let id = json(id);
    format!(r#"{{"jsonrpc":"2.0","id":{id},"result":{result}}}"#)
}

/// The answer to the request `id` that there is no result.
pub(crate) fn refusal(id: Option<&Id>, code: i32, message: &str) -> String {
    let (id, message) = (json(&id), json(message));
    format!(r#"{{"jsonrpc":"2.0","id":{id},"error":{{"code":{code},"message":{message}}}}}"#)
}

/// A notification. `params` is JSON.
pub(crate) fn notice(method: &str, params: &str) -> String {
    format!(r#"{{"jsonrpc":"2.0","method":"{method}","params":{params}}}"#)
}

/// A request of the server. `params` is JSON.
pub(crate) fn demand(id: &str, method: &str, params: &str) -> String {
    format!(r#"{{"jsonrpc":"2.0","id":"{id}","method":"{method}","params":{params}}}"#)
}

/// How grave a message for a person is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Grade {
    Error = 1,
    Warning = 2,
    Info = 3,
}

/// A line for the log of the editor (`window/logMessage`).
pub(crate) fn log(grade: Grade, message: &str) -> String {
    notice("window/logMessage", &about(grade, message))
}

/// Something that the editor shows at once (`window/showMessage`).
pub(crate) fn show(grade: Grade, message: &str) -> String {
    notice("window/showMessage", &about(grade, message))
}

fn about(grade: Grade, message: &str) -> String {
    format!(r#"{{"type":{},"message":{}}}"#, grade as u8, json(message))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn of(text: &str) -> Message {
        read(text.as_bytes())
    }

    /// The id and the code of the error that a text is answered with.
    #[track_caller]
    fn fault(text: &str) -> (Option<Id>, i32) {
        match of(text) {
            Message::Fault(id, code, message) => {
                assert!(!message.is_empty() && message.chars().count() <= 201);
                (id, code)
            }
            other => panic!("{text}: {other:?}"),
        }
    }

    fn number(id: i128) -> Option<Id> {
        Some(Id::Number(id))
    }

    #[track_caller]
    fn ask(method: &str, params: &str) -> Request {
        let text = format!(r#"{{"id":1,"method":"{method}","params":{params}}}"#);
        match of(&text) {
            Message::Request(Id::Number(1), request) => request,
            other => panic!("{text}: {other:?}"),
        }
    }

    #[track_caller]
    fn say(method: &str, params: &str) -> Notification {
        let text = format!(r#"{{"method":"{method}","params":{params}}}"#);
        match of(&text) {
            Message::Notification(notification) => notification,
            other => panic!("{text}: {other:?}"),
        }
    }

    #[test]
    fn what_is_no_json_or_no_utf_8_is_answered_without_an_id() {
        for text in [
            "",
            "{",
            "{}{}",
            "nonsense",
            "{'id':1}",
            r#"{"id":1,}"#,
            "[1 2]",
        ] {
            assert_eq!(fault(text), (None, code::NO_JSON), "{text}");
        }
        let text = b"{\"id\":1,\"method\":\"\xff\"}";
        assert!(matches!(read(text), Message::Fault(None, code::NO_JSON, _)));
    }

    #[test]
    fn json_that_is_no_message_is_answered_with_its_id_if_it_has_one() {
        for text in [
            "1",
            "null",
            r#""id""#,
            "[]",
            r#"[{"id":1,"method":"shutdown"}]"#,
        ] {
            assert_eq!(fault(text), (None, code::INVALID), "{text}");
        }
        assert_eq!(fault("{}"), (None, code::INVALID));
        assert_eq!(fault(r#"{"id":7}"#), (number(7), code::INVALID));
        assert_eq!(fault(r#"{"id":7,"params":{}}"#), (number(7), code::INVALID));
        let text = Some(Id::Text("a".to_owned()));
        assert_eq!(fault(r#"{"id":"a"}"#), (text, code::INVALID));
        for id in [
            "null",
            "1.5",
            "1.0",
            "1e2",
            "true",
            "[1]",
            "{}",
            r#""\ud800""#,
        ] {
            for rest in [
                r#""method":"shutdown""#,
                r#""result":1"#,
                r#""jsonrpc":"2.0""#,
            ] {
                let text = format!(r#"{{"id":{id},{rest}}}"#);
                assert_eq!(fault(&text), (None, code::INVALID), "{text}");
            }
        }
    }

    #[test]
    fn a_method_that_is_no_string_is_no_method() {
        for method in ["null", "1", "{}", r#"["shutdown"]"#, r#""\udc00""#] {
            let request = format!(r#"{{"id":7,"method":{method}}}"#);
            assert_eq!(fault(&request), (number(7), code::INVALID), "{request}");
            let notification = format!(r#"{{"method":{method}}}"#);
            assert_eq!(fault(&notification), (None, code::INVALID));
        }
    }

    #[test]
    fn an_answer_is_one_whatever_is_in_it() {
        let x = Some(Id::Text("x".to_owned()));
        for (text, id) in [
            (r#"{"id":1,"result":null}"#, number(1)),
            (r#"{"id":"x","error":{"code":1}}"#, x),
            (r#"{"result":[]}"#, None),
            (
                r#"{"jsonrpc":"2.0","id":1,"result":1,"error":2}"#,
                number(1),
            ),
        ] {
            assert_eq!(of(text), Message::Response(id), "{text}");
        }
    }

    #[test]
    fn the_order_of_the_members_and_those_that_nobody_knows_do_not_matter() {
        let text = r#"{"params":{"x":[{}],"textDocument":{"y":1,"uri":"u"}},"\ud800":{},
                       "method":"textDocument/foldingRange","jsonrpc":7,"id":"q"}"#;
        let expected = Message::Request(Id::Text("q".to_owned()), Request::Folds("u".to_owned()));
        assert_eq!(of(text), expected);
        // The last of several counts.
        let text = r#"{"id":1,"id":2,"method":"exit","method":"shutdown"}"#;
        assert_eq!(of(text), Message::Request(Id::Number(2), Request::Shutdown));
    }

    #[test]
    fn an_id_is_given_back_as_it_came() {
        for id in [
            "0",
            "-1",
            "18446744073709551615",
            "-9223372036854775808",
            r#""1""#,
            r#""\n""#,
        ] {
            let text = format!(r#"{{"id":{id},"method":"shutdown"}}"#);
            let Message::Request(found, Request::Shutdown) = of(&text) else {
                panic!("{text}");
            };
            assert_eq!(json(&found), id);
        }
    }

    #[test]
    fn what_the_server_does_not_know_keeps_its_name() {
        assert_eq!(ask("x/y", "1"), Request::Unknown("x/y".to_owned()));
        assert_eq!(ask("$/x", "1"), Request::Unknown("$/x".to_owned()));
        assert_eq!(say("$/x", "1"), Notification::Unknown);
        assert_eq!(say("x/y", "1"), Notification::Unknown);
        // Whatever asks for an answer is asked with an id, and nothing else.
        assert_eq!(say("shutdown", "1"), Notification::Unknown);
        let about = r#"{"textDocument":{"uri":"u"}}"#;
        assert_eq!(say("textDocument/formatting", about), Notification::Unknown);
        let exit = Request::Unknown("exit".to_owned());
        assert_eq!(ask("exit", "null"), exit);
        let Request::Unknown(long) = ask(&"é".repeat(9999), "1") else {
            panic!("this has no meaning");
        };
        assert_eq!(long, format!("{}…", "é".repeat(200)));
    }

    #[test]
    fn some_params_are_not_looked_at() {
        for params in ["null", "1", "[]", r#"{"id":"x"}"#] {
            assert_eq!(ask("shutdown", params), Request::Shutdown);
            assert_eq!(say("exit", params), Notification::Exit);
            assert_eq!(say("initialized", params), Notification::Initialized);
        }
        let none = of(r#"{"method":"exit"}"#);
        assert_eq!(none, Message::Notification(Notification::Exit));
    }

    #[test]
    fn a_request_names_its_document() {
        let about = r#"{"textDocument":{"uri":"u"},"options":{"tabSize":"x"}}"#;
        let u = || "u".to_owned();
        let symbols = ask("textDocument/documentSymbol", about);
        assert_eq!(symbols, Request::Symbols(u()));
        assert_eq!(ask("textDocument/foldingRange", about), Request::Folds(u()));
        assert_eq!(ask("textDocument/formatting", about), Request::Layout(u()));
        for wrong in [
            "null",
            "1",
            "[]",
            r#"[{"uri":"u"}]"#,
            "{}",
            r#"{"textDocument":null}"#,
            r#"{"textDocument":["u"]}"#,
            r#"{"textDocument":{}}"#,
            r#"{"textDocument":{"uri":1}}"#,
            r#"{"textDocument":{"uri":null}}"#,
        ] {
            for method in ["documentSymbol", "foldingRange", "formatting"] {
                let found = ask(&format!("textDocument/{method}"), wrong);
                assert!(matches!(found, Request::Unfit(_)), "{wrong}: {found:?}");
            }
        }
        let without = r#"{"id":1,"method":"textDocument/formatting"}"#;
        let expected = "the params of `textDocument/formatting` do not fit: there are none";
        let Message::Request(_, Request::Unfit(why)) = of(without) else {
            panic!("there are no params");
        };
        assert!(why.starts_with(expected), "{why}");
    }

    #[test]
    fn a_notification_says_what_happened_to_its_document() {
        let u = || "u".to_owned();
        let open = r#"{"textDocument":{"uri":"u","languageId":"ryo","version":3,"text":"\r\n"}}"#;
        let expected = Notification::Open {
            uri: u(),
            version: 3,
            text: "\r\n".to_owned(),
        };
        assert_eq!(say("textDocument/didOpen", open), expected);
        let changed = |changes: &str| {
            let document = r#""textDocument":{"uri":"u","version":-4}"#;
            let params = format!(r#"{{{document},"contentChanges":{changes}}}"#);
            say("textDocument/didChange", &params)
        };
        let expected = |text: Option<&str>| Notification::Change {
            uri: u(),
            version: -4,
            text: text.map(str::to_owned),
        };
        assert_eq!(changed(r#"[{"text":"a"}]"#), expected(Some("a")));
        assert_eq!(
            changed(r#"[{"text":"a"},{"text":"b"}]"#),
            expected(Some("b"))
        );
        assert_eq!(
            changed(r#"[{"text":"a","range":null}]"#),
            expected(Some("a"))
        );
        assert_eq!(changed("[]"), expected(None));
        for wrong in [
            "null",
            r#"{"text":"a"}"#,
            "[{}]",
            r#"["a"]"#,
            r#"[["a"]]"#,
            r#"[{"text":1}]"#,
            r#"[{"text":"\ud800"}]"#,
            r#"[{"text":"a","range":{}}]"#,
            r#"[{"text":"a","range":{"start":{},"end":{}}},{"text":"b"}]"#,
        ] {
            let found = changed(wrong);
            assert!(
                matches!(found, Notification::Unfit(_)),
                "{wrong}: {found:?}"
            );
        }
        let about = r#"{"textDocument":{"uri":"u"},"text":"passed over"}"#;
        assert_eq!(say("textDocument/didSave", about), Notification::Save(u()));
        assert_eq!(
            say("textDocument/didClose", about),
            Notification::Close(u())
        );
        let watched = r#"{"changes":[{"uri":"u","type":1},{"uri":"v"}]}"#;
        let expected = Notification::Watched(vec![u(), "v".to_owned()]);
        assert_eq!(say("workspace/didChangeWatchedFiles", watched), expected);
        let cancel = say("$/cancelRequest", r#"{"id":"x"}"#);
        assert_eq!(cancel, Notification::Cancel(Id::Text("x".to_owned())));
    }

    #[test]
    fn a_document_has_a_uri_of_some_length_at_most() {
        let open = |length: usize| {
            let uri = format!("untitled:{}", "é".repeat(length));
            let item = json(&uri);
            let params = format!(r#"{{"textDocument":{{"uri":{item},"version":1,"text":""}}}}"#);
            (uri, say("textDocument/didOpen", &params))
        };
        let (uri, fits) = open((uri::LONGEST - 9) / 2);
        let (version, text) = (1, String::new());
        assert_eq!(fits, Notification::Open { uri, version, text });
        let (uri, does_not) = open((uri::LONGEST - 9) / 2 + 1);
        assert_eq!(uri.len(), uri::LONGEST + 1);
        let why = "the params of `textDocument/didOpen` do not fit: a URI has at most 16 KiB";
        assert_eq!(does_not, Notification::Unfit(why.to_owned()));
    }

    #[test]
    fn a_version_is_a_whole_number() {
        for version in ["null", "1.5", r#""1""#, "99999999999999999999"] {
            let document = format!(r#"{{"uri":"u","version":{version},"text":""}}"#);
            let open = format!(r#"{{"textDocument":{document}}}"#);
            let found = say("textDocument/didOpen", &open);
            assert!(matches!(found, Notification::Unfit(_)), "{found:?}");
            let change = format!(r#"{{"textDocument":{document},"contentChanges":[]}}"#);
            let found = say("textDocument/didChange", &change);
            assert!(matches!(found, Notification::Unfit(_)), "{found:?}");
        }
    }

    #[track_caller]
    fn client(params: &str) -> Client {
        match ask("initialize", params) {
            Request::Initialize(Ok(client)) => client,
            other => panic!("{params}: {other:?}"),
        }
    }

    #[test]
    fn a_client_without_capabilities_can_do_nothing() {
        let nothing = Client {
            encoding: Encoding::Utf16,
            children: false,
            related: false,
            watches: false,
            watches_directories: false,
            folders: Vec::new(),
        };
        assert_eq!(client(r#"{"capabilities":{}}"#), nothing);
        let null = r#"{"capabilities":{"general":null,"textDocument":null,"workspace":null},
                       "rootUri":null,"workspaceFolders":null,"processId":null}"#;
        assert_eq!(client(null), nothing);
        let empty = r#"{"capabilities":{
            "general":{"positionEncodings":[]},
            "textDocument":{"documentSymbol":{},"publishDiagnostics":{}},
            "workspace":{"didChangeWatchedFiles":{}}}}"#;
        assert_eq!(client(empty), nothing);
        let refused = r#"{"capabilities":{
            "general":{"positionEncodings":["utf-16","utf-32"]},
            "textDocument":{
                "documentSymbol":{"hierarchicalDocumentSymbolSupport":false},
                "publishDiagnostics":{"relatedInformation":false}},
            "workspace":{"didChangeWatchedFiles":{
                "dynamicRegistration":false,"relativePatternSupport":false}}}}"#;
        assert_eq!(client(refused), nothing);
    }

    #[test]
    fn a_client_says_what_it_can_do() {
        let all = r#"{"capabilities":{
            "general":{"positionEncodings":["utf-32","utf-8","utf-16"]},
            "textDocument":{
                "documentSymbol":{"hierarchicalDocumentSymbolSupport":true},
                "publishDiagnostics":{"relatedInformation":true}},
            "workspace":{"didChangeWatchedFiles":{
                "dynamicRegistration":true,"relativePatternSupport":true}}},
            "rootUri":"r"}"#;
        let expected = Client {
            encoding: Encoding::Utf8,
            children: true,
            related: true,
            watches: true,
            watches_directories: true,
            folders: vec!["r".to_owned()],
        };
        assert_eq!(client(all), expected);
    }

    #[test]
    fn the_root_counts_only_if_there_are_no_folders() {
        let folders = |folders: &str| {
            let params = format!(r#"{{"capabilities":{{}},"rootUri":"r",{folders}}}"#);
            client(&params).folders
        };
        assert_eq!(folders(r#""workspaceFolders":null"#), ["r"]);
        assert!(folders(r#""workspaceFolders":[]"#).is_empty());
        let two = r#""workspaceFolders":[{"uri":"a","name":"x"},{"uri":"b"}]"#;
        assert_eq!(folders(two), ["a", "b"]);
    }

    #[test]
    fn capabilities_of_another_shape_do_not_fit() {
        for wrong in [
            "{}",
            r#"{"capabilities":null}"#,
            r#"{"capabilities":[]}"#,
            r#"{"capabilities":{"general":[]}}"#,
            r#"{"capabilities":{"general":{"positionEncodings":"utf-8"}}}"#,
            r#"{"capabilities":{"general":{"positionEncodings":[8]}}}"#,
            r#"{"capabilities":{},"rootUri":1}"#,
            r#"{"capabilities":{},"workspaceFolders":["r"]}"#,
        ] {
            let found = ask("initialize", wrong);
            let unfit = matches!(found, Request::Initialize(Err(_)));
            assert!(unfit, "{wrong}: {found:?}");
        }
    }

    #[test]
    fn a_value_that_nobody_needs_can_be_of_any_depth() {
        let deep = "[".repeat(1 << 20) + &"]".repeat(1 << 20);
        let params = format!(r#"{{"x":{deep},"textDocument":{{"y":{deep},"uri":"u"}}}}"#);
        assert_eq!(
            ask("textDocument/foldingRange", &params),
            Request::Folds("u".to_owned())
        );
        assert_eq!(fault(&format!(r#"{{"id":{deep}}}"#)), (None, code::INVALID));
        assert_eq!(fault(&deep), (None, code::INVALID));
        assert_eq!(fault(&"[".repeat(1 << 20)), (None, code::NO_JSON));
        let unfit = say("$/cancelRequest", &format!(r#"{{"id":{deep}}}"#));
        assert!(matches!(unfit, Notification::Unfit(_)));
    }

    #[test]
    fn what_goes_out_is_json() {
        let id = Id::Text("\"".to_owned());
        assert_eq!(
            answer(&id, "null"),
            r#"{"jsonrpc":"2.0","id":"\"","result":null}"#
        );
        assert_eq!(
            refusal(None, -1, "a\nb"),
            r#"{"jsonrpc":"2.0","id":null,"error":{"code":-1,"message":"a\nb"}}"#
        );
        assert_eq!(
            log(Grade::Warning, "a"),
            r#"{"jsonrpc":"2.0","method":"window/logMessage","params":{"type":2,"message":"a"}}"#
        );
        assert_eq!(
            show(Grade::Error, "a"),
            r#"{"jsonrpc":"2.0","method":"window/showMessage","params":{"type":1,"message":"a"}}"#
        );
        assert_eq!(
            demand("x", "y", "[]"),
            r#"{"jsonrpc":"2.0","id":"x","method":"y","params":[]}"#
        );
    }
}
