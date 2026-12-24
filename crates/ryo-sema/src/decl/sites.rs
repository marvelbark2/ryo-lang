//! The places in a declaration where an expression stands that gets a body,
//! and the types that are written in it outside of what it declares.

use super::columns::Members;
use super::contents::{action_of, condition_of, params};
use super::fields::{in_place, is_optional, listed};
use super::report;
use super::source::Place;
use super::tree::{At, Tree, declares};
use crate::hir::SiteKind;
use crate::ty::Types;
use rustc_hash::{FxHashMap, FxHashSet};
use ryo_base::{Diagnostic, codes};
use ryo_syntax::kinds::SyntaxKind;

/// What stands in a declaration.
#[derive(Debug, Default)]
pub(super) struct Scan {
    /// The expressions that are sites, in the order of the text.
    pub(super) sites: Vec<(At, SiteKind)>,
    /// The types that are written in the header, beside those that a declared
    /// type consists of.
    pub(super) header: Vec<Slot>,
    /// The types that are written in expressions and blocks.
    pub(super) inside: Vec<Slot>,
}

/// A place where a type is written.
#[derive(Debug, Clone, Copy)]
pub(super) struct Slot {
    pub(super) at: At,
    /// Whether it may be `void`.
    pub(super) void: bool,
}

/// What a declaration is scanned with.
pub(super) struct Scanner<'s> {
    pub(super) tree: &'s Tree<'s>,
    pub(super) place: Place,
    pub(super) types: &'s mut Types,
    /// The members of declared types that are left out.
    pub(super) left: &'s FxHashSet<Place>,
    pub(super) table: Option<&'s Members>,
    pub(super) reports: &'s mut Vec<Diagnostic>,
    planned: FxHashMap<At, SiteKind>,
    /// Elements in which nothing gets a body.
    dead: FxHashSet<At>,
}

