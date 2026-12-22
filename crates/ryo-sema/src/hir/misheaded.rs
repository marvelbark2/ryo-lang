//! Headers that do not say what they have to: each stands beside one that
//! differs only there and is accepted.

use super::refused::{World, parts_of, refused_after, refused_header};
use super::*;
use crate::ty::{
    Column, ColumnKind, Contents, DeclKind, DefId, EntryRef, Field, Id, Kind, LibraryPart, Name,
    OpaqueDecl, PolicyAction, ResultType, Signature, TableDecl, TableKey, ToMany, Ty, TypeRef, Via,
};
use ryo_base::{Span, Symbol};

/// Makes what a name in a header stands for.
type Made = fn(&mut World) -> Target;

/// What `main` is refused for with this header.
fn main_as(make: impl FnOnce(&mut World) -> DefKind) -> Vec<HirError> {
    refused_header(|w| {
        let kind = make(w);
        w.p.set_kind(w.main, kind);
    })
}

#[test]
fn a_name_that_stands_for_something_else() {
    let main = World::new().main;
    let on = |event: Made, handler: Made| {
        main_as(|w| {
            let (event, handler) = (event(w), handler(w));
            DefKind::On(OnDecl {
                event: w.header_ref("P", event),
                param: None,
                options: Vec::new(),
                handler: Some(w.header_ref("f", handler)),
            })
        })
    };
    let route = |handler: Made| {
        main_as(|w| {
            let target = handler(w);
            let span = w.at(16);
            DefKind::Route(RouteDecl {
                verb: Verb::Get,
                path: RoutePath {
                    segments: Vec::new(),
                    span,
                },
                params: Vec::new(),
                options: Vec::new(),
                handler: Some(w.header_ref("f", target)),
            })
        })
    };
    let wrong = [HirError::WrongName(main)];
    let record: Made = |w| Target::Def(w.record);
    let table: Made = |w| Target::Def(w.table);
    let function: Made = |w| Target::Def(w.function);
    let entry: Made = |w| Target::Entry(w.push);
    let error: Made = |_| Target::Error;

    for event in [record, error, |w| Target::Def(w.choice)] {
        assert_eq!(on(event, function), []);
    }
    for event in [table, function, entry, |w| Target::Def(w.error)] {
        assert_eq!(on(event, function), wrong);
    }
    for handler in [function, error] {
        assert_eq!(on(record, handler), []);
        assert_eq!(route(handler), []);
    }
    for handler in [table, entry, |w| Target::Def(w.job)] {
        assert_eq!(on(record, handler), wrong);
        assert_eq!(route(handler), wrong);
    }
}

/// The path of the library module that has the definition and the entry of
/// the next test.
const PATH: &str = "t";

#[test]
fn a_name_that_is_not_in_the_module_it_is_imported_from() {
    let main = World::new().main;
    let import = |module: fn(&mut World) -> UseModule, target: fn(&World) -> Target| {
        refused_header(|w| {
            let known = LibraryEntry {
                signature: Signature {
                    type_params: Vec::new(),
                    params: Vec::new(),
                    result: ResultType::Inferred(Some(Ty::VOID)),
                },
                implementation: Implementation::Native,
            };
            w.p.entry(w.unknown(), known);
            let name = w.header_ref("x", target(w));
            let kind = DefKind::Use(UseDecl {
                path: name.name,
                module: module(w),
                names: Some(vec![name]),
            });
            w.p.set_kind(w.main, kind);
        })
    };
    let own: fn(&mut World) -> UseModule = |w| UseModule::Module(w.module);
    let library: fn(&mut World) -> UseModule = |w| UseModule::Library(w.name(PATH));
    let root: fn(&mut World) -> UseModule = |w| UseModule::Library(w.name("std"));
    let none: fn(&mut World) -> UseModule = |_| UseModule::Error;
    let of_module: fn(&World) -> Target = |w| Target::Def(w.record);
    let of_prelude: fn(&World) -> Target = |w| Target::Def(w.any_error);
    let entry: fn(&World) -> Target = |w| Target::Entry(w.unknown());
    let other: fn(&World) -> Target = |w| Target::Entry(w.push);
    let error: fn(&World) -> Target = |_| Target::Error;

    for (module, target) in [
        (own, of_module),
        (own, error),
        (library, entry),
        (library, error),
        // `use std.{ … }`: a type and a function of the prelude.
        (root, of_prelude),
        (root, other),
        (root, error),
        (none, error),
    ] {
        assert_eq!(import(module, target), []);
    }
    for (module, target) in [
        (own, of_prelude),
        (own, entry),
        (library, of_module),
        (library, of_prelude),
        (library, other),
        (root, of_module),
        (root, entry),
        (none, of_module),
        (none, entry),
    ] {
        assert_eq!(import(module, target), [HirError::WrongName(main)]);
    }
}

