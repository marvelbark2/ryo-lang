//! What the `use` lines of all files bring in (§4.5(2)).

use super::collect::UseLine;
use super::report::{self, Fixed};
use super::scope::{FileAt, Scopes, Used};
use super::table::{Item, Lookup, Missing, Resolution};
use crate::hir::{ContextRef, DefKind, HeaderRef, ProgramBuilder, Target, UseDecl, UseModule};
use crate::ty::{DefId, Id, Name};
use ryo_base::{Diagnostic, Span, Symbol, TextRange, codes};

/// A name that a `use` without a mistake brings into its file.
#[derive(Debug, Clone, Copy)]
pub(super) struct Brought {
    pub(super) file: FileAt,
    pub(super) name: Name,
    pub(super) item: Item,
}

/// What [`resolve`] finds.
#[derive(Debug, Default)]
pub(super) struct Uses {
    /// What the words of the lines stand for, by file and offset; the files
    /// in order.
    pub(super) words: Vec<(FileAt, u32, Resolution)>,
    pub(super) brought: Vec<Brought>,
}

/// Resolves every `use`: writes down what it declares, gives its file the
/// names, and reports what is wrong with it.
///
/// A path sees no other `use`, so the order of the lines counts only where
/// two of one file bring in one name.
pub(super) fn resolve(
    lines: &[UseLine],
    scopes: &mut Scopes,
    program: &mut ProgramBuilder,
    diagnostics: &mut Vec<Diagnostic>,
) -> Uses {
    let mut found = Uses::default();
    for line in lines {
        let decl = &scopes.decls[line.decl];
        let mut one = OneUse {
            from: decl.file,
            unparsed: decl.syntax.unparsed,
            scopes,
            program,
            diagnostics,
            found: &mut found,
        };
        one.resolve(line);
    }
    found
}

struct OneUse<'a> {
    from: FileAt,
    /// Whether the parser found a mistake in the line: then nothing is said
    /// about its names.
    unparsed: bool,
    scopes: &'a mut Scopes,
    program: &'a mut ProgramBuilder,
    diagnostics: &'a mut Vec<Diagnostic>,
    found: &'a mut Uses,
}