impl<'s> Scanner<'s> {
    pub(super) fn new(
        tree: &'s Tree<'s>,
        place: Place,
        types: &'s mut Types,
        left: &'s FxHashSet<Place>,
        table: Option<&'s Members>,
        reports: &'s mut Vec<Diagnostic>,
    ) -> Scanner<'s> {
        Scanner {
            tree,
            place,
            types,
            left,
            table,
            reports,
            planned: FxHashMap::default(),
            dead: FxHashSet::default(),
        }
    }

    /// Goes over the declaration once, without the members that are
    /// declarations themselves.
    pub(super) fn scan(mut self) -> Scan {
        use SyntaxKind as K;
        let tree = self.tree;
        let decl = self.place.at;
        let mut found = Scan::default();
        self.members(decl, &mut found);
        let mut dead = 0;
        let mut at = decl + 1;
        while at < tree.next(decl) {
            let kind = tree.kind(at);
            if kind == K::ERROR || declares(kind) {
                at = tree.next(at);
                continue;
            }
            if at >= dead {
                if self.dead.contains(&at) {
                    dead = tree.next(at);
                } else if let Some(&site) = self.planned.get(&at) {
                    found.sites.push((at, site));
                }
            }
            match kind {
                K::RECORD_TYPE => self.fields_in_place(at),
                K::LET_STMT | K::VAR_STMT | K::LAMBDA_PARAM => {
                    let ty = tree.after(at, K::COLON);
                    found.inside.extend(ty.map(|at| Slot { at, void: false }));
                }
                K::PROJ_ENTRY if tree.kind(at + 1) == K::DOT_DOT_DOT => {
                    let ty = tree.after(at, K::DOT_DOT_DOT);
                    found.inside.extend(ty.map(|at| Slot { at, void: false }));
                }
                _ => {}
            }
            at += 1;
        }
        found
    }

    fn plan(&mut self, at: Option<At>, kind: SiteKind) {
        if let Some(at) = at {
            self.planned.insert(at, kind);
        }
    }

    fn fields_in_place(&mut self, record: At) {
        for field in in_place(self.tree, record).fields {
            self.field(field.at, None, field.first.is_some());
        }
    }

    /// The default of a field, unless the field is left out.
    fn field(&mut self, at: At, case: Option<u32>, is_left: bool) {
        if is_left {
            self.dead.insert(at);
            return;
        }
        let (Some(label), Some(default)) = (self.tree.label(at), self.tree.default(at)) else {
            return;
        };
        if is_optional(self.tree, at) {
            self.dead.insert(default);
            return;
        }
        let field = self.types.name(self.tree.word(label));
        self.plan(Some(default), SiteKind::FieldDefault { case, field });
    }

    fn is_left(&self, at: At) -> bool {
        self.left.contains(&Place { at, ..self.place })
    }

    /// What the members of the declaration have.
    fn members(&mut self, decl: At, found: &mut Scan) {
        use SyntaxKind as K;
        let tree = self.tree;
        match tree.kind(decl) {
            K::TYPE_DECL => {
                let body = tree.child(decl, K::RECORD_BODY);
                for at in body.into_iter().flat_map(|body| tree.children(body)) {
                    match tree.kind(at) {
                        K::FIELD => self.field(at, None, self.is_left(at)),
                        K::SPREAD if self.is_left(at) => {
                            self.dead.insert(at);
                        }
                        K::INVARIANT => self.plan(condition_of(tree, at), SiteKind::Invariant),
                        _ => {}
                    }
                }
            }
            K::ENUM_DECL => {
                let mut n = 0;
                for case in tree.of_kind(decl, K::CASE) {
                    if self.is_left(case) || tree.label(case).is_none() {
                        self.dead.insert(case);
                        continue;
                    }
                    for at in params(tree, case) {
                        self.field(at, Some(n), self.is_left(at));
                    }
                    n += 1;
                }
            }
            K::ERROR_DECL => {
                for at in params(tree, decl) {
                    self.field(at, None, self.is_left(at));
                }
            }
            K::TABLE_DECL => self.table(decl),
            K::LET_DECL | K::CONTEXT_DECL => {
                let ty = tree.written_type(decl);
                let ty = ty.filter(|_| tree.child(decl, K::COLON).is_some());
                found.header.extend(ty.map(|at| Slot { at, void: false }));
            }
            K::FN_DECL | K::CLIENT_FN | K::JOB_DECL => {
                self.params(params(tree, decl).collect(), found);
                let result = tree.after(decl, K::THIN_ARROW);
                found
                    .header
                    .extend(result.map(|at| Slot { at, void: true }));
            }
            K::ROUTE_DECL => {
                let list = tree.child(decl, K::ROUTE_PARAMS).into_iter();
                let list = list.flat_map(|list| tree.of_kind(list, K::ROUTE_PARAM));
                self.params(list.collect(), found);
            }
            K::GROUP_DECL => {
                for guard in tree.of_kind(decl, K::REQUIRE_STMT) {
                    self.plan(Some(guard), SiteKind::Guard);
                }
            }
            _ => {}
        }
        if let Some(options) = tree.child(decl, K::OPTIONS) {
            self.options(options);
        }
    }

    fn table(&mut self, decl: At) {
        use SyntaxKind as K;
        let tree = self.tree;
        let columns = self.table.into_iter().flat_map(|table| &table.all);
        for column in columns {
            let at = column.listed.at;
            self.field(at, None, !column.is_kept);
            if column.is_many()
                && let Some(default) = tree.default(at)
            {
                self.dead.insert(default);
            }
        }
        for at in tree.children(decl) {
            match tree.kind(at) {
                K::POLICY_DECL if self.is_left(at) => {
                    self.dead.insert(at);
                }
                K::POLICY_DECL => {
                    if let Some((_, action)) = action_of(tree, at) {
                        self.plan(tree.default(at), SiteKind::Policy(action));
                    }
                }
                K::INVARIANT => self.plan(condition_of(tree, at), SiteKind::Invariant),
                _ => {}
            }
        }
    }

    fn params(&mut self, params: Vec<At>, found: &mut Scan) {
        let tree = self.tree;
        for (n, at) in (0..).zip(params) {
            let ty = tree.written_type(at);
            found.header.extend(ty.map(|at| Slot { at, void: false }));
            let scope = tree.after(at, SyntaxKind::IN_KW);
            let scope = scope.filter(|&one| tree.kind(one) != SyntaxKind::ERROR);
            self.plan(scope, SiteKind::Scope(n));
            self.plan(tree.default(at), SiteKind::ParamDefault(n));
        }
    }

    /// The options of a declaration. One that is given twice counts once.
    fn options(&mut self, options: At) {
        use SyntaxKind as K;
        let tree = self.tree;
        let Some(list) = tree.child(options, K::RECORD_LIT) else {
            return;
        };
        let entries = tree.children(list).filter(|&one| match tree.kind(one) {
            K::LOWER => true,
            K::REC_ENTRY => tree.kind(one + 1) != K::DOT_DOT_DOT,
            _ => false,
        });
        for entry in listed(tree, entries) {
            let Some(label) = entry.label else {
                self.dead.insert(entry.at);
                continue;
            };
            let word = tree.word(label);
            if let Some(first) = entry.first {
                let (span, first) = (tree.span(label), tree.span(first));
                let what = report::twice(codes::TYP0009, span, "an option", word, first);
                self.reports.push(what);
                self.dead.insert(entry.at);
                continue;
            }
            let value = match tree.kind(entry.at) {
                K::LOWER => Some(entry.at),
                _ => tree.after(entry.at, K::COLON),
            };
            let value = value.filter(|&one| tree.kind(one) != K::ERROR);
            let name = self.types.name(word);
            self.plan(value, SiteKind::Option(name));
        }
        // What `...` brings is for the task that checks the options.
        for entry in tree.of_kind(list, K::REC_ENTRY) {
            if tree.kind(entry + 1) == K::DOT_DOT_DOT {
                self.dead.insert(entry);
            }
        }
    }
}
