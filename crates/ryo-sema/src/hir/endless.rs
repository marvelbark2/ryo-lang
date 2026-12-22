//! Every question about a program and its types has an answer, and soon:
//! whatever the types in it reach, share and hold. §1.4 allows 256 levels, and
//! nothing keeps a declaration from naming itself.

use super::loosened::{LEVELS, chain, doubled, generic, growing, in_time, of, settled};
use super::mistyped::{Pen, holding};
use super::*;
use crate::ty::{
    DeclKind, DefId, EntryRef, Field, LibraryPart, MapIds, Merge, ParamOwner, ResultType,
    Signature, Ty, TyKind, TypeRef, Types,
};

type Shape = (&'static str, fn(&mut Pen<'_>) -> Ty);

const SHAPES: &[Shape] = &[
    ("one that reaches itself", |p| chain(p, "A", Ty::INT)),
    ("two that reach each other", |p| {
        let defs = ["B", "C"].map(|name| p.w.declare(DeclKind::Record, name, &[]));
        let [b, c] = defs.map(|def| p.w.p.types_mut().declared(def, &[]));
        let (to_b, to_c) = (p.list(b), p.nullable(c));
        p.w.fill(defs[0], &[("next", to_c), ("x", Ty::INT)]);
        p.w.fill(defs[1], &[("next", to_b), ("x", Ty::STR)]);
        settled(p);
        b
    }),
    ("records that share what is below", |p| doubled(p, Ty::INT)),
    ("names that share what is below", |p| {
        let pair = generic(p, DeclKind::Record, "Pair", |_, _, param| {
            vec![("a", param), ("b", param)]
        });
        (0..LEVELS).fold(Ty::INT, |below, _| of(p, pair, below))
    }),
    ("enums that share what is below", |p| {
        let pair = generic(p, DeclKind::Enum, "Pair", |_, _, param| {
            vec![("a", param), ("b", param)]
        });
        (0..LEVELS).fold(Ty::INT, |below, _| of(p, pair, below))
    }),
    ("functions that share what is below", |p| {
        (0..LEVELS).fold(Ty::INT, |below, _| {
            p.w.p.types_mut().function(&[below], below)
        })
    }),
    ("lists in lists", |p| {
        (0..LEVELS).fold(Ty::INT, |below, _| p.list(below))
    }),
    ("a record that grows", |p| {
        let grows = generic(p, DeclKind::Record, "Grows", growing);
        of(p, grows, Ty::INT)
    }),
    ("an enum that grows", |p| {
        let grows = generic(p, DeclKind::Enum, "Grows", growing);
        of(p, grows, Ty::INT)
    }),
    ("a record that grows by an alias", |p| {
        let defs = [
            p.w.declare(DeclKind::Record, "Grows", &["T"]),
            p.w.declare(DeclKind::Alias, "Next", &["T"]),
        ];
        let [own, other] = defs.map(|def| p.w.p.types_mut().decl_param(def, 0));
        let next = of(p, defs[1], own);
        p.w.fill(defs[0], &[("next", next), ("x", own)]);
        let deeper = p.list(other);
        let deeper = of(p, defs[0], deeper);
        let deeper = p.nullable(deeper);
        p.w.fill(defs[1], &[("", deeper)]);
        settled(p);
        of(p, defs[0], Ty::INT)
    }),
    ("a type that grows in two ways", |p| {
        let grows = generic(p, DeclKind::Record, "Grows", |p, def, param| {
            let (list, nullable) = (p.list(param), p.nullable(param));
            let types = p.w.p.types_mut();
            let map = types.map(Ty::STR, param);
            let [list, map, nullable] =
                [list, map, nullable].map(|arg| types.declared(def, &[arg]));
            let ways = [list, map, nullable].map(|ty| types.list(ty));
            vec![("a", ways[0]), ("b", ways[1]), ("c", ways[2])]
        });
        of(p, grows, Ty::INT)
    }),
];