/// The entry of the root has to be known like every other.
#[test]
fn an_unknown_entry_of_the_prelude_is_not_imported() {
    let main = World::new().main;
    let import = |overload: u32, own: &str| {
        refused_header(|w| {
            let name = w.name(own);
            let entry = EntryRef {
                name,
                overload,
                ..w.push
            };
            let name = w.header_ref(own, Target::Entry(entry));
            let kind = DefKind::Use(UseDecl {
                path: name.name,
                module: UseModule::Library(w.name("std")),
                names: Some(vec![name]),
            });
            w.p.set_kind(w.main, kind);
        })
    };
    // Whichever overload is named, it is known if one of them is.
    assert_eq!(import(0, "y"), []);
    assert_eq!(import(9, "y"), []);
    let found = import(0, "x");
    let is_it =
        |error: &HirError| matches!(error, HirError::UnknownImport { def, .. } if *def == main);
    assert!(matches!(&found[..], [one] if is_it(one)), "{found:?}");
}

/// A name that stands for several functions of a module is imported with each
/// of them that is `pub`, once and in their order (§4.6(4)).
#[test]
fn an_overloaded_name_is_imported_as_all_that_it_stands_for() {
    let import = |visible: [Visibility; 3], given: &[usize]| {
        let mut main = None;
        let found = refused_header(|w| {
            main = Some(w.main);
            let types = [Ty::INT, Ty::STR, Ty::BOOL].into_iter();
            let functions = types.zip(visible);
            let functions = functions.map(|(ty, it)| w.overload("over", it, ty));
            let functions: Vec<DefId> = functions.collect();
            let targets = given.iter().map(|&n| functions[n]);
            let names = targets.map(|def| w.header_ref("over", Target::Def(def)));
            let names: Vec<HeaderRef> = names.collect();
            let kind = DefKind::Use(UseDecl {
                path: names[0].name,
                module: UseModule::Module(w.module),
                names: Some(names),
            });
            w.p.set_kind(w.main, kind);
        });
        match found[..] {
            [] => true,
            [HirError::WrongName(def)] if Some(def) == main => false,
            _ => panic!("{found:?}"),
        }
    };
    let (all, last) = ([Visibility::Public; 3], Visibility::Module);
    assert!(import(all, &[0, 1, 2]));
    for given in [&[0][..], &[2], &[0, 1], &[1, 2], &[1, 0, 2], &[0, 0, 1, 2]] {
        assert!(!import(all, given), "{given:?}");
    }
    // One that not every module can see may be there or not.
    let some = [Visibility::Public, Visibility::Public, last];
    assert!(import(some, &[0, 1]) && import(some, &[0, 1, 2]));
    assert!(!import(some, &[0]) && !import(some, &[1, 2]));
}

