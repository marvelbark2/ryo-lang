//! What the tests here share.

use ryo_base::TextRange;
use ryo_sema::sig::{SignatureError, SignatureErrorKind, Signatures};
use ryo_sig::{EntryId, Library, Namespace};
use ryo_syntax::ast::{AstElement, Type};
use ryo_syntax::tree::SyntaxElement;

/// The text of `ty`, without the white space before it.
pub fn written(ty: &Type) -> String {
    match ty.syntax_element() {
        SyntaxElement::Node(node) => node.text().to_owned(),
        SyntaxElement::Token(token) => token.text().to_owned(),
    }
}

/// The types that the fixtures name: one of each sort, and aliases of them.
pub const TYPES: &str = "\
prelude types

type Reel
    kind handle
    native t_reel

type Bobbin<T>
    kind data
    native t_bobbin

type Yarn { colour: str, length: int }

type Dyed { length: int, colour: str }

type Pair<A, B> { left: A, right: B }

error Snapped(at: int) -> 409

enum Knot { loose, tied(times: int) }

enum Fibre { wool, linen }

type Pattern = str(re\"[a-z|]+\")

type Count = int

type Weave = Fibre

type Spare = Reel

type Spares = Spare

type Same<T> = T

type Skeins = [Yarn]

type Lost = Reel?

type Dye = (Yarn) -> Yarn

type Ply = { strands: int }

type Wound = (Reel)

type Ring = Rung

type Rung = Ring

type Coil<T> = Coil<[T]>

type Nowhere = Missing
";

/// The detail lines of an entry that `symbol` implements.
pub fn native(symbol: &str) -> String {
    format!("    effects none\n    errors none\n    native {symbol}\n")
}

/// The detail lines of an entry written in the prelude.
pub const PRELUDE: &str = "    effects none\n    errors none\n    prelude\n";

/// The library of `files`, each a name and a text.
#[track_caller]
pub fn library<'a>(files: &[(&'a str, &'a str)]) -> Library<'a> {
    Library::parse(files.iter().copied()).unwrap_or_else(|e| panic!("ryo-sig refuses: {e}"))
}

/// A part of the prelude, `t`, whose one entry, in line 3, is `line`.
pub fn part(line: &str) -> String {
    format!("prelude t\n\n{line}\n{}", native("t_entry"))
}

/// The entry `name` of the part `t`, the first of that name.
pub fn id(name: &str) -> EntryId<'_> {
    EntryId {
        part: Namespace::Prelude { label: "t" },
        name,
        overload: 0,
    }
}

/// The error of the one entry of `text` (a part `t`), read beside [`TYPES`].
#[track_caller]
fn error_of(text: &str) -> SignatureError {
    let library = library(&[("t.sig", text), ("types.sig", TYPES)]);
    let read = Signatures::new(&library);
    let error = read
        .signatures()
        .filter(|(id, _)| id.part == Namespace::Prelude { label: "t" })
        .find_map(|(_, read)| read.err().cloned());
    error.unwrap_or_else(|| panic!("accepted:\n{text}"))
}

/// Splits a line at the `»` that marks the place of its fault: the line
/// without it, and the column, from 1.
#[track_caller]
fn marked(line: &str) -> (String, u32) {
    let (before, after) = line.split_once('»').expect("a marked place");
    let column = u32::try_from(before.chars().count()).unwrap() + 1;
    (format!("{before}{after}"), column)
}

/// Asserts that the entry `line` with these detail lines is refused with
/// `kind` at its `»`.
#[track_caller]
pub fn refused_with(line: &str, details: &str, kind: &SignatureErrorKind) {
    let (line, column) = marked(line);
    let text = format!("prelude t\n\n{line}\n{details}");
    let error = error_of(&text);
    assert_eq!(
        (error.kind(), error.line(), error.column()),
        (kind, 3, column),
        "{line}\n{error}"
    );
    assert_eq!(error.file(), "t.sig");
    inside_the_line(&text, &line, error.range());
}

/// Asserts that `range` lies in the entry line `line` of `text`, on
/// boundaries of characters.
#[track_caller]
pub fn inside_the_line(text: &str, line: &str, range: TextRange) {
    let from = text.find(line).expect("the entry's line");
    assert!(
        range.start() as usize >= from && range.end() as usize <= from + line.len(),
        "{range:?} is not in {line:?}"
    );
    assert!(
        text.get(range.to_usize()).is_some(),
        "{range:?} in {line:?}"
    );
}

/// As [`refused_with`], for an entry with a native.
#[track_caller]
pub fn refused(line: &str, kind: &SignatureErrorKind) {
    refused_with(line, &native("t_entry"), kind);
}

/// Asserts that the entry `line` with these detail lines is read.
#[track_caller]
pub fn accepted_with(line: &str, details: &str) {
    let text = format!("prelude t\n\n{line}\n{details}");
    let library = library(&[("t.sig", &text), ("types.sig", TYPES)]);
    for (_, read) in Signatures::new(&library).signatures() {
        if let Err(e) = read {
            panic!("{line}\n{e}");
        }
    }
}

/// As [`accepted_with`], for an entry with a native.
#[track_caller]
pub fn accepted(line: &str) {
    accepted_with(line, &native("t_entry"));
}
