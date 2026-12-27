//! No hole makes structure: random pages, read back by a tokenizer.
//!
//! Each page grows from a tree whose values are full of what a parser takes for
//! more than text. The tree becomes plans, one inside of another or in a list. A
//! tokenizer after section 13.2.5 of the HTML standard (html.spec.whatwg.org)
//! reads what they write, and has to find that tree and no more.
//!
//! Pages are numbered from 0, and all that is random in one comes from its
//! number. `RYO_MARKUP_PAGES` sets how many are made, and `RYO_MARKUP_PAGE`
//! picks one, which is shown:
//!
//! ```text
//! RYO_MARKUP_PAGES=10000000 cargo test --release -p ryo-web --test markup_fuzz
//! RYO_MARKUP_PAGE=4711 cargo test -p ryo-web --test markup_fuzz -- --nocapture
//! ```
#![forbid(unsafe_code)]

mod markup_support;

use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

use markup_support::codec::CODECS;
use markup_support::*;
use ryo_codec::json;
use ryo_codec::text::Findings;
use ryo_codec::text::location::Location;
use ryo_plan::common::Verb;
use ryo_plan::markup::AttributeKind;
use ryo_rt::abi::{Item, Owned};
use ryo_rt::cmp;
use ryo_rt::desc::OwnerBodies;
use ryo_web::markup::Html;

// ── the tokenizer ────────────────────────────────────────────────────────────

/// What a parser gets.
#[derive(Clone, PartialEq, Debug)]
enum Token {
    Start(String, Vec<(String, String)>),
    End(String),
    /// Characters, as many as there are together.
    Text(String),
    /// Among the tokens that are expected: a text that is this JSON.
    Json(String),
}

/// The states of the standard that a page of ours comes to. Whatever leads to
/// another one is an error.
#[derive(Clone, Copy, PartialEq, Debug)]
enum State {
    Data,
    /// The content of a `title` or a `textarea`.
    Rcdata,
    ScriptData,
    TagOpen,
    EndTagOpen,
    TagName,
    BeforeAttributeName,
    AttributeName,
    AfterAttributeName,
    BeforeAttributeValue,
    AttributeValueDoubleQuoted,
    AfterAttributeValueQuoted,
    SelfClosingStartTag,
}