#[test]
fn a_type_of_the_library_is_imported_from_its_module() {
    for (path, is_right) in [(PATH, true), ("std.b", false)] {
        let mut p = ProgramBuilder::new();
        let mut sources = ryo_base::SourceDb::new();
        let file = sources.add("a.ryo", "0123456789").unwrap();
        let span = Span::new(file, ryo_base::TextRange::new(0, 1));
        let part = LibraryPart::Module(p.name(PATH));
        let handle = p.def(
            Parent::Library(part),
            None,
            "Handle",
            span,
            Visibility::Public,
        );
        let types = p.types_mut();
        types.declare(handle, DeclKind::Opaque, "Handle", &[]);
        let contents = OpaqueDecl {
            kind: Kind::Handle,
            encodable: false,
            fields: None,
        };
        types.set_contents(handle, Contents::Opaque(contents));
        types.settle();
        let parts = Vec::new();
        p.set_kind(handle, DefKind::Opaque(TypeDecl { parts }));
        let package = p.package("app", "1");
        let files = vec![ModuleFile {
            file,
            name: "a.ryo".into(),
        }];
        let module = p.module(package, "", files);
        let main = p.def(
            Parent::Module(module),
            None,
            "use",
            span,
            Visibility::Module,
        );
        let symbol = p.name("Handle");
        let name = Name { symbol, span };
        let target = Target::Def(handle);
        let path = p.name(path);
        let kind = DefKind::Use(UseDecl {
            path: name,
            module: UseModule::Library(path),
            names: Some(vec![HeaderRef { name, target }]),
        });
        p.set_kind(main, kind);
        let errors = p.finish().err().unwrap_or_default();
        let wrong = vec![HirError::WrongName(main)];
        assert_eq!(errors, if is_right { Vec::new() } else { wrong });
    }
}

fn declared(w: &mut World, def: DefId) -> Ty {
    w.p.types_mut().declared(def, &[])
}

#[test]
fn a_mention_of_what_is_not_there() {
    let main = World::new().main;
    let with = |make: fn(&mut World, Name) -> Mention| {
        refused_header(|w| {
            let (symbol, span) = (w.name("x"), w.at(16));
            let mention = make(w, Name { symbol, span });
            w.p.set_mentions(w.main, vec![mention]);
        })
    };
    assert_eq!(
        with(|w, name| {
            let (ty, span) = (declared(w, w.record), name.span);
            Mention::Type(TypeRef { ty, span })
        }),
        []
    );
    assert_eq!(
        with(|w, name| Mention::Field {
            of: declared(w, w.record),
            name
        }),
        []
    );
    let wrong = [HirError::WrongName(main)];
    assert_eq!(
        with(|_, Name { span, .. }| Mention::Type(TypeRef { ty: Ty::INT, span })),
        wrong
    );
    assert_eq!(
        with(|w, name| Mention::Field {
            of: declared(w, w.error),
            name
        }),
        wrong
    );
    assert_eq!(
        with(|w, Name { span, .. }| Mention::Client { def: w.table, span }),
        wrong
    );
}

#[test]
fn a_function_of_the_library_that_is_none() {
    let push = World::new().push;
    for (of, errors) in [
        ((|w| w.function) as fn(&World) -> DefId, Vec::new()),
        (|w| w.job, vec![HirError::WrongFunction(push)]),
    ] {
        let function = Some(of(&World::new()));
        let errors_now = refused_after(|p| {
            let known = p.library.iter_mut().find(|(entry, _)| *entry == push);
            known.unwrap().1.implementation = Implementation::Prelude { function };
        });
        assert_eq!(errors_now, errors);
    }
}

/// Every definition stands in what lists it, and has a kind that may stand
/// there.
#[test]
fn a_definition_in_the_wrong_place() {
    let mut program = fixtures::harbour().program;
    let of = |program: &Program, is_it: fn(&Def) -> bool| {
        let found = program.defs.iter().find(|(_, def)| is_it(def));
        found.map(|(id, _)| id).unwrap()
    };
    let in_group =
        |def: &Def| matches!(def.parent, Parent::Def(_)) && matches!(def.kind, DefKind::Route(_));
    let in_client = |def: &Def| matches!(def.kind, DefKind::ClientFn(_));
    let in_module = |def: &Def| {
        matches!(def.parent, Parent::Module(_)) && matches!(def.kind, DefKind::Function(_))
    };
    let of_library = |def: &Def| matches!(def.kind, DefKind::Opaque(_));
    let route = of(&program, in_group);
    let call = of(&program, in_client);
    let function = of(&program, in_module);
    let opaque = of(&program, of_library);
    let kind =
        |id: DefId, of: DefId| move |p: &mut Program| p.defs[id].kind = p.defs[of].kind.clone();
    let lost = |id: DefId| {
        move |p: &mut Program| {
            let Parent::Def(parent) = p.defs[id].parent else {
                unreachable!()
            };
            match &mut p.defs[parent].kind {
                DefKind::Group(group) => {
                    group
                        .members
                        .retain(|member| *member != GroupMember::Def(id));
                }
                DefKind::Client(client) => client.functions.retain(|def| *def != id),
                _ => unreachable!(),
            }
        }
    };
    type Change<'a> = (DefId, &'a dyn Fn(&mut Program));
    let changes: [Change<'_>; 6] = [
        (route, &lost(route)),
        (route, &kind(route, function)),
        (call, &lost(call)),
        (call, &kind(call, function)),
        (function, &kind(function, call)),
        (function, &kind(function, opaque)),
    ];
    for (id, change) in changes {
        let own = program.clone();
        change(&mut program);
        let errors = program.verify().err().unwrap_or_default();
        assert!(errors.contains(&HirError::WrongParent(id)), "{errors:?}");
        program = own;
    }
    let DefKind::ClientFn(decl) = &mut program.defs[call].kind else {
        unreachable!()
    };
    decl.origins.push(None);
    let errors = program.verify().err().unwrap_or_default();
    assert_eq!(errors, [HirError::HeaderDiffers(call)]);
}