impl OneUse<'_> {
    fn text(&self, name: Symbol) -> &str {
        self.program.types().text(name)
    }

    fn report(&mut self, report: Diagnostic) {
        if !self.unparsed {
            self.diagnostics.push(report);
        }
    }

    fn note(&mut self, name: Name, item: Item) {
        let start = name.span.range.start();
        let word = (self.from, start, Resolution::Item(item));
        self.found.words.push(word);
    }

    fn resolve(&mut self, line: &UseLine) {
        let mut at = Item::Error;
        for (n, &name) in line.path.iter().enumerate() {
            at = if n == 0 {
                self.head(name)
            } else {
                self.step(at, line.path[n - 1], name)
            };
            self.note(name, at);
        }
        if !line.whole {
            at = Item::Error;
        }
        // A directory without files has nothing to bring in.
        if let (Item::Step(_), Some(last)) = (at, line.path.last()) {
            let text = self.text(last.symbol);
            let message = format!("the directory `{text}` has no source files, so it is no module");
            self.report(report::bad_use(last.span, message));
            at = Item::Error;
            self.found.words.pop();
            self.note(*last, at);
        }

        let names = match &line.names {
            None => {
                // Of a path that breaks off, the name that it was to bring
                // is not there.
                if let Some(&last) = line.path.last().filter(|_| line.whole) {
                    self.bring(last, at);
                }
                None
            }
            Some(names) => {
                let mut refs = Vec::with_capacity(names.len());
                for &name in names {
                    let item = self.member(at, line.path.last(), name);
                    self.note(name, item);
                    self.bring(name, item);
                    self.targets(name, item, &mut refs);
                }
                Some(refs)
            }
        };
        let module = match at {
            Item::Module(module) => UseModule::Module(module),
            Item::Package(package) => {
                let root = self.scopes.packages[package.index() + 1].root;
                match self.scopes.dirs[root].item {
                    Item::Module(module) => UseModule::Module(module),
                    _ => UseModule::Error,
                }
            }
            Item::LibraryModule(path) => UseModule::Library(path),
            Item::Std => UseModule::Library(self.scopes.standard.words.std),
            _ => UseModule::Error,
        };
        let def = self.scopes.decls[line.decl].syntax.def;
        let path = self.path(line, def);
        let decl = UseDecl {
            path,
            module,
            names,
        };
        self.program.set_kind(def, DefKind::Use(decl));
    }

    /// The path as written. That of a line that breaks off before it stands
    /// at the end of the line.
    fn path(&mut self, line: &UseLine, def: DefId) -> Name {
        let texts: Vec<&str> = line.path.iter().map(|one| self.text(one.symbol)).collect();
        let text = texts.join(".");
        let whole = self.program.program().def(def).span;
        let span = match (line.path.first(), line.path.last()) {
            (Some(first), Some(last)) => {
                let range = TextRange::new(first.span.range.start(), last.span.range.end());
                Span::new(whole.file, range)
            }
            _ => Span::empty(whole.file, whole.range.end()),
        };
        Name {
            symbol: self.program.name(&text),
            span,
        }
    }

    fn head(&mut self, name: Name) -> Item {
        if let Some(item) = self.scopes.head(self.from, name.symbol, false) {
            return item;
        }
        if self.scopes.missing(self.from, name.symbol).is_mistake(true) {
            let text = self.text(name.symbol);
            let message = format!("no module or package called `{text}` is known here");
            self.report(report::bad_use(name.span, message));
        }
        Item::Error
    }

    /// The next part of a path.
    fn step(&mut self, within: Item, before: Name, name: Name) -> Item {
        if within == Item::Error {
            return Item::Error;
        }
        if let Some(item) = self.scopes.module_in(self.from, within, name.symbol) {
            return item;
        }
        let (text, before) = (self.text(name.symbol), self.text(before.symbol));
        let report = match self.scopes.member(self.from, within, name.symbol) {
            Lookup::Found(_) => {
                let message = format!("`{text}` in `{before}` is no module");
                let hint = format!("to bring in a declaration, write `{before}.{{ {text} }}`");
                report::bad_use(name.span, message).with_hint(hint)
            }
            Lookup::Nothing(Missing::Unread) => return Item::Error,
            Lookup::Hidden(_) | Lookup::Nothing(_) => {
                let message = format!("there is no module `{text}` in `{before}`");
                report::bad_use(name.span, message)
            }
        };
        self.report(report);
        Item::Error
    }

    /// What a name in the braces stands for.
    fn member(&mut self, within: Item, path: Option<&Name>, name: Name) -> Item {
        if within == Item::Error {
            return Item::Error;
        }
        let found = self.scopes.member(self.from, within, name.symbol);
        let text = self.text(name.symbol);
        let module = path.map_or("", |path| self.text(path.symbol));
        let report = match found {
            Lookup::Found(item) if item.is_module() => {
                let message = format!("`{text}` is a module, which cannot stand in the braces");
                let hint = format!("write `use {module}.{text}` on a line of its own");
                report::bad_use(name.span, message).with_hint(hint)
            }
            Lookup::Found(item) => return item,
            Lookup::Hidden(def) => {
                let decl = &self.scopes.decls[self.scopes.by_def[&def]];
                let code = codes::NAM0009;
                report::hidden(code, name.span, text, self.scopes, self.from, decl)
            }
            Lookup::Nothing(Missing::Unread) => return Item::Error,
            Lookup::Nothing(_) => report::bad_use(name.span, format!("`{module}` has no `{text}`")),
        };
        self.report(report);
        Item::Error
    }

    /// What the header of the `use` says about a name.
    fn targets(&self, name: Name, item: Item, refs: &mut Vec<HeaderRef>) {
        let mut push = |target| refs.push(HeaderRef { name, target });
        match item {
            Item::Functions(set) => {
                for &def in self.scopes.functions_in(set) {
                    push(Target::Def(def));
                }
            }
            Item::LibraryFunctions(set) => {
                push(Target::Entry(self.scopes.standard.entries(set)[0]));
            }
            Item::Def(def) | Item::Context(ContextRef::Def(def)) => push(Target::Def(def)),
            // `Deferred` is no entry of the library, so a header has no way
            // to name it; the file still knows it by its name.
            _ => push(Target::Error),
        }
    }

    /// Gives the file a name, unless it has it already.
    fn bring(&mut self, name: Name, item: Item) {
        let file = &self.scopes.files[self.from];
        // What a module declares under such a name has its own report, and
        // the name keeps its meaning.
        if Fixed::of(self.scopes.standard.words, name.symbol).is_some() {
            return;
        }
        let used = file.uses.get(&name.symbol).copied();
        let declared = self.scopes.dirs[file.dir].names.get(&name.symbol);
        let declared = declared.and_then(|group| {
            let first = &self.scopes.decls[group.decls[0]];
            first.name.map(|name| name.span)
        });
        if item != Item::Error {
            let text = self.text(name.symbol);
            let good = used.filter(|used| used.item != Item::Error);
            let other = match (declared, good) {
                (Some(span), _) => Some((format!("this module declares `{text}` itself"), span)),
                (None, Some(used)) => {
                    let message = format!("another `use` of this file brings in `{text}`");
                    Some((message, used.span))
                }
                (None, None) => None,
            };
            if let Some((message, span)) = other {
                let report = report::bad_use(name.span, message).with_related(span, "that one");
                self.report(report);
                if used.is_none() {
                    self.add(name, item);
                }
                return;
            }
        }
        if used.is_none_or(|used| used.item == Item::Error) {
            self.add(name, item);
        }
        if !self.unparsed {
            let file = self.from;
            self.found.brought.push(Brought { file, name, item });
        }
    }

    fn add(&mut self, name: Name, item: Item) {
        let used = Used {
            item,
            span: name.span,
        };
        self.scopes.files[self.from].uses.insert(name.symbol, used);
    }
}
