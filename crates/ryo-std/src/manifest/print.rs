//! The canonical text of a manifest file.
//!
//! Printing writes every header, entry and detail line in the one form the
//! parser accepts, and copies comment and blank lines as they were written
//! (with `\n` line breaks). So for a file with `\n` line breaks,
//! `parse(f, t)?.to_string() == t`; for one with `\r\n`, the result differs
//! only in its line breaks.

use super::model::{Entry, Function, Implementation, Module, NameList, Namespace, Type};
use std::fmt;

/// Writes comment and blank lines, ending each with `\n`.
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
    /// `native <symbol>` or `prelude`.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Implementation::Native { symbol } => write!(f, "native {symbol}"),
            Implementation::Prelude => f.write_str("prelude"),
        }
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
    /// The entry's four lines, without the comments before it and without a
    /// final line break.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "fn {}{}\n    effects {}\n    errors ",
            self.full_name, self.signature, self.effects
        )?;
        names(f, self.errors)?;
        write!(f, "\n    {}", self.implementation)
    }
}

impl fmt::Display for Type<'_> {
    /// The entry's two lines, without the comments before it and without a
    /// final line break.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "type {}", self.name)?;
        if !self.params.is_empty() {
            f.write_str("<")?;
            for (i, p) in self.params.iter().enumerate() {
                if i > 0 {
                    f.write_str(", ")?;
                }
                f.write_str(p)?;
            }
            f.write_str(">")?;
        }
        if let Some(def) = self.definition {
            write!(f, " = {def}")?;
        }
        write!(f, "\n    {}", self.implementation)
    }
}

impl fmt::Display for Entry<'_> {
    /// The entry's lines, without the comments before it and without a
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