/// Every kind that a part can have.
fn kinds() -> Vec<PartKind> {
    vec![
        PartKind::TypeParam,
        PartKind::Alias,
        PartKind::Field(None),
        PartKind::Field(Some(0)),
        PartKind::Field(Some(1)),
        PartKind::Spread,
        PartKind::Case,
        PartKind::Status,
        PartKind::Column,
        PartKind::ToMany,
        PartKind::StoredName,
        PartKind::Via,
        PartKind::Index,
        PartKind::Unique,
        PartKind::KeyColumn,
        PartKind::Policy(PolicyAction::Read),
        PartKind::Policy(PolicyAction::Write),
        PartKind::Policy(PolicyAction::Create),
        PartKind::Invariant,
    ]
}

#[test]
fn a_part_of_another_kind_or_one_too_many() {
    let mut tried = 0;
    for fixture in fixtures::all() {
        let mut program = fixture.program;
        for id in program.defs.ids().collect::<Vec<_>>() {
            let own = program.defs[id].kind.clone();
            let Some(parts) = parts_of(&mut own.clone()).cloned() else {
                continue;
            };
            let span = program.defs[id].span;
            let mut with = |parts: Vec<HeaderPart>, what: &str| {
                *parts_of(&mut program.defs[id].kind).unwrap() = parts;
                let errors = program.verify().err().unwrap_or_default();
                let def = &program.defs[id];
                assert_eq!(errors, [HirError::HeaderDiffers(id)], "{what}: {def:?}");
                program.defs[id].kind = own.clone();
                tried += 1;
            };
            for (n, part) in parts.iter().enumerate() {
                for kind in kinds().into_iter().filter(|kind| *kind != part.kind) {
                    let mut changed = parts.clone();
                    changed[n].kind = kind;
                    with(changed, "another kind");
                }
            }
            for kind in kinds() {
                let mut more = parts.clone();
                more.push(HeaderPart {
                    kind,
                    name: None,
                    ty: None,
                    span,
                });
                with(more, "one more");
            }
        }
        program.verify().unwrap();
    }
    assert!(tried > 5000, "{tried}");
}

/// What a `...T` brings in stands in the contents by its own names.
#[test]
fn a_spread_of_another_type() {
    let mut tried = 0;
    for fixture in fixtures::all() {
        let mut program = fixture.program;
        let name = program.types.name("no such name");
        for id in program.defs.ids().collect::<Vec<_>>() {
            let own = program.defs[id].kind.clone();
            let parts = parts_of(&mut own.clone()).cloned().unwrap_or_default();
            for (n, part) in parts.iter().enumerate() {
                let (PartKind::Spread, Some(ty)) = (part.kind, part.ty) else {
                    continue;
                };
                let mut fields = program.types.fields(ty.ty).unwrap().to_vec();
                fields[0] = Field::required(name, fields[0].ty);
                let other = program.types.record(&fields);
                let symbol = name;
                let span = part.span;
                for (ty, name) in [(other, None), (ty.ty, Some(Name { symbol, span }))] {
                    let own_parts = parts_of(&mut program.defs[id].kind).unwrap();
                    own_parts[n].ty = Some(TypeRef { ty, span });
                    own_parts[n].name = name;
                    let errors = program.verify().err().unwrap_or_default();
                    assert_eq!(errors, [HirError::HeaderDiffers(id)]);
                    program.defs[id].kind = own.clone();
                    tried += 1;
                }
            }
        }
        program.verify().unwrap();
    }
    assert!(tried > 0);
}