/// Reads a page into its tokens.
fn tokens(page: &str) -> Result<Vec<Token>, String> {
    // The input stream has no CR (13.2.3.5).
    let page = one_line_feed(page);
    let mut chars = page.char_indices().peekable();
    let mut out: Vec<Token> = Vec::new();
    let mut state = State::Data;
    // The tag that is being read, and whether it is an end tag.
    let (mut name, mut is_end) = (String::new(), false);
    let mut attributes: Vec<(String, String)> = Vec::new();

    loop {
        let next = chars.next();
        let rest = |at: usize| &page[at..];
        let wrong = |what: &str| {
            let at = next.map_or(page.len(), |(at, _)| at);
            Err(format!("{what} at byte {at}, in {state:?}"))
        };
        let Some((at, c)) = next else {
            // The end of a page in a tag or in raw text is an error too.
            return match state {
                State::Data => Ok(out),
                _ => wrong("the page ends"),
            };
        };
        match state {
            State::Data | State::Rcdata | State::ScriptData => {
                // An end tag ends raw text only if it is that of the element
                // (13.2.5.11, 13.2.5.14).
                let closes = |name: &str| {
                    let after = rest(at).strip_prefix("</").and_then(|rest| {
                        let end = rest.get(..name.len())?;
                        let is_it = end.eq_ignore_ascii_case(name);
                        is_it.then(|| &rest[name.len()..])
                    });
                    after.is_some_and(|rest| rest.starts_with(['\t', '\n', '\u{c}', ' ', '/', '>']))
                };
                let text = match c {
                    '&' if state != State::ScriptData => {
                        let all = [("amp;", '&'), ("lt;", '<'), ("gt;", '>'), ("quot;", '"')];
                        let of = |(name, _): &&(&str, char)| rest(at + 1).starts_with(name);
                        let Some((name, c)) = all.iter().find(of) else {
                            return wrong("an ampersand begins no reference");
                        };
                        chars.nth(name.len() - 1);
                        *c
                    }
                    '<' if state == State::Data => {
                        state = State::TagOpen;
                        continue;
                    }
                    '<' if closes(&name) => {
                        state = State::TagOpen;
                        continue;
                    }
                    '<' if state == State::ScriptData && rest(at).starts_with("<!") => {
                        return wrong("a script begins a comment");
                    }
                    // Data keeps it (13.2.5.1), the others do not.
                    '\0' if state != State::Data => '\u{fffd}',
                    c => c,
                };
                match out.last_mut() {
                    Some(Token::Text(all)) => all.push(text),
                    _ => out.push(Token::Text(text.into())),
                }
            }
            State::TagOpen => match c {
                '/' => state = State::EndTagOpen,
                c if c.is_ascii_alphabetic() => {
                    (name, is_end) = (c.to_ascii_lowercase().into(), false);
                    state = State::TagName;
                }
                _ => return wrong("what opens is no tag"),
            },
            State::EndTagOpen => match c {
                c if c.is_ascii_alphabetic() => {
                    (name, is_end) = (c.to_ascii_lowercase().into(), true);
                    state = State::TagName;
                }
                _ => return wrong("what closes is no tag"),
            },
            State::TagName => match c {
                '\t' | '\n' | '\u{c}' | ' ' => state = State::BeforeAttributeName,
                '/' => state = State::SelfClosingStartTag,
                '>' => state = emit(&name, is_end, &mut attributes, &mut out)?,
                '\0' => return wrong("a tag has a NUL in its name"),
                c => name.push(c.to_ascii_lowercase()),
            },
            State::BeforeAttributeName | State::AfterAttributeName => match c {
                '\t' | '\n' | '\u{c}' | ' ' => {}
                '/' => state = State::SelfClosingStartTag,
                '>' => state = emit(&name, is_end, &mut attributes, &mut out)?,
                '=' if state == State::AfterAttributeName => state = State::BeforeAttributeValue,
                c if is_of_a_name(c) => {
                    attributes.push((c.to_ascii_lowercase().into(), String::new()));
                    state = State::AttributeName;
                }
                _ => return wrong("an attribute has no name"),
            },
            State::AttributeName => match c {
                '\t' | '\n' | '\u{c}' | ' ' => state = State::AfterAttributeName,
                '/' => state = State::SelfClosingStartTag,
                '>' => state = emit(&name, is_end, &mut attributes, &mut out)?,
                '=' => state = State::BeforeAttributeValue,
                c if is_of_a_name(c) => {
                    let (name, _) = attributes.last_mut().expect("pushed above");
                    name.push(c.to_ascii_lowercase());
                }
                _ => return wrong("no character of a name"),
            },
            State::BeforeAttributeValue => match c {
                '\t' | '\n' | '\u{c}' | ' ' => {}
                '"' => state = State::AttributeValueDoubleQuoted,
                _ => return wrong("a value is not in double quotes"),
            },
            State::AttributeValueDoubleQuoted => {
                let (_, value) = attributes.last_mut().expect("its name came first");
                match c {
                    '"' => state = State::AfterAttributeValueQuoted,
                    '&' => {
                        let all = [("amp;", '&'), ("lt;", '<'), ("gt;", '>'), ("quot;", '"')];
                        let of = |(name, _): &&(&str, char)| rest(at + 1).starts_with(name);
                        let Some((name, c)) = all.iter().find(of) else {
                            return wrong("an ampersand begins no reference");
                        };
                        chars.nth(name.len() - 1);
                        value.push(*c);
                    }
                    '\0' => value.push('\u{fffd}'),
                    c => value.push(c),
                }
            }
            State::AfterAttributeValueQuoted => match c {
                '\t' | '\n' | '\u{c}' | ' ' => state = State::BeforeAttributeName,
                '/' => state = State::SelfClosingStartTag,
                '>' => state = emit(&name, is_end, &mut attributes, &mut out)?,
                _ => return wrong("no blank between two attributes"),
            },
            State::SelfClosingStartTag => return wrong("a tag closes itself"),
        }
    }
}

/// Not one of those after which the standard sees an error.
fn is_of_a_name(c: char) -> bool {
    !matches!(c, '"' | '\'' | '<' | '=' | '\0')
}

