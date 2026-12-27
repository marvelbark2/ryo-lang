//! Reads a small program into the form that the checker hands on.
//!
//! This is no parser of Ryo, and no checker. It takes sources that are known to
//! be right and builds the nodes along the text, so that every span names what
//! it says. Types go down into an expression where one is expected, and the
//! conversions of §5.11 are put where the checker puts them. The program is then
//! verified, so a mistake here is a panic and not a wrong test.
//!
//! What differs from the language:
//!
//! - `x!` says that a value is not `null` here. The checker finds that out.
//! - A function without a written result yields nothing, and a `let` at the top
//!   has its type written.
//! - A type parameter is what the first argument that has it says, else what is
//!   expected.

mod decls;
mod exprs;
mod parse;
mod pats;
mod tokens;
mod types;

use ryo_base::{FileId, SourceDb, Span, Symbol, TextRange};
use ryo_sema::hir::fixtures::{EntryFacts, Fixture, complete};
use ryo_sema::hir::{
    Body, BodyBuilder, BodyKind, BodyOwner, LibraryEntry, LocalId, Program, ProgramBuilder,
};
use ryo_sema::ty::{DefId, EntryRef, Ty, Types};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::rc::Rc;
use tokens::token;

/// Reads a program with this library, and adds what [`complete`] does.
pub fn read(name: &'static str, library: &str, text: &str) -> Fixture {
    complete(plain(name, library, text))
}

/// Reads a program with this library: no literal has its value, and no body says
/// whether it can wait.
pub fn plain(name: &'static str, library: &str, text: &str) -> Fixture {
    let mut db = SourceDb::new();
    let mut texts: Vec<Rc<str>> = Vec::new();
    let mut files = Vec::new();
    let library = named_in(library, text);
    for (name, text) in [("library.ryo", library.as_str()), ("main.ryo", text)] {
        files.push(db.add(name, text).expect("a source"));
        texts.push(text.into());
    }
    let mut reader = Reader {
        text: Rc::clone(&texts[0]),
        texts,
        files,
        file: 0,
        at: 0,
        p: ProgramBuilder::new(),
        defs: BTreeMap::new(),
        params: BTreeMap::new(),
        owner: None,
        entries: Vec::new(),
        spots: Vec::new(),
        todo: VecDeque::new(),
        done: HashSet::new(),
        b: None,
        kind: BodyKind::Function,
        scope: Vec::new(),
        result: None,
        no_block: false,
        in_arm: false,
    };
    reader.declarations();
    reader.bodies();
    // Where the nodes stand, for a program that does not hold.
    let of_body = |body: &Body| {
        (
            body.span,
            body.exprs().iter().map(|(_, ex)| ex.span).collect(),
        )
    };
    let bodies = reader.program().bodies().iter().map(|(_, body)| body);
    let mut spans: Vec<(Span, Vec<Span>)> = bodies.map(of_body).collect();
    spans.sort_by_key(|(span, _)| (span.file, span.range.start()));
    let program = match reader.p.finish() {
        Ok(program) => program,
        Err(errors) => {
            let text = |span: Span| db.file(span.file).slice(span.range).unwrap_or_default();
            let told = format!("{errors:?}");
            for (n, (span, exprs)) in spans.iter().enumerate() {
                if !told.contains(&format!("BodyId({n})")) {
                    continue;
                }
                println!("body {n}: {}", text(*span));
                for (n, span) in exprs.iter().enumerate() {
                    println!("  {n}: {}", text(*span));
                }
            }
            panic!("{name}: {errors:?}")
        }
    };
    let facts = reader.entries.into_iter().map(|entry| entry.facts);
    Fixture {
        name,
        sources: db,
        program,
        library: facts.collect(),
        assets: &[],
    }
}