/// A table with one of everything that a table can have, and its header.
struct Table {
    contents: TableDecl,
    parts: Vec<HeaderPart>,
    def: DefId,
    /// `T`, the other table.
    other: Ty,
    /// The row or `null`.
    own: Ty,
    /// The columns, the relations to many and the stored names.
    names: [Symbol; 7],
}

impl Table {
    fn new(w: &mut World) -> Table {
        let span = w.at(20);
        let def = w.p.def(
            Parent::Module(w.module),
            None,
            "Q",
            span,
            Visibility::Module,
        );
        let names = ["q", "t", "n", "qs", "ts", "q_id", "num"].map(|text| w.name(text));
        let [q, t, n, qs, ts, stored_q, stored_n] = names;
        let types = w.p.types_mut();
        types.declare(def, DeclKind::Table, "Q", &[]);
        let (row, other) = (types.declared(def, &[]), types.declared(w.table, &[]));
        let maybe = types.nullable(other);
        let own = types.nullable(row);
        let (id, other_id) = (types.id(row), types.id(other));
        let other_id = types.nullable(other_id);
        let (rows, others) = (types.list(row), types.list(other));
        let column = |name, ty, kind, stored_name| Column {
            name,
            ty,
            kind,
            default: None,
            unique: false,
            stored_name,
        };
        let to_one = |target| ColumnKind::ToOne {
            target,
            cascade: false,
        };
        let contents = TableDecl {
            stored_name: None,
            key: TableKey::Generated,
            columns: vec![
                column(q, id, to_one(def), Some(stored_q)),
                column(t, other_id, to_one(w.table), None),
                column(n, Ty::INT, ColumnKind::Stored, Some(stored_n)),
            ],
            many: vec![
                ToMany {
                    name: qs,
                    target: def,
                    via: Via::Field(q),
                },
                ToMany {
                    name: ts,
                    target: w.table,
                    via: Via::Table {
                        table: def,
                        near: q,
                        far: t,
                    },
                },
            ],
            uniques: vec![vec![0, 1], vec![2]],
            indexes: vec![vec![1, 2], vec![0]],
            policies: Vec::new(),
            invariants: Vec::new(),
        };
        let part = |kind, name: Option<Symbol>, ty: Option<Ty>| HeaderPart {
            kind,
            name: name.map(|symbol| Name { symbol, span }),
            ty: ty.map(|ty| TypeRef { ty, span }),
            span,
        };
        let key = |name| part(PartKind::KeyColumn, Some(name), None);
        let parts = vec![
            part(PartKind::Column, Some(q), Some(row)),
            part(PartKind::StoredName, Some(stored_q), None),
            part(PartKind::Column, Some(t), Some(maybe)),
            part(PartKind::ToMany, Some(qs), Some(rows)),
            part(PartKind::Via, Some(q), None),
            part(PartKind::ToMany, Some(ts), Some(others)),
            part(PartKind::Via, Some(q), None),
            part(PartKind::Unique, None, None),
            key(q),
            key(t),
            part(PartKind::Unique, None, None),
            key(n),
            part(PartKind::Index, None, None),
            key(t),
            key(n),
            part(PartKind::Index, None, None),
            key(q),
            part(PartKind::Column, Some(n), Some(Ty::INT)),
            part(PartKind::StoredName, Some(stored_n), None),
        ];
        Table {
            contents,
            parts,
            def,
            other,
            own,
            names,
        }
    }

    /// The part of this kind, counted from 0.
    fn part(&mut self, kind: PartKind, nth: usize) -> &mut HeaderPart {
        let place = self.place(kind, nth);
        &mut self.parts[place]
    }