/// A program with values of a type, compared with each other, and a body of
/// `f` for that type and one for its lists.
fn with(shape: fn(&mut Pen<'_>) -> Ty) -> (Program, Ty) {
    let mut made = None;
    let program = holding(
        |p| {
            let ty = shape(p);
            made = Some(ty);
            let list = p.list(ty);
            p.w.instance(list);
            p.w.instance(ty);
            let (left, right) = (p.of("a", ty), p.of("b", ty));
            p.compare(BinaryOp::Eq, left, right)
        },
        false,
    );
    (program.expect("the program is accepted"), made.unwrap())
}

/// Asks everything that can be asked about one type.
fn ask(types: &mut Types, ty: Ty) {
    types.expand(ty);
    let some = types.without_null(ty);
    types.expand(some);
    let nullable = matches!(
        types.kind(types.resolve(ty)),
        TyKind::Nullable(_) | TyKind::Null
    );
    assert_eq!(types.is_nullable(ty), nullable);
    let answers = |ty| (types.value_kind(ty).answer, types.encoding(ty).answer);
    assert_eq!(answers(ty), answers(types.identity(ty).as_ty()));
    for ty in [ty, some, types.base(ty), types.identity(ty).as_ty()] {
        let text = types.show(ty).to_string();
        assert!(text.len() < 40_000, "{} bytes", text.len());
        let made = types.constructor_fields(ty);
        assert_eq!(
            types.fields(ty).is_some(),
            made.is_some() || types.row_table(ty).is_some()
        );
        for case in 0..types.cases(ty).map_or(0, <[_]>::len) {
            let case = u32::try_from(case).unwrap();
            assert!(types.payload(ty, case).is_some());
        }
        assert!(!types.is_plain_enum(ty) || types.cases(ty).is_some());
        assert!(types.conditions(ty).len() < 2 && types.same(ty, ty));
        let mut parts = 0;
        types.each_part(ty, &mut |_| parts += 1);
        assert!(parts < 9);
    }
}

#[test]
fn every_question_about_a_type_is_answered() {
    for &(what, shape) in SHAPES {
        let answer = in_time(move || {
            let (program, ty) = with(shape);
            let mut types = program.types.clone();
            for n in 0..types.len() {
                let ty = Ty::new(n);
                if ty != Ty::PLACEHOLDER {
                    ask(&mut types, ty);
                }
            }
            // Made anew, with other arguments, and in another table.
            for def in (0..types.def_count()).map(DefId::new) {
                let params = types
                    .decl_kind(def)
                    .map_or(0, |_| types.decl_params(def).len());
                if params == 1 {
                    let made = types.declared(def, &[ty]);
                    ask(&mut types, made);
                    let param = types.decl_param(def, 0);
                    let open = types.record(&[]);
                    let open = types.function(&[param, open], ty);
                    let put_in = types.substitute(open, ParamOwner::Def(def), &[made]);
                    ask(&mut types, put_in);
                }
            }
            let mut fork = types.fork();
            let made = fork.types.list(ty);
            let made = fork.types.map(Ty::STR, made);
            let taken = Merge::fork(&fork, &mut types).ty(made);
            ask(&mut types, taken);
        });
        assert!(answer.is_ok(), "{what}: {answer:?}");
    }
}

#[test]
fn every_question_about_a_program_is_answered() {
    for &(what, shape) in SHAPES {
        let answer = in_time(move || {
            let (mut program, ty) = with(shape);
            assert_eq!(program.verify(), Ok(()));
            let text = program.print();
            assert!(text.len() < 200_000, "{} bytes", text.len());
            let ids: Vec<BodyId> = program.bodies().ids().collect();
            for &id in &ids {
                assert!(text.contains(program.print_body(id).trim_end()));
            }
            // Each instance is found, and stands where its text says.
            let owner = |id: &BodyId| program.body(*id).owner;
            let args = |id: &BodyId| program.body(*id).type_args.clone();
            let mut instances = ids.iter().filter(|&id| args(id).contains(&ty));
            let instance = *instances.next_back().unwrap();
            assert_eq!(program.body_of(owner(&instance), &[ty]), Some(instance));
            let shown = program.bodies_of(owner(&instance)).map(|id| {
                let args = args(&id);
                args.first().map(|&ty| program.types.show(ty).to_string())
            });
            assert!(shown.collect::<Vec<_>>().is_sorted());
            // Everything that stands at a place in the source.
            let files = program
                .modules()
                .iter()
                .flat_map(|(_, module)| &module.files);
            let files: Vec<_> = files.map(|file| file.file).collect();
            for (file, offset) in files
                .iter()
                .flat_map(|&file| (0..70).map(move |n| (file, n)))
            {
                if let Some(found) = program.at(file, offset) {
                    let _ = program.declaration(&found);
                }
            }
            // An edit, and the way back into a builder and out again.
            for id in ids {
                let root = program.body(id).root;
                let (ty, span) = (program.body(id).expr(root).ty, program.body(id).span);
                let types = program.types.clone();
                let edited = program.edit(id, |edit, _| {
                    edit.each_value(&types, &mut |_| {});
                    edit.wrap(root, ty, |value| {
                        let (stmts, value) = (Vec::new(), Some(value));
                        ExprKind::Block(Block { stmts, value })
                    });
                    let root = Node::Expr(edit.body().root);
                    assert_eq!(edit.post_order().last(), Some(&root));
                });
                assert_eq!(edited, Ok(()), "{span:?}");
            }
            let again = program
                .clone()
                .reopen()
                .finish()
                .expect("it is accepted again");
            assert_eq!(again.print(), program.print());
        });
        assert!(answer.is_ok(), "{what}: {answer:?}");
    }
}

/// What is in `Grows<int>` names `Grows<[int]>`, which nobody made: a checker
/// reads it out and gives it to a node, a local or a header. Every type of a
/// finished program can be read all the same, and so the verifier can.
#[test]
fn a_type_read_out_of_a_growing_declaration_is_ready() {
    let steps = |wrong: bool| {
        holding(
            |p| {
                let grows = generic(p, DeclKind::Record, "Grows", growing);
                let ty = of(p, grows, Ty::INT);
                let next = p.name("next");
                let first = p.w.p.types().field(ty, next).unwrap().ty;
                let some = p.w.p.types().without_null(first);
                // What the second step leads to is made here, so that nothing
                // else prepares the type that it starts at.
                let ints = (0..2).fold(Ty::INT, |ty, _| p.list(ty));
                let second = of(p, grows, ints);
                let second = p.nullable(second);
                let second = p.or(second, first);
                p.wrong = wrong;
                let value = p.held("a", ty);
                let value = p.x(
                    first,
                    ExprKind::Field {
                        subject: value,
                        name: next,
                    },
                );
                let value = p.x(some, ExprKind::Narrow(value));
                let entry = EntryRef {
                    part: LibraryPart::Prelude(p.name("t")),
                    name: p.name("made"),
                    overload: 0,
                };
                let result = TypeRef {
                    ty: some,
                    span: p.span,
                };
                let signature = Signature {
                    type_params: Vec::new(),
                    params: Vec::new(),
                    result: ResultType::Written(result),
                };
                let implementation = Implementation::Native;
                let known = LibraryEntry {
                    signature,
                    implementation,
                };
                p.w.p.entry(entry, known);
                p.x(
                    p.or(second, first),
                    ExprKind::Field {
                        subject: value,
                        name: next,
                    },
                )
            },
            wrong,
        )
    };
    let errors = in_time(move || {
        let mut program = steps(false).expect("it is accepted");
        read(&program);
        // A pass goes one step on from what the last node has.
        let next = program.types.name("next");
        let last = program.bodies().iter().find_map(|(id, body)| {
            let mut fields = body.exprs().iter().rev();
            fields.find_map(|(_, expr)| match expr.kind {
                ExprKind::Field { .. } => Some((id, expr.ty)),
                _ => None,
            })
        });
        let (id, ty) = last.unwrap();
        let some = program.types.without_null(ty);
        let deeper = program.types.field(some, next).unwrap().ty;
        let edited = program.edit(id, |edit, _| edit.retype_local(LocalId::new(0), deeper));
        assert_eq!(edited, Ok(()));
        read(&program);
        // In a header, nothing here looks into what was not prepared.
        let next = program.types.without_null(deeper);
        let next = program.types.fields(next).unwrap()[0].ty;
        let is_main = |(id, def): (DefId, &Def)| match &def.kind {
            DefKind::Function(decl) => decl.signature.params.is_empty().then_some(id),
            _ => None,
        };
        let main = program.defs().iter().find_map(is_main).expect("main");
        let DefKind::Function(decl) = &mut program.def_mut(main).kind else {
            unreachable!("it is a function")
        };
        decl.signature.result = ResultType::Inferred(Some(next));
        assert!(program.verify().is_err() && !program.print().is_empty());
        steps(true).err()
    });
    let errors = errors.expect("no panic").expect("a wrong step is refused");
    assert!(
        matches!(errors[..], [HirError::WrongType { .. }]),
        "{errors:?}"
    );
}

/// Reads every type in the bodies and the library entries of a program, as a
/// pass does.
fn read(program: &Program) {
    let types = &program.types;
    let mut all = Read { types, count: 0 };
    for (_, body) in program.bodies().iter() {
        body.clone().map_ids(&mut all);
    }
    for (_, known) in program.library() {
        known.clone().map_ids(&mut all);
    }
    assert!(all.count > 9);
}

struct Read<'t> {
    types: &'t Types,
    count: usize,
}

impl MapIds for Read<'_> {
    fn ty(&mut self, ty: Ty) -> Ty {
        let some = self.types.without_null(ty);
        self.count += self.types.fields(some).map_or(0, <[Field]>::len);
        ty
    }
}
