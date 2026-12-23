//! The names that name resolution leaves open: those of values in the
//! `require` lines beside a spread, which may be fields that the spread
//! brings (§4.4, §5.4(6)).

use super::report;
use super::tree::{At, Tree, is_type};
use crate::hir::{ProgramBuilder, Visibility};
use crate::names::{Candidate, FileNames, Item, Lookup, Missing, Names};
use crate::ty::DefId;
use rustc_hash::{FxHashMap, FxHashSet};
use ryo_base::{Diagnostic, FileId, Symbol};
use ryo_syntax::kinds::SyntaxKind;

/// What an open name of an invariant means.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenName {
    /// A field of the finished type.
    Field(Symbol),
    /// Something outside of the type; also the name after a `.` in a path
    /// that began with an open name. After a mistake it is [`Item::Error`].
    Item(Item),
    /// A name that is called.
    Called {
        /// The field with the name. If its type is that of a function it is
        /// what is called, and otherwise it hides nothing (§4.6(3)).
        field: Option<Symbol>,
        /// What the name is outside, if that is no function and no `let`.
        item: Option<Item>,
        /// The functions outside, as [`Names::functions`] gives them.
        functions: Vec<Candidate>,
    },
}

/// How an open name is used.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Use {
    Value,
    Called,
    /// The head of a path, with the names behind it, up to one that is
    /// called or is followed by something else. The flag says whether a call
    /// follows the last one.
    Path(Vec<At>),
}

/// The meaning of the open names of one declaration.
pub(super) struct Opened<'o> {
    pub(super) tree: &'o Tree<'o>,
    pub(super) file: &'o FileNames,
    pub(super) names: &'o Names,
    pub(super) program: &'o mut ProgramBuilder,
    /// The fields of the finished type.
    pub(super) fields: &'o FxHashSet<Symbol>,
    /// Whether nothing can be said about a name that is not there.
    pub(super) is_incomplete: bool,
    pub(super) found: &'o mut FxHashMap<(FileId, u32), OpenName>,
    pub(super) reports: &'o mut Vec<Diagnostic>,
}

