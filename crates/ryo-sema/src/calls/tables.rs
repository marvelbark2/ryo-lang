//! What a statement does to the tables around the one that it names.

use crate::hir::Program;
use crate::ty::{ColumnKind, DefId, PolicyAction, SiteId, TableDecl};
use rustc_hash::{FxHashMap, FxHashSet};
use std::sync::OnceLock;

/// What the deletion of a row does to other tables (§17.7).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Deletion {
    /// The tables whose rows go with it or are changed, by their ids.
    pub written: Vec<DefId>,
    /// Whether a row of some table can prevent it, which is a `Conflict`.
    pub is_restricted: bool,
}

/// The tables of a program, and which columns lead to each.
#[derive(Debug)]
pub(super) struct Tables {
    to: FxHashMap<DefId, To>,
}

#[derive(Debug, Default)]
struct To {
    columns: Vec<(DefId, Rule)>,
    /// Found when somebody asks.
    deletion: OnceLock<Deletion>,
}

/// What becomes of a row when that goes to which it belongs.
#[derive(Debug, Clone, Copy)]
enum Rule {
    /// It goes too.
    Cascade,
    /// It belongs to none.
    Null,
    /// It prevents that.
    Restrict,
}

impl Tables {
    pub(super) fn of(program: &Program) -> Tables {
        let types = &program.types;
        let mut to: FxHashMap<DefId, To> = FxHashMap::default();
        for table in program.defs().ids() {
            let Some(decl) = types.table(table) else {
                continue;
            };
            to.entry(table).or_default();
            for column in &decl.columns {
                if let ColumnKind::ToOne { target, cascade } = column.kind {
                    let rule = match cascade {
                        true => Rule::Cascade,
                        false if types.is_nullable(column.ty) => Rule::Null,
                        false => Rule::Restrict,
                    };
                    to.entry(target).or_default().columns.push((table, rule));
                }
            }
        }
        Tables { to }
    }

    /// What a deletion does, through all tables that it reaches. Nothing for
    /// what is no table.
    pub(super) fn deletion(&self, table: DefId) -> &Deletion {
        static NOTHING: Deletion = Deletion {
            written: Vec::new(),
            is_restricted: false,
        };
        let Some(own) = self.to.get(&table) else {
            return &NOTHING;
        };
        own.deletion.get_or_init(|| {
            let mut found = Deletion::default();
            let mut gone = FxHashSet::from_iter([table]);
            let mut pending = vec![table];
            while let Some(table) = pending.pop() {
                for &(other, rule) in &self.to[&table].columns {
                    match rule {
                        Rule::Restrict => found.is_restricted = true,
                        Rule::Null => found.written.push(other),
                        Rule::Cascade => {
                            found.written.push(other);
                            if gone.insert(other) {
                                pending.push(other);
                            }
                        }
                    }
                }
            }
            found.written.sort_unstable();
            found.written.dedup();
            found
        })
    }
}

/// The policy that governs an action, which may be declared for another
/// (§21.1(1)).
pub(super) fn governing(table: &TableDecl, action: PolicyAction) -> Option<SiteId> {
    use PolicyAction::{Create, Read, Write};
    let next: &[PolicyAction] = match action {
        Read => &[Read],
        Write => &[Write, Read],
        Create => &[Create, Write, Read],
    };
    let mut declared = next.iter().filter_map(|&action| table.policy(action));
    declared.next().map(|policy| policy.site)
}