/// Hands over a tag, and gives the state that a parser goes on in after it.
fn emit(
    name: &str,
    is_end: bool,
    attributes: &mut Vec<(String, String)>,
    out: &mut Vec<Token>,
) -> Result<State, String> {
    let attributes = std::mem::take(attributes);
    if is_end {
        if !attributes.is_empty() {
            return Err(format!("the end of {name} has attributes"));
        }
        out.push(Token::End(name.into()));
        return Ok(State::Data);
    }
    for (i, (one, _)) in attributes.iter().enumerate() {
        if attributes[..i].iter().any(|(other, _)| other == one) {
            return Err(format!("{name} has two attributes {one}"));
        }
    }
    out.push(Token::Start(name.into(), attributes));
    Ok(match name {
        "title" | "textarea" => State::Rcdata,
        "script" => State::ScriptData,
        _ => State::Data,
    })
}

fn one_line_feed(s: &str) -> String {
    s.replace("\r\n", "\n").replace('\r', "\n")
}

#[test]
fn the_tokenizer_reads_what_the_standard_says() {
    let start = |name: &str, all: &[(&str, &str)]| {
        let all = all.iter().map(|(n, v)| ((*n).into(), (*v).into()));
        Token::Start(name.into(), all.collect())
    };
    let end = |name: &str| Token::End(name.into());
    let text = |s: &str| Token::Text(s.into());
    let reads = |page: &str, expected: Vec<Token>| {
        assert_eq!(tokens(page), Ok(expected), "{page}");
    };
    reads("", vec![]);
    reads(
        "a<B Class=\"x&amp;&quot;'<>\" hidden\n id = \"\">\r\n\r\0&lt;</b >\u{1f333}",
        vec![
            text("a"),
            start("b", &[("class", "x&\"'<>"), ("hidden", ""), ("id", "")]),
            text("\n\n\0<"),
            end("b"),
            text("\u{1f333}"),
        ],
    );
    reads("<i a=\"\0\r\">", vec![start("i", &[("a", "\u{fffd}\n")])]);
    // Only its own end tag ends the content of these.
    reads(
        "<title>a<b></b></titl></titles>&amp;\0</TITLE ><b>",
        vec![
            start("title", &[]),
            text("a<b></b></titl></titles>&\u{fffd}"),
            end("title"),
            start("b", &[]),
        ],
    );
    reads(
        "<script>1<2&amp;</scrip></script>",
        vec![
            start("script", &[]),
            text("1<2&amp;</scrip>"),
            end("script"),
        ],
    );
    for page in [
        "<!doctype html>",
        "<!--",
        "<?a>",
        "</>",
        "</ a>",
        "< a>",
        "<",
        "a &lt b",
        "&#60;",
        "&x;",
        "&",
        "<a b=c>",
        "<a b='c'>",
        "<a b=\"&\">",
        "<a b=\"&lt\">",
        "<a b=\"\"c=\"\">",
        "<a ",
        "<a",
        "<a b",
        "<a b=",
        "<a b=\"",
        "<a b=\"\"",
        "<a \"b>",
        "<a =b>",
        "<a/>",
        "<a b/>",
        "<a b=\"\"/>",
        "<a b b>",
        "<a b=\"\" B>",
        "</a b>",
        "<title>",
        "<title></b>",
        "<script><!--</script>",
        "<script>",
        "<a\0>",
        "<a \0>",
    ] {
        assert!(tokens(page).is_err(), "{page}: {:?}", tokens(page));
    }
}

// ── random pages ─────────────────────────────────────────────────────────────

/// SplitMix64: a number for each step from the seed.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A number below `n`.
    fn below(&mut self, n: usize) -> usize {
        ((u128::from(self.next()) * n as u128) >> 64) as usize
    }

    /// True once in `n` times.
    fn once_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    fn of<'a, T>(&mut self, all: &'a [T]) -> &'a T {
        &all[self.below(all.len())]
    }
}

/// What texts are made of.
const HOSTILE: [&str; 40] = [
    "&",
    "<",
    ">",
    "\"",
    "'",
    "`",
    "=",
    "/",
    " ",
    "\0",
    "\r",
    "\n",
    "\r\n",
    "\t",
    "</script",
    "</script>",
    "</title>",
    "</textarea>",
    "<!--",
    "-->",
    "<!",
    "<?",
    "]]>",
    "<![CDATA[",
    "&lt",
    "&lt;",
    "&amp;",
    "&#60;",
    "&#x3c;",
    "&quot;",
    "javascript:",
    "\u{2028}",
    "\u{2029}",
    "\u{1f333}",
    "\u{10ffff}",
    "a",
    "b=\"c\"",
    "<b>",
    "\\",
    "\u{c}",
];