impl Opened<'_> {
    /// Finds what the open names in a condition mean.
    pub(super) fn read(&mut self, condition: At) {
        for (at, how) in names(self.tree, condition) {
            if self.file.at(self.tree.start(at)).is_none() {
                self.name(at, &how);
            }
        }
    }

    fn put(&mut self, at: At, name: OpenName) {
        let place = (self.tree.file(), self.tree.start(at));
        self.found.insert(place, name);
    }

    fn name(&mut self, at: At, how: &Use) {
        let name = self.program.name(self.tree.word(at));
        let field = self.fields.contains(&name).then_some(name);
        if let (Some(field), Use::Value | Use::Path(_)) = (field, how) {
            return self.put(at, OpenName::Field(field));
        }
        let looked = self.names.lookup(self.file.file(), name);
        if let Use::Called = how {
            let item = match looked {
                Lookup::Found(item) => Some(item),
                _ if field.is_some() => None,
                missing => {
                    self.not_found(at, missing, false);
                    return self.put(at, OpenName::Item(Item::Error));
                }
            };
            if field.is_none() && item == Some(Item::Error) {
                return self.put(at, OpenName::Item(Item::Error));
            }
            if field.is_none()
                && let Some(module) = item.filter(|item| item.is_module())
            {
                self.module_as_value(at, module);
                return self.put(at, OpenName::Item(Item::Error));
            }
            let is_function = |item: &Item| {
                matches!(
                    item,
                    Item::Functions(_) | Item::LibraryFunctions(_) | Item::Def(_)
                )
            };
            let mut functions = Vec::new();
            if item.as_ref().is_some_and(is_function) {
                functions = self.names.functions(self.file.file(), name);
            }
            // A definition is a candidate if it is a `let`.
            let is_other = |item: &Item| match item {
                Item::Def(def) => functions.first() != Some(&Candidate::Let(*def)),
                item => !is_function(item),
            };
            let item = item.filter(is_other);
            if item.is_some() {
                functions.clear();
            }
            return self.put(
                at,
                OpenName::Called {
                    field,
                    item,
                    functions,
                },
            );
        }
        let mut item = match looked {
            Lookup::Found(item) => item,
            missing => {
                self.not_found(at, missing, matches!(how, Use::Path(_)));
                Item::Error
            }
        };
        let (mut last, mut before) = (at, self.tree.word(at));
        if let Use::Path(rest) = how {
            for &part in rest {
                if !item.is_module() {
                    break;
                }
                self.put(last, OpenName::Item(item));
                item = self.member(part, item, before);
                (last, before) = (part, self.tree.word(part));
            }
        }
        if item.is_module() {
            self.module_as_value(last, item);
            item = Item::Error;
        }
        self.put(last, OpenName::Item(item));
    }

    /// The name behind a module.
    fn member(&mut self, at: At, of: Item, before: &str) -> Item {
        let word = self.tree.word(at);
        let name = self.program.name(word);
        match self.names.member(self.file.file(), of, name) {
            Some(Lookup::Found(item)) => return item,
            Some(Lookup::Hidden(def)) => self.hidden(at, def),
            Some(Lookup::Nothing(why)) if !self.is_incomplete && why.is_mistake(false) => {
                let span = self.tree.span(at);
                self.reports.push(report::no_member(span, word, before));
            }
            Some(Lookup::Nothing(_)) | None => {}
        }
        Item::Error
    }

    fn not_found(&mut self, at: At, looked: Lookup, is_head: bool) {
        match looked {
            Lookup::Hidden(def) => self.hidden(at, def),
            Lookup::Nothing(why) => self.unknown(at, why, is_head),
            Lookup::Found(_) => {}
        }
    }

    fn unknown(&mut self, at: At, why: Missing, is_head: bool) {
        if !self.is_incomplete && why.is_mistake(is_head) {
            let span = self.tree.span(at);
            self.reports.push(report::unknown(span, self.tree.word(at)));
        }
    }

    fn hidden(&mut self, at: At, def: DefId) {
        if self.is_incomplete {
            return;
        }
        let own = self.program.program().def(def);
        let own_file = own.visibility == Visibility::File;
        let place = own.name.map(|name| name.span);
        let (span, word) = (self.tree.span(at), self.tree.word(at));
        self.reports
            .push(report::hidden(span, word, own_file, place));
    }

    fn module_as_value(&mut self, at: At, item: Item) {
        if self.is_incomplete {
            return;
        }
        let what = match item {
            Item::Package(_) => "a package",
            _ => "a module",
        };
        let span = self.tree.span(at);
        let what = report::module_as_value(span, self.tree.word(at), what);
        self.reports.push(what);
    }
}

