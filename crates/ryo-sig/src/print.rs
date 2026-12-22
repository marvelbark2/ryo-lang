//! The canonical text of a manifest file.
//!
//! Printing writes every header, entry and detail line in the one form the
//! parser accepts, and copies comment, doc and blank lines as they were written
//! (with `\n` line breaks). So for a file with `\n` line breaks,
//! `parse(f, t)?.to_string() == t`; for one with `\r\n`, the result differs
//! only in its line breaks.

use super::model::{
    Definition, Entry, Function, Implementation, Kind, Mark, Module, NameList, Namespace, Type,
};
use std::fmt;

/// Writes comment, doc and blank lines, ending each with `\n`.
fn trivia(f: &mut fmt::Formatter<'_>, text: &str) -> fmt::Result {
    for line in text.split_inclusive('\n') {
        let line = line.strip_suffix('\n').unwrap_or(line);
        let line = line.strip_suffix('\r').unwrap_or(line);
        f.write_str(line)?;
        f.write_str("\n")?;
    }
    Ok(())
}

fn names(f: &mut fmt::Formatter<'_>, list: NameList<'_>) -> fmt::Result {
    if list.is_empty() {
        return f.write_str("none");
    }
    for (i, n) in list.iter().enumerate() {
        if i > 0 {
            f.write_str(", ")?;
        }
        f.write_str(n)?;
    }
    Ok(())
}

impl fmt::Display for Implementation<'_> {
    /// `native <symbol>`, `prelude` or `builtin`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Implementation::Native { symbol } => write!(f, "native {symbol}"),
            Implementation::Prelude => f.write_str("prelude"),
            Implementation::Builtin => f.write_str("builtin"),
        }
    }
}

impl fmt::Display for Kind {
    /// The value of a `kind` line, such as `data noencode`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Kind::Data { encodable: true } => "data",
            Kind::Data { encodable: false } => "data noencode",
            Kind::Handle => "handle",
            Kind::Function => "function",
        })
    }
}

impl fmt::Display for Mark {
    /// The mark as a `marks` line writes it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl fmt::Display for Namespace<'_> {
    /// The header line without its line break: `module std.<name>` or
    /// `prelude <label>`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Namespace::Module { path } => write!(f, "module {path}"),
            Namespace::Prelude { label } => write!(f, "prelude {label}"),
        }
    }
}

impl fmt::Display for Function<'_> {
    /// The entry's four or five lines, without what stands before it and
    /// without a final line break.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}\n    effects {}\n    errors ",
            self.declaration, self.effects
        )?;
        names(f, self.errors)?;
        if !self.marks.is_empty() {
            f.write_str("\n    marks")?;
            for mark in self.marks.iter() {
                write!(f, " {mark}")?;
            }
        }
        write!(f, "\n    {}", self.implementation)
    }
}

impl fmt::Display for Type<'_> {
    /// The three lines of an opaque type, or the one line of a definition,
    /// without what stands before it and without a final line break.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.declaration)?;
        if let Definition::Opaque(kind) = self.definition {
            write!(f, "\n    kind {kind}")?;
        }
        if let Some((implementation, _)) = self.implementation {
            write!(f, "\n    {implementation}")?;
        }
        Ok(())
    }
}

impl fmt::Display for Entry<'_> {
    /// The entry's lines, without what stands before it and without a
    /// final line break.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Entry::Function(x) => x.fmt(f),
            Entry::Type(x) => x.fmt(f),
        }
    }
}

impl fmt::Display for Module<'_> {
    /// The whole file in canonical form.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        trivia(f, self.leading)?;
        writeln!(f, "{}", self.namespace)?;
        for e in &self.entries {
            trivia(f, e.leading())?;
            writeln!(f, "{e}")?;
        }
        trivia(f, self.trailing)
    }
}