/// Elements without content: those of a text, those that load something, that of
/// a table, and those of a head.
const VOID: [&str; 13] = [
    "br", "wbr", "hr", "input", "img", "embed", "source", "track", "area", "col", "meta", "link",
    "base",
];

/// Elements whose content is nodes; two of them with capitals, as SVG has them.
const OTHER: [&str; 14] = [
    "div",
    "p",
    "span",
    "a",
    "ul",
    "li",
    "table",
    "td",
    "h1",
    "button",
    "form",
    "x-tree",
    "linearGradient",
    "DIV",
];

/// The names of attributes, by what a hole there takes.
const ADDRESSES: [&str; 4] = ["href", "src", "poster", "cite"];
const FLAGS: [&str; 3] = ["checked", "hidden", "disabled"];
const PLAIN: [&str; 6] = ["id", "title", "value", "data-x", "aria-label", "viewBox"];
const TRUSTED: [&str; 3] = ["onclick", "style", "srcdoc"];

/// A page that is being made, and the tokens that it has to be read as.
struct Maker {
    random: Random,
    /// How many nodes may still come.
    left: usize,
    tokens: Vec<Token>,
}

impl Maker {
    fn new(number: u64) -> Maker {
        let mut random = Random(number);
        let left = 1 + random.below(14);
        Maker {
            random,
            left,
            tokens: Vec::new(),
        }
    }

    fn hostile(&mut self) -> String {
        let n = self.random.below(5);
        (0..n).map(|_| *self.random.of(&HOSTILE)).collect()
    }

    /// Text between tags is expected.
    fn text(&mut self, s: &str) {
        match self.tokens.last_mut() {
            Some(Token::Text(all)) => all.push_str(s),
            _ => self.tokens.push(Token::Text(s.into())),
        }
    }

    /// A type that is written as a text, and a value of it in that form.
    fn value(&mut self) -> (T, String) {
        let of = |all: &[&str], random: &mut Random| (*random.of(all)).to_owned();
        match self.random.below(24) {
            0 => (T::Int, (self.random.next() as i64).to_string()),
            1 => (
                T::Decimal,
                of(&["0.5", "-12", "1.000000000000000001"], &mut self.random),
            ),
            2 => (T::Float, of(&["-0.1", "NaN", "Infinity"], &mut self.random)),
            3 => (T::Date, "2024-02-29".into()),
            4 => (T::Time, "2024-02-29T07:05:00.000000Z".into()),
            5 => (T::Size, of(&SIZES, &mut self.random)),
            6 => (T::Id, "tree_01h2xcejqtf2nbrexx3vqjhp41".into()),
            7 => (T::IdInt, "-7".into()),
            8 => (T::IdStr, self.hostile()),
            9 => (T::Path, self.address(false)),
            10 => (T::Url, self.address(true)),
            _ => (T::Str, self.hostile()),
        }
    }

    /// The text of a `Path`, or of a `Url`, with what is allowed there of all
    /// that is hostile.
    fn address(&mut self, url: bool) -> String {
        let (location, starts) = if url {
            let starts = [
                "https://a.test/",
                "https://a.test/?x=",
                "mailto:a?",
                "http://b.test",
            ];
            (Location::Url, starts)
        } else {
            (Location::Path, ["/", "/a?", "/a?by=age&at=", "/b/"])
        };
        let mut address = (*self.random.of(&starts)).to_owned();
        for _ in 0..self.random.below(4) {
            let more = [
                *self.random.of(&HOSTILE),
                *self.random.of(&["#", "?", "&", "c"]),
            ];
            for more in more {
                let longer = format!("{address}{more}");
                if location.check(&longer).is_ok() {
                    address = longer;
                }
            }
        }
        address
    }

    /// A page: its pieces, while its tokens go to those that are expected.
    fn page(&mut self, depth: usize) -> Page {
        let mut pieces = Vec::new();
        self.nodes(depth, &mut pieces);
        page(pieces)
    }