    fn place(&self, kind: PartKind, nth: usize) -> usize {
        let of_kind = |(_, part): &(usize, &HeaderPart)| part.kind == kind;
        let found = self.parts.iter().enumerate().filter(of_kind).nth(nth);
        found.unwrap().0
    }

    fn typed(&mut self, kind: PartKind, nth: usize, ty: Ty) {
        self.part(kind, nth).ty.as_mut().unwrap().ty = ty;
    }

    fn named(&mut self, kind: PartKind, nth: usize, symbol: Symbol) {
        self.part(kind, nth).name.as_mut().unwrap().symbol = symbol;
    }

    fn without(&mut self, kind: PartKind, nth: usize) {
        let place = self.place(kind, nth);
        self.parts.remove(place);
    }
}

/// What it is, and what makes a table wrong in it.
type Fault = (&'static str, fn(&mut Table));

/// One thing that the header and the contents of a table say differently, or
/// that the contents have wrong.
const TABLES: &[Fault] = &[
    ("a relation as nullable", |t| {
        t.typed(PartKind::Column, 0, t.own);
    }),
    ("a nullable relation as required", |t| {
        t.typed(PartKind::Column, 1, t.other);
    }),
    ("a relation to another table", |t| {
        t.typed(PartKind::Column, 0, t.other);
    }),
    ("rows of another table", |t| {
        let of_other = t.part(PartKind::ToMany, 1).ty.unwrap().ty;
        t.typed(PartKind::ToMany, 0, of_other);
    }),
    ("the relation that leads back", |t| {
        t.named(PartKind::Via, 0, t.names[1]);
    }),
    ("the table in between", |t| {
        t.part(PartKind::Via, 1).name = None;
    }),
    ("a relation back that is none", |t| {
        t.contents.many[0].via = Via::Field(t.names[2]);
        t.named(PartKind::Via, 0, t.names[2]);
    }),
    ("a relation back to another table", |t| {
        t.contents.many[0].via = Via::Field(t.names[1]);
        t.named(PartKind::Via, 0, t.names[1]);
    }),
    ("the near side of the table in between", |t| {
        let (table, side) = (t.def, t.names[1]);
        let (near, far) = (side, side);
        t.contents.many[1].via = Via::Table { table, near, far };
    }),
    ("the far side of the table in between", |t| {
        let (table, side) = (t.def, t.names[0]);
        let (near, far) = (side, side);
        t.contents.many[1].via = Via::Table { table, near, far };
    }),
    ("a column of a constraint", |t| {
        t.without(PartKind::KeyColumn, 1);
    }),
    ("a column of an index", |t| {
        t.without(PartKind::KeyColumn, 4);
    }),
    ("the last column of the last index", |t| {
        t.without(PartKind::KeyColumn, 5);
    }),
    ("a constraint more in the contents", |t| {
        t.contents.uniques.push(vec![0]);
    }),
    ("an index more in the contents", |t| {
        t.contents.indexes.push(vec![0]);
    }),
    ("the stored name of the last column", |t| {
        t.without(PartKind::StoredName, 1);
    }),
    ("a stored name of the table", |t| {
        t.contents.stored_name = Some(t.names[5]);
    }),
    ("a key that is no column", |t| {
        t.contents.key = TableKey::Column(3);
    }),
];

#[test]
fn a_table_whose_header_and_contents_differ() {
    let refused = |change: fn(&mut Table)| {
        let mut own = DefId::new(0);
        let errors = refused_header(|w| {
            let mut table = Table::new(w);
            change(&mut table);
            own = table.def;
            let types = w.p.types_mut();
            types.set_contents(table.def, Contents::Table(table.contents));
            types.settle();
            let parts = table.parts;
            w.p.set_kind(table.def, DefKind::Table(TypeDecl { parts }));
        });
        (own, errors)
    };
    assert_eq!(refused(|_| {}).1, []);
    // The key may be a column, the last one too.
    let keyed = refused(|t| t.contents.key = TableKey::Column(2));
    assert_eq!(keyed.1, []);
    for &(what, change) in TABLES {
        let (def, errors) = refused(change);
        assert_eq!(errors, [HirError::HeaderDiffers(def)], "{what}");
    }
}