/// The library with blanks in place of each line that the program does not
/// lead to, so that its code is not in the way.
fn named_in(library: &str, text: &str) -> String {
    let words = |text: &str| -> Vec<String> {
        let words = text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'));
        words.map(str::to_owned).collect()
    };
    let mut named: HashSet<String> = HashSet::new();
    let mut pending = words(text);
    // Only a `require` that names no error throws this one.
    let is_bare =
        |line: &str| line.trim_start().starts_with("require ") && !line.contains(" else ");
    if text.lines().any(is_bare) {
        pending.push("Forbidden".to_owned());
    }
    let behind = [
        ("route", "Response"),
        ("route", "Path"),
        ("catch", "Error"),
        ("catch", "Forbidden"),
        ("require", "Invalid"),
        ("parse", "Invalid"),
        ("re", "Regex"),
        ("cron", "Cron"),
        ("request", "Request"),
    ];
    // For each line the name that it declares, and all its words.
    let lines = library.lines().map(|line| {
        let words = words(line);
        let first = words.first().map_or("", String::as_str);
        let is_declared = ["type", "enum", "error", "opaque", "fn"].contains(&first);
        let name = words.get(usize::from(is_declared)).cloned();
        (name, words)
    });
    let lines: Vec<(Option<String>, Vec<String>)> = lines.collect();
    let mut is_kept = vec![false; lines.len()];
    while let Some(word) = pending.pop() {
        if !named.insert(word.clone()) {
            continue;
        }
        let more = behind.iter().filter(|(by, _)| *by == word);
        pending.extend(more.map(|(_, name)| (*name).to_owned()));
        for (n, (name, words)) in lines.iter().enumerate() {
            if name.as_ref() == Some(&word) && !is_kept[n] {
                is_kept[n] = true;
                pending.extend(words.iter().cloned());
            }
        }
    }
    let lines = library.lines().zip(is_kept).map(|(line, is_kept)| {
        if is_kept || line.starts_with("prelude ") || line.starts_with("module ") {
            line.to_owned()
        } else {
            " ".repeat(line.len())
        }
    });
    lines.collect::<Vec<_>>().join("\n")
}

/// Where the text of a body is.
#[derive(Clone)]
struct Spot {
    owner: BodyOwner,
    def: Option<DefId>,
    kind: BodyKind,
    file: usize,
    start: usize,
    end: usize,
    params: Vec<(Symbol, Ty, Span, ryo_sema::hir::LocalOrigin)>,
    expected: Option<Ty>,
}

/// An entry of the library.
struct Entry {
    /// How it is called: `len`, or `log.info`.
    name: String,
    entry: EntryRef,
    known: LibraryEntry,
    facts: EntryFacts,
}

struct Reader {
    texts: Vec<Rc<str>>,
    files: Vec<FileId>,
    file: usize,
    text: Rc<str>,
    at: usize,
    p: ProgramBuilder,
    /// What has a name, without that of its module.
    defs: BTreeMap<String, DefId>,
    /// The type parameters in reach.
    params: BTreeMap<String, Ty>,
    owner: Option<DefId>,
    entries: Vec<Entry>,
    spots: Vec<Spot>,
    todo: VecDeque<(usize, Vec<Ty>)>,
    done: HashSet<(BodyOwner, Vec<Ty>)>,
    b: Option<BodyBuilder>,
    kind: BodyKind,
    scope: Vec<(String, LocalId)>,
    /// What `return` gives.
    result: Option<Ty>,
    /// Whether a `{` belongs to what is around the expression.
    no_block: bool,
    /// Whether a line that begins with a dot begins the next arm.
    in_arm: bool,
}

impl Reader {
    fn types(&mut self) -> &mut Types {
        self.p.types_mut()
    }

    fn ty_table(&self) -> &Types {
        self.p.types()
    }

    fn program(&self) -> &Program {
        self.p.program()
    }

    fn b(&mut self) -> &mut BodyBuilder {
        self.b.as_mut().expect("a body")
    }

    fn show(&self, name: Symbol) -> &str {
        self.p.types().text(name)
    }

    fn span(&self, start: usize, end: usize) -> Span {
        let range = TextRange::new(start as u32, end as u32);
        Span::new(self.files[self.file], range)
    }

    /// The place of the next token.
    fn here(&self) -> usize {
        token(&self.text, self.at).1
    }

    fn go_to(&mut self, file: usize, at: usize) {
        self.file = file;
        self.text = Rc::clone(&self.texts[file]);
        self.at = at;
    }
}