    fn nodes(&mut self, depth: usize, pieces: &mut Vec<Piece>) {
        let most = if depth == 0 { 6 } else { 4 };
        for _ in 0..self.random.below(most) {
            if self.left == 0 {
                return;
            }
            self.left -= 1;
            match self.random.below(16) {
                0 | 1 => {
                    let s = self.hostile();
                    pieces.push(constant(source(&s)));
                    self.text(&s);
                }
                2..=5 => self.text_hole(false, pieces),
                6..=8 => self.markup_hole(depth, pieces),
                9 => self.script(pieces),
                10 => self.raw_text(pieces),
                _ => self.element(depth, pieces),
            }
        }
    }

    /// A hole of a text, or of a list of them; `in_rcdata` in the content of an
    /// element that has no other nodes.
    fn text_hole(&mut self, in_rcdata: bool, pieces: &mut Vec<Piece>) {
        let (ty, first) = self.value();
        let one = |s: &String| V::Text(s.clone());
        let mut written = vec![first];
        let (ty, v) = match self.random.below(8) {
            0 => {
                written.clear();
                (null(ty), V::Null)
            }
            1 => (null(ty), one(&written[0])),
            2 => {
                let again = written[0].clone();
                written.push(again);
                (list(ty), V::List(written.iter().map(one).collect()))
            }
            3 => {
                let all = vec![V::Null, one(&written[0]), V::Null];
                (list(null(ty)), V::List(all))
            }
            4 if ty == T::Str => {
                written = (0..self.random.below(4)).map(|_| self.hostile()).collect();
                let all = V::List(written.iter().map(one).collect());
                (list(null(list(ty))), V::List(vec![all, V::Null]))
            }
            _ => (ty, one(&written[0])),
        };
        pieces.push(hole(ty, v));
        for s in written {
            let s = if in_rcdata {
                s.replace('\0', "\u{fffd}")
            } else {
                s
            };
            self.text(&s);
        }
    }

    /// A hole of other markup: alone, in a list, in a list of lists.
    fn markup_hole(&mut self, depth: usize, pieces: &mut Vec<Piece>) {
        if depth > 5 {
            return;
        }
        let mut one = || html(self.page(depth + 1));
        let first = one();
        let (ty, v) = match self.random.below(6) {
            0 => (null(T::Html), first),
            1 => {
                let second = html(self.page(depth + 1));
                (list(T::Html), V::List(vec![first, second]))
            }
            2 => {
                let second = html(self.page(depth + 1));
                let all = vec![V::Null, first, V::Null, second];
                (list(null(T::Html)), V::List(all))
            }
            3 => {
                let second = html(self.page(depth + 1));
                let all = [V::List(vec![first]), V::List(vec![]), V::List(vec![second])];
                (list(list(T::Html)), V::List(all.into()))
            }
            _ => (T::Html, first),
        };
        pieces.push(nodes(ty, v));
    }

    /// What `Json` makes.
    fn script(&mut self, pieces: &mut Vec<Piece>) {
        let id = self.hostile();
        let (ty, v, json) = if self.random.once_in(2) {
            let all: Vec<_> = (0..self.random.below(4)).map(|_| self.hostile()).collect();
            let json: Vec<_> = all.iter().map(|s| json_text(s)).collect();
            let v = V::List(all.into_iter().map(V::Text).collect());
            (list(T::Str), v, format!("[{}]", json.join(",")))
        } else {
            let (species, height) = (self.hostile(), self.random.below(99) as i64);
            let name = json_text(&species);
            let json = format!("[{{\"height\":{height},\"species\":{name}}}]");
            let v = V::List(vec![V::Tree(species, height)]);
            (list(T::Tree), v, json)
        };
        pieces.push(nodes(T::Html, V::Script(id.clone(), ty, Box::new(v))));
        let attributes = [("type", "application/json"), ("id", &id)];
        let attributes = attributes.map(|(name, v)| (name.to_owned(), in_quotes(v)));
        self.tokens.extend([
            Token::Start("script".into(), attributes.into()),
            Token::Json(json),
            Token::End("script".into()),
        ]);
    }

    /// An element whose content is text and nothing else.
    fn raw_text(&mut self, pieces: &mut Vec<Piece>) {
        let name = *self.random.of(&["title", "textarea"]);
        self.start(name, pieces);
        for _ in 0..self.random.below(4) {
            if self.random.once_in(3) {
                let s = self.hostile();
                pieces.push(constant(source(&s)));
                self.text(&s.replace('\0', "\u{fffd}"));
            } else {
                self.text_hole(true, pieces);
            }
        }
        self.end(name, pieces);
    }

