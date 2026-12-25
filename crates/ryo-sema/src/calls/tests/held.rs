//! What a type can hold, against a reading of the declarations as they are
//! written, which puts no type argument in and so knows no type that grows.

use super::world::World;
use crate::calls::held::{DecoderId, Decoders, can_hold};
use crate::hir::SiteKind;
use crate::ty::{Contents, DeclKind, DefId, Field, Presence, Scalar, SiteId, Ty, TyKind, Types};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

/// Numbers that are the same in every run.
struct Dice(u64);

impl Dice {
    fn below(&mut self, end: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(0x5851_F42D_4C95_7F2D)
            .wrapping_add(0x1405_7B7E_F767_814F);
        usize::try_from(self.0 >> 33).expect("it has 31 bits") % end
    }
}

/// What is written in a type and in all declarations that its names lead to.
#[derive(Default)]
struct Written {
    decls: BTreeSet<DefId>,
    has_html: bool,
    has_function: bool,
    tables: BTreeSet<DefId>,
    defaults: BTreeSet<SiteId>,
}

impl Written {
    fn read(&mut self, types: &Types, ty: Ty) {
        match types.kind(ty) {
            TyKind::Scalar(Scalar::Html) => self.has_html = true,
            TyKind::Function(..) => self.has_function = true,
            TyKind::Id(row) => self.tables.extend(types.row_table(row)),
            TyKind::List(held) | TyKind::Nullable(held) => self.read(types, held),
            TyKind::Map(key, value) => {
                self.read(types, key);
                self.read(types, value);
            }
            TyKind::Record(fields) => {
                for field in fields {
                    self.read(types, field.ty);
                    if let Presence::Default(used) = field.presence() {
                        self.defaults.insert(types.used_site(used).0);
                    }
                }
            }
            TyKind::Declared(def, args) => {
                args.iter().for_each(|&arg| self.read(types, arg));
                if self.decls.insert(def) {
                    match types.contents(def).expect("it has contents") {
                        Contents::Record(record) => self.read(types, record.fields),
                        Contents::Alias(target) => self.read(types, *target),
                        Contents::Enum(cases) => {
                            cases.iter().for_each(|case| self.read(types, case.payload));
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        }
    }
}

/// The tables and the defaults that a decoder and those in it have, and whether
/// there is an error in one.
fn below(
    types: &Types,
    decoders: &Decoders,
    id: Option<DecoderId>,
) -> (BTreeSet<DefId>, BTreeSet<SiteId>, bool) {
    let (mut tables, mut defaults) = (BTreeSet::new(), BTreeSet::new());
    let mut has_error = false;
    let mut seen = BTreeSet::from_iter(id);
    let mut pending = Vec::from_iter(id);
    while let Some(id) = pending.pop() {
        let own = &decoders.all[id];
        tables.extend(own.table);
        has_error |= own.has_error;
        defaults.extend(own.defaults.iter().map(|&used| types.used_site(used).0));
        pending.extend(own.held.iter().filter(|&&held| seen.insert(held)));
    }
    (tables, defaults, has_error)
}

/// The declarations of one program: names with their numbers of parameters.
struct Decls {
    all: Vec<(DefId, u32)>,
    tables: [Ty; 2],
}

impl Decls {
    /// A type with at most three levels, in which these parameters may stand.
    fn ty(&self, types: &mut Types, dice: &mut Dice, own: &[Ty], depth: usize) -> Ty {
        let choices = if depth == 0 { 6 } else { 14 };
        match dice.below(choices) {
            0..=2 => match own {
                [] => Ty::INT,
                own => own[dice.below(own.len())],
            },
            3 => Ty::STR,
            4 => match dice.below(8) {
                0 => Ty::HTML,
                1 => types.id(self.tables[0]),
                2 => types.id(self.tables[1]),
                3 => types.function(&[Ty::HTML], Ty::VOID),
                _ => Ty::BOOL,
            },
            5 => Ty::INT,
            6 => {
                let held = self.ty(types, dice, own, depth - 1);
                types.list(held)
            }
            7 => {
                let held = self.ty(types, dice, own, depth - 1);
                types.map(Ty::STR, held)
            }
            8 => {
                let held = self.ty(types, dice, own, depth - 1);
                types.nullable(held)
            }
            _ => {
                let (def, count) = self.all[dice.below(self.all.len())];
                let args: Vec<Ty> = (0..count)
                    .map(|_| self.ty(types, dice, own, depth - 1))
                    .collect();
                types.declared(def, &args)
            }
        }
    }
}

/// Small sets of declarations that name each other in any way, growing ones
/// among them. Each has at most five declarations of three fields, and a type
/// of three levels in each field.
#[test]
fn a_type_holds_what_its_declarations_have() {
    let end = Instant::now() + Duration::from_secs(20);
    let mut dice = Dice(7);
    let mut seen = [0; 4];
    for _ in 0..1500 {
        if Instant::now() > end {
            break;
        }
        let mut w = World::for_definitions(8);
        let tables = ["A", "B"].map(|name| w.table(name, &[]));
        let mut all = Vec::new();
        for name in ["C", "D", "E", "F", "G"]
            .into_iter()
            .take(1 + dice.below(5))
        {
            let kinds = [
                DeclKind::Record,
                DeclKind::Record,
                DeclKind::Enum,
                DeclKind::Alias,
            ];
            let count = dice.below(3);
            let def = w.declare(kinds[dice.below(4)], name, &["T", "U"][..count]);
            all.push((def, u32::try_from(count).expect("it is small")));
        }
        let decls = Decls {
            all,
            tables: tables.map(|table| w.row(table)),
        };
        let names = ["x", "y", "z"].map(|name| w.p.name(name));
        for &(def, count) in &decls.all {
            let own: Vec<Ty> = (0..count).map(|n| w.types().decl_param(def, n)).collect();
            let mut fields = Vec::new();
            for &name in &names[..1 + dice.below(3)] {
                let ty = decls.ty(w.types(), &mut dice, &own, 2);
                fields.push(if dice.below(6) == 0 {
                    let kind = SiteKind::FieldDefault {
                        case: None,
                        field: name,
                    };
                    let site = w.p.site(def, kind, w.span);
                    let used = w.types().site_use(site, &own);
                    Field::defaulted(name, ty, used)
                } else {
                    Field::required(name, ty)
                });
            }
            w.fill(def, &fields);
        }
        let roots: Vec<Ty> = (0..4)
            .map(|_| decls.ty(w.types(), &mut dice, &[], 2))
            .collect();
        w.types().settle();
        roots.iter().for_each(|&root| w.types().expand(root));
        let types = &*w.types();
        // They share what they find, for all roots of the program.
        let mut decoders = Decoders::default();
        for root in roots {
            let mut written = Written::default();
            written.read(types, root);
            let shown = types.show(root);
            let is_html = |kind| matches!(kind, TyKind::Scalar(Scalar::Html));
            assert_eq!(can_hold(types, root, is_html), written.has_html, "{shown}");
            let is_function = |kind| matches!(kind, TyKind::Function(..));
            let has_function = can_hold(types, root, is_function);
            assert_eq!(has_function, written.has_function, "{shown}");
            for with_keys in [true, false] {
                let looks_up: Option<&dyn Fn(DefId) -> bool> = match with_keys {
                    true => Some(&|_| true),
                    false => None,
                };
                let id = decoders.ask(types, root, looks_up);
                let (tables, defaults, has_error) = below(types, &decoders, id);
                if with_keys {
                    assert_eq!(tables, written.tables, "{shown}");
                } else {
                    assert_eq!(tables, [].into(), "{shown}");
                }
                assert_eq!(defaults, written.defaults, "{shown}");
                // There is none where nothing happens.
                let is_empty = tables.is_empty() && defaults.is_empty() && !has_error;
                assert_eq!(id.is_none(), is_empty, "{shown}");
            }
            let grows = written.decls.iter().any(|&def| types.grows(def));
            let cases = [
                written.has_html,
                !written.tables.is_empty(),
                !written.defaults.is_empty(),
                grows,
            ];
            for (seen, case) in seen.iter_mut().zip(cases) {
                *seen += usize::from(case);
            }
        }
    }
    // Each kind of answer comes up often enough to be tested.
    assert!(seen.iter().all(|&count| count > 50), "{seen:?}");
}
