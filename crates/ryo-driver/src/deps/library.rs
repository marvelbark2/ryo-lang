//! What the packages of an application may declare (§25.5(4), §25.5(5)): the
//! pass over the declarations of the libraries, and the one over the stored
//! names of all tables.
//!
//! Whoever reads an application finds in it every address that answers and
//! every clock that starts something; no library adds one behind its back. A
//! library is held to this wherever it is checked, on its own as well: it is
//! the library that has to change. §25.5(4) has two lists, and some kinds of
//! declarations are in neither: that those are allowed is an interim reading.

use crate::check::View;
use crate::config::{Outline, PackageKind};
use ryo_base::{Diagnostic, FileId, Span, codes};
use ryo_sema::package::PackageFiles;
use ryo_syntax::ast::{AstNode, AstToken, Item, JobDecl, RecEntry};
use ryo_syntax::kinds::SyntaxKind;
use ryo_syntax::tree::{NodeId, SyntaxNode, SyntaxToken};
use std::collections::{BTreeMap, BTreeSet};

/// The option that makes a job run by itself.
const EVERY: &str = "every";

/// The pass over what the packages declare.
pub fn check(view: &View<'_>, found: &mut Vec<Diagnostic>) {
    let application = (view.outline, view.files);
    let others = view
        .dependencies
        .iter()
        .map(|one| (&one.outline, &one.files));
    let is_library = |outline: &Outline| {
        // If the kind could not be read, nothing is known.
        let kind = outline.kind.as_ref();
        kind.is_some_and(|kind| kind.value == PackageKind::Lib)
    };
    let all = [application].into_iter().chain(others);
    let libraries: Vec<&PackageFiles> = all
        .filter(|(outline, _)| is_library(outline))
        .map(|(_, files)| files)
        .collect();
    if !libraries.is_empty() {
        let unparsed = view.names.declarations().filter(|one| one.unparsed);
        let unparsed = unparsed.map(|one| (one.file, one.node)).collect();
        for files in libraries {
            of_the_application(files, &unparsed, found);
        }
    }
    clashes(stored_tables(view), found);
}

/// Reports what only an application may declare.
fn of_the_application(
    files: &PackageFiles,
    unparsed: &BTreeSet<(FileId, NodeId)>,
    found: &mut Vec<Diagnostic>,
) {
    for file in files.files() {
        let root = SyntaxNode::new_root(file.tree.clone());
        // What stands in a group belongs to the group, which is one mistake.
        for item in root.children().filter_map(Item::cast) {
            let Some(declaration) = item.syntax().children().next() else {
                continue;
            };
            let first = || declaration.first_token();
            let (what, at) = match declaration.kind() {
                SyntaxKind::ROUTE_DECL => ("a route", first()),
                SyntaxKind::GROUP_DECL => ("a group of routes", first()),
                SyntaxKind::ON_DECL => ("an `on` handler", first()),
                SyntaxKind::JOB_DECL => ("a job with a schedule", schedule(&declaration)),
                _ => continue,
            };
            let Some(at) = at else {
                continue;
            };
            if unparsed.contains(&(file.file, declaration.id())) {
                continue;
            }
            let message = format!("a library declares {what}, which only an application may");
            let hint = if declaration.kind() == SyntaxKind::JOB_DECL {
                "leave the schedule out, and let the application declare a job that has it"
            } else {
                "declare a function here, and let the application declare what calls it"
            };
            let span = Span::new(file.file, at.text_range());
            found.push(Diagnostic::new(codes::DEP0022, span, message).with_hint(hint));
        }
    }
}

/// Where a job says when it runs by itself, if it does. A record that is
/// spread into its options says nothing here: what is in it is not known.
fn schedule(declaration: &SyntaxNode) -> Option<SyntaxToken> {
    let options = JobDecl::cast(declaration.clone())?.options()?.record()?;
    let mut labels = options.entries().filter_map(|entry| match entry {
        RecEntry::Node(entry) => Some(entry.label()?.syntax().clone()),
        // `with { every }` stands for `with { every: every }`.
        RecEntry::Lower(name) => Some(name),
    });
    labels.find(|label| label.text() == EVERY)
}

/// A table with the name that it has in the database.
#[derive(Debug, Clone)]
struct StoredTable {
    /// Its package, by its place in the program.
    package: usize,
    name: String,
    /// Where the source says so.
    at: Span,
}

/// The tables of all packages, with their stored names.
///
/// There are none yet. What the stored name of a table is, is a rule of its
/// own that is not implemented, and a guess would refuse programs that are
/// right. When it is there, this is the one place that has to know.
fn stored_tables(_view: &View<'_>) -> Vec<StoredTable> {
    Vec::new()
}

/// Reports each table that has the stored name of a table of a package before
/// its own. Two tables of one package are the matter of whoever checks tables.
fn clashes(mut tables: Vec<StoredTable>, found: &mut Vec<Diagnostic>) {
    tables.sort_by_key(|one| (one.package, one.at.file, one.at.start()));
    let mut first: BTreeMap<String, StoredTable> = BTreeMap::new();
    for one in tables {
        let Some(before) = first.get(&one.name) else {
            first.insert(one.name.clone(), one);
            continue;
        };
        if before.package == one.package {
            continue;
        }
        let name = one.name.escape_debug();
        let message = format!("another package of this application stores a table as `{name}` too");
        let report = Diagnostic::new(codes::DEP0023, one.at, message)
            .with_related(before.at, "this table has the name already")
            .with_hint("give one of the two tables another name");
        found.push(report);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ryo_base::{SourceDb, TextRange};

    #[test]
    fn tables_of_two_packages_cannot_have_one_name() {
        let mut sources = SourceDb::new();
        let mut file = |name: &str| sources.add(name, "0123456789").unwrap();
        let (a, b, c) = (file("a"), file("b"), file("c"));
        let table = |package: usize, name: &str, file: FileId, start: u32| StoredTable {
            package,
            name: name.to_owned(),
            at: Span::new(file, TextRange::new(start, start + 1)),
        };
        let found = |tables: &[StoredTable]| {
            let mut found = Vec::new();
            clashes(tables.to_vec(), &mut found);
            let place = |span: Span| (span.file, span.start());
            let about = |one: &Diagnostic| {
                assert_eq!(one.rule(), "R-25.5-5");
                (place(one.span()), place(one.related()[0].span))
            };
            found.iter().map(about).collect::<Vec<_>>()
        };
        assert_eq!(found(&[]), []);
        // One name in one package, and other names, are none of its business.
        let fine = [
            table(0, "a", a, 0),
            table(0, "a", a, 5),
            table(1, "b", b, 0),
        ];
        assert_eq!(found(&fine), []);
        // The later package has the report, whatever the order of the list.
        let two = [table(1, "a", b, 3), table(0, "a", a, 5)];
        assert_eq!(found(&two), [((b, 3), (a, 5))]);
        // Each that comes later has one, with the first of all related.
        let many = [
            table(2, "a", c, 7),
            table(1, "a", b, 3),
            table(2, "a", c, 1),
            table(0, "a", a, 5),
            table(0, "a", a, 2),
        ];
        let expected = [((b, 3), (a, 2)), ((c, 1), (a, 2)), ((c, 7), (a, 2))];
        assert_eq!(found(&many), expected);
        // Two of one later package clash with the first package, not with
        // each other.
        let later = [table(1, "a", b, 3), table(1, "a", b, 6)];
        assert_eq!(found(&later), []);
    }
}