    fn element(&mut self, depth: usize, pieces: &mut Vec<Piece>) {
        if self.random.once_in(4) {
            let name = *self.random.of(&VOID);
            self.start(name, pieces);
            return;
        }
        let name = *self.random.of(&OTHER);
        self.start(name, pieces);
        self.nodes(depth + 1, pieces);
        self.end(name, pieces);
    }

    fn end(&mut self, name: &str, pieces: &mut Vec<Piece>) {
        pieces.push(constant(format!("</{name}>")));
        self.tokens.push(Token::End(name.to_ascii_lowercase()));
    }

    /// A start tag, with attributes of the source and with holes.
    fn start(&mut self, name: &str, pieces: &mut Vec<Piece>) {
        pieces.push(constant(format!("<{name}")));
        let mut attributes: Vec<(String, String)> = Vec::new();
        for _ in 0..self.random.below(4) {
            let (name, piece, value) = self.attribute();
            // No element has two of a name.
            let key = name.to_ascii_lowercase();
            if attributes.iter().any(|(other, _)| *other == key) {
                continue;
            }
            pieces.push(piece);
            attributes.extend(value.map(|v| (key, in_quotes(&v))));
        }
        pieces.push(constant(">"));
        let name = name.to_ascii_lowercase();
        self.tokens.push(Token::Start(name, attributes));
    }

    /// An attribute: its name, its piece, and the value that is read, if it is
    /// there at all.
    fn attribute(&mut self) -> (&'static str, Piece, Option<String>) {
        use AttributeKind as K;
        let of = |name: &str, kind, ty, v| Piece::Attribute(name.into(), kind, None, ty, v);
        match self.random.below(10) {
            0 => {
                let (name, s) = (*self.random.of(&PLAIN), self.hostile());
                let written = source(&s).replace('"', "&quot;");
                (name, constant(format!(" {name}=\"{written}\"")), Some(s))
            }
            1 => {
                let name = *self.random.of(&FLAGS);
                let there = self.random.once_in(2);
                let piece = of(name, K::Flag, T::Bool, V::Bool(there));
                (name, piece, there.then(String::new))
            }
            2 | 3 => {
                let name = *self.random.of(&ADDRESSES);
                let url = self.random.once_in(2);
                let ty = if url { T::Url } else { T::Path };
                if self.random.once_in(6) {
                    return (name, of(name, K::Address, null(ty), V::Null), None);
                }
                let s = self.address(url);
                let piece = of(name, K::Address, null(ty), text(s.clone()));
                (name, piece, Some(s))
            }
            4 => {
                let (verb, method) = *self.random.of(&[
                    (Verb::Put, "put"),
                    (Verb::Patch, "patch"),
                    (Verb::Delete, "delete"),
                ]);
                if self.random.once_in(4) {
                    let (file, address) = *self.random.of(&ASSETS);
                    let piece = Piece::Asset("action".into(), K::Action(verb), file.into());
                    return ("action", piece, Some(with_method(address, method)));
                }
                let url = self.random.once_in(2);
                let ty = if url { T::Url } else { T::Path };
                let s = self.address(url);
                let expected = with_method(&s, method);
                let piece = of("action", K::Action(verb), ty, V::Text(s));
                ("action", piece, Some(expected))
            }
            5 => {
                let all: Vec<_> = (0..self.random.below(4)).map(|_| self.hostile()).collect();
                let v = V::List(all.iter().cloned().map(V::Text).collect());
                let piece = of("class", K::Class, list(T::Str), v);
                ("class", piece, Some(all.join(" ")))
            }
            6 => {
                let (name, s) = (*self.random.of(&TRUSTED), self.hostile());
                (name, of(name, K::Raw, T::Raw, text(s.clone())), Some(s))
            }
            _ => {
                let name = *self.random.of(&PLAIN);
                let (ty, s) = self.value();
                if self.random.once_in(8) {
                    return (name, of(name, K::Plain, null(ty), V::Null), None);
                }
                (name, of(name, K::Plain, ty, text(s.clone())), Some(s))
            }
        }
    }
}