/// The names in an expression that stand for a value, for what is called or
/// for the head of a path, in the order of the text; bound ones too. Names of
/// labels, of members, of cases and of types are none of them.
fn names(tree: &Tree<'_>, root: At) -> Vec<(At, Use)> {
    use SyntaxKind as K;
    let mut found = Vec::new();
    let mut work = vec![root];
    while let Some(at) = work.pop() {
        let from = work.len();
        let after = |kind| tree.after(at, kind);
        match tree.kind(at) {
            K::LOWER => found.push((at, Use::Value)),
            K::POSTFIX => postfix(tree, at, &mut found, &mut work),
            // Names of types and what the parser could not read.
            K::ERROR | K::QUAL_LOWER | K::QUAL_UPPER => {}
            kind if kind.is_token() || is_type(kind) => {}
            K::PRIMARY => work.extend(after(K::L_PAREN)),
            K::COMPARE if tree.child(at, K::IS_KW).is_some() => {
                work.extend(tree.children(at).next());
            }
            K::LET_STMT | K::VAR_STMT | K::ATTRIBUTE => work.extend(after(K::EQ)),
            K::LAMBDA => work.extend(after(K::FAT_ARROW)),
            K::ARG => work.extend(after(K::COLON)),
            K::REC_ENTRY => {
                work.extend(after(K::COLON));
                work.extend(after(K::DOT_DOT_DOT));
            }
            K::HANDLER => {
                work.extend(after(K::FAT_ARROW));
                work.extend(tree.of_kind(at, K::ARM));
            }
            K::ARM => {
                work.extend(after(K::IF_KW));
                work.extend(after(K::FAT_ARROW));
            }
            K::PLACE => {
                let root = tree.children(at).next();
                work.extend(root.filter(|&one| tree.kind(one) == K::LOWER));
                indexes(tree, at, &mut work);
            }
            K::FOR_STMT => {
                work.extend(tree.child(at, K::HEAD_EXPR));
                work.extend(tree.child(at, K::BLOCK));
            }
            K::BLOCK_PARAMS | K::LAMBDA_HEAD | K::PATTERN => {}
            K::PROJ_ENTRY => {
                if tree.kind(at + 1) == K::DOT_DOT_DOT {
                    // The name of a type.
                } else if let Some(value) = after(K::COLON) {
                    work.push(value);
                } else {
                    indexes(tree, at, &mut work);
                    let is_inside =
                        |kind| matches!(kind, K::CALL_ARGS | K::TRAILING_BLOCK | K::PROJECTION);
                    work.extend(tree.children(at).filter(|&one| is_inside(tree.kind(one))));
                }
            }
            K::ELEMENT => {
                let is_inside =
                    |kind| matches!(kind, K::ATTRIBUTE | K::HOLE | K::ELEMENT | K::FRAGMENT);
                work.extend(tree.children(at).filter(|&one| is_inside(tree.kind(one))));
            }
            _ => work.extend(tree.children(at)),
        }
        work[from..].reverse();
    }
    found
}

/// The expressions in square brackets among the children of a node.
fn indexes(tree: &Tree<'_>, at: At, work: &mut Vec<At>) {
    let mut children = tree.children(at);
    while let Some(child) = children.next() {
        if tree.kind(child) == SyntaxKind::L_BRACK {
            work.extend(children.next());
        }
    }
}

/// A chain of suffixes. What is pushed is in the order of the text.
fn postfix(tree: &Tree<'_>, at: At, found: &mut Vec<(At, Use)>, work: &mut Vec<At>) {
    use SyntaxKind as K;
    let mut spine = Vec::new();
    let mut head = at;
    while tree.kind(head) == K::POSTFIX {
        spine.push(head);
        head += 1;
    }
    let suffix = |n: usize| {
        let node = n.checked_sub(1).map(|n| spine[n])?;
        tree.children(node).nth(1).map(|one| tree.kind(one))
    };
    let is_call = |kind| matches!(kind, Some(K::CALL_ARGS | K::TRAILING_BLOCK));
    if tree.kind(head) != K::LOWER {
        work.push(head);
    } else if is_call(suffix(spine.len())) {
        found.push((head, Use::Called));
    } else if suffix(spine.len()) == Some(K::DOT) {
        // The names that follow, for as long as nothing but `.` does.
        let mut rest = Vec::new();
        for n in (0..spine.len()).rev() {
            let mut parts = tree.children(spine[n]).skip(1);
            let is_dot = parts
                .next()
                .is_some_and(|one| matches!(tree.kind(one), K::DOT | K::QUESTION_DOT));
            let name = parts.next().filter(|_| is_dot);
            let is_name = |at: &At| matches!(tree.kind(*at), K::LOWER | K::UPPER);
            let Some(name) = name.filter(is_name) else {
                break;
            };
            rest.push(name);
            if suffix(n) != Some(K::DOT) {
                break;
            }
        }
        found.push((head, Use::Path(rest)));
    } else {
        found.push((head, Use::Value));
    }
    for &node in spine.iter().rev() {
        let mut parts = tree.children(node).skip(1);
        let Some(first) = parts.next() else {
            continue;
        };
        match tree.kind(first) {
            K::DOT | K::QUESTION_DOT => {
                let is_name = |at: &At| matches!(tree.kind(*at), K::LOWER | K::UPPER);
                work.extend(parts.next().filter(|one| !is_name(one)));
            }
            K::L_BRACK => work.extend(parts.next()),
            _ => work.push(first),
        }
    }
}