/// A text of the source between tags, as the compiler puts it into a constant.
fn source(s: &str) -> String {
    let escape = |c| match c {
        '&' => "&amp;".into(),
        '<' => "&lt;".into(),
        '>' => "&gt;".into(),
        c => String::from(c),
    };
    s.chars().map(escape).collect()
}

/// What a parser makes of a value between double quotes.
fn in_quotes(s: &str) -> String {
    one_line_feed(s).replace('\0', "\u{fffd}")
}

/// A JSON string with an escape for every character that is no letter.
fn json_text(s: &str) -> String {
    let mut out = String::from("\"");
    for unit in s.encode_utf16() {
        match u8::try_from(unit) {
            Ok(b) if b.is_ascii_alphabetic() => out.push(b.into()),
            _ => out += &format!("\\u{unit:04X}"),
        }
    }
    out + "\""
}

/// The address of a form as it is sent, with the method last in its query.
fn with_method(address: &str, method: &str) -> String {
    let (address, fragment) = match address.find('#') {
        Some(at) => address.split_at(at),
        None => (address, ""),
    };
    let query = address.split_once('?').map(|(_, query)| query);
    let joint = match query {
        None => "?",
        Some("") => "",
        Some(_) => "&",
    };
    format!("{address}{joint}_method={method}{fragment}")
}

// ── the check of a page ──────────────────────────────────────────────────────

/// Page `number`: how it is made, what it has to be read as, and whether it is
/// a document.
fn make(number: u64) -> (Page, Vec<Token>) {
    let mut maker = Maker::new(number);
    let mut made = Page::default();
    if maker.random.once_in(8) {
        made.document = true;
        maker.start("html", &mut made.pieces);
        maker.nodes(0, &mut made.pieces);
        maker.end("html", &mut made.pieces);
    } else {
        maker.nodes(0, &mut made.pieces);
    }
    // Two texts can meet in the middle of a CR LF, so this comes at the end.
    let mut tokens = maker.tokens;
    for token in &mut tokens {
        if let Token::Text(s) = token
            && s.contains('\r')
        {
            *s = one_line_feed(s);
        }
    }
    tokens.retain(|token| *token != Token::Text(String::new()));
    (made, tokens)
}

fn check(number: u64) -> Result<(), String> {
    let (page, expected) = make(number);
    inside_of(&CODECS.world, |at| {
        let made = at.page(&page);
        let html = Html::of(made.val()).ok_or("no `html`")?;
        let written = html.whole().ok_or("there are parts")?;
        if html.is_document() != page.document {
            return Err(format!("is it a document? {written:?}"));
        }
        let read = tokens(written).map_err(|e| format!("{e} of {written:?}"))?;
        let same = read.len() == expected.len()
            && read.iter().zip(&expected).all(|pair| match pair {
                (Token::Text(a), Token::Json(b)) => {
                    let (a, b) = (json_of(at, a), json_of(at, b));
                    let both = a.zip(b);
                    both.is_some_and(|(a, b)| {
                        cmp::eq(&OwnerBodies, Item::Obj(a.val()), Item::Obj(b.val())) == Ok(true)
                    })
                }
                (a, b) => a == b,
            });
        if same {
            Ok(())
        } else {
            Err(format!(
                "{written:?}\nis read as {read:?}\nand not as {expected:?}"
            ))
        }
    })
}

fn json_of<'r>(at: At<'r>, text: &str) -> Option<Owned<'r>> {
    let mut findings = Findings::new();
    let read = json::read_value(&mut at.host().cx(), 0, text.as_bytes(), &mut findings);
    read.ok()?
}

/// The check of a page, whose panic is a failure like others.
fn outcome(number: u64) -> Result<(), String> {
    let end = catch_unwind(AssertUnwindSafe(|| check(number)));
    end.unwrap_or_else(|panic| {
        let said = panic.downcast_ref::<String>().cloned();
        Err(said.unwrap_or_else(|| "a panic".into()))
    })
}

fn setting(name: &str) -> Option<u64> {
    let set = std::env::var(name).ok()?;
    Some(
        set.parse()
            .unwrap_or_else(|_| panic!("{name} is no number")),
    )
}

#[test]
fn no_hole_makes_structure() {
    if let Some(number) = setting("RYO_MARKUP_PAGE") {
        let (page, tokens) = make(number);
        println!("{page:#?}\nhas to be read as {tokens:#?}");
        outcome(number).unwrap_or_else(|wrong| panic!("page {number}: {wrong}"));
        return;
    }
    let pages = setting("RYO_MARKUP_PAGES").unwrap_or(20_000);
    let next = AtomicU64::new(0);
    let failed: Mutex<Option<(u64, String)>> = Mutex::new(None);
    thread::scope(|scope| {
        for _ in 0..thread::available_parallelism().map_or(1, |n| n.get()) {
            scope.spawn(|| {
                const TOGETHER: u64 = 256;
                loop {
                    let from = next.fetch_add(TOGETHER, Ordering::Relaxed);
                    if from >= pages {
                        return;
                    }
                    for number in from..pages.min(from + TOGETHER) {
                        if let Err(wrong) = outcome(number) {
                            next.store(pages, Ordering::Relaxed);
                            let mut failed = failed.lock().unwrap();
                            if failed.as_ref().is_none_or(|(least, _)| number < *least) {
                                *failed = Some((number, wrong));
                            }
                            return;
                        }
                    }
                }
            });
        }
    });
    if let Some((number, wrong)) = failed.into_inner().unwrap() {
        panic!("page {number} (alone with RYO_MARKUP_PAGE={number}): {wrong}");
    }
    println!("{pages} pages");
}

/// The pages have holes of every kind, and values that say something about them.
#[test]
fn the_pages_have_every_kind_of_hole() {
    fn walk(page: &Page, seen: &mut BTreeSet<String>) {
        for piece in &page.pieces {
            match piece {
                Piece::Constant(_) => {}
                Piece::Content(escape, _, ty, v) => {
                    seen.insert(format!("{escape:?}"));
                    seen.insert(format!("{ty:?}"));
                    walk_value(v, seen);
                }
                Piece::Attribute(_, kind, _, ty, v) => {
                    seen.insert(format!("{kind:?}"));
                    seen.insert(format!("{kind:?} {}", *v == V::Null));
                    seen.insert(format!("{kind:?} {ty:?}"));
                }
                Piece::Asset(_, kind, _) => _ = seen.insert(format!("file {kind:?}")),
                Piece::Deferred(_) => panic!("a page of these has no parts"),
            }
        }
    }
    fn walk_value(v: &V, seen: &mut BTreeSet<String>) {
        match v {
            V::Html(page) => walk(page, seen),
            V::List(all) => all.iter().for_each(|v| walk_value(v, seen)),
            V::Script(..) => _ = seen.insert("script".into()),
            _ => {}
        }
    }
    let mut seen = BTreeSet::new();
    let mut names = BTreeSet::new();
    let mut hostile = BTreeSet::new();
    for number in 0..5000 {
        let (page, tokens) = make(number);
        walk(&page, &mut seen);
        for token in tokens {
            match token {
                Token::Start(name, attributes) => {
                    names.insert(name);
                    for (_, value) in attributes {
                        hostile.extend(HOSTILE.into_iter().filter(|s| value.contains(s)));
                    }
                }
                Token::Text(s) => {
                    hostile.extend(HOSTILE.into_iter().filter(|h| s.contains(h)));
                }
                _ => {}
            }
        }
    }
    let kinds = [
        "Address false",
        "Address true",
        "Flag false",
        "Class false",
        "Plain false",
        "Plain true",
        "Raw false",
        "Action(Put)",
        "Action(Patch)",
        "Action(Delete)",
        "file Action(Put)",
        "Text",
        "Markup",
        "script",
        "List(Null(List(Str)))",
        "List(List(Html))",
        "List(Null(Html))",
    ];
    for kind in kinds {
        assert!(seen.contains(kind), "no {kind} in {seen:?}");
    }
    for ty in TEXTS {
        assert!(seen.contains(&format!("Plain {ty:?}")), "no {ty:?}");
        assert!(seen.contains(&format!("{ty:?}")), "no {ty:?}");
    }
    for name in { VOID.iter() }
        .chain(&OTHER)
        .chain(&["title", "textarea", "script", "html"])
    {
        assert!(names.contains(&name.to_ascii_lowercase()), "no {name}");
    }
    // A parser gives back no CR.
    for sign in HOSTILE.iter().filter(|s| !s.contains('\r')) {
        assert!(hostile.contains(sign), "no {sign:?}");
    }
}
