//! The rules by which the slots are computed, each on a body of its own: the
//! exported programs show most of them only together with others.

use super::super::refused::{arg, call, int, nothing};
use super::super::*;
use super::{EntryFacts, all, complete, facts};
use crate::ty::{
    DefId, EntryRef, Field, LibraryPart, Name, Param, ParamDefault, ParamForm, ParamOwner,
    ResultType, Signature, Ty, TypeParam, TypeParamDecl, Types,
};
use ryo_base::Span;
use ryo_sig::{Effect, Effects};

/// The completed reading room, opened again to make bodies in it. Its table
/// `Loan` has policies, which read the contexts `reader` and `me`.
struct Room {
    p: ProgramBuilder,
    library: Vec<EntryFacts>,
    span: Span,
}

impl Room {
    fn new() -> Room {
        let mut all = all().into_iter();
        let room = all.find(|it| it.name == "reading_room").unwrap();
        let room = complete(room);
        let (_, body) = room.program.bodies().iter().next().unwrap();
        Room {
            span: body.expr(body.root).span,
            library: room.library,
            p: room.program.reopen(),
        }
    }

    fn def(&self, path: &str) -> DefId {
        let program = self.p.program();
        let mut defs = program.defs().iter();
        let is_it = |def: DefId| program.types.path(def) == path;
        defs.find(|(def, _)| is_it(*def)).expect(path).0
    }

    /// The type `id<…>` of a table.
    fn id(&mut self, table: &str) -> Ty {
        let table = self.def(table);
        let types = self.p.types_mut();
        let row = types.declared(table, &[]);
        types.id(row)
    }

    /// An entry of the library that does nothing by itself.
    fn entry(&mut self, name: &str) -> EntryRef {
        let entry = EntryRef {
            part: LibraryPart::Prelude(self.p.name("rules")),
            name: self.p.name(name),
            overload: 0,
        };
        self.library.push(EntryFacts {
            entry,
            errors: ErrorSet::new(),
            effects: Effects::NONE,
            can_wait: false,
            is_test: false,
        });
        entry
    }

    /// Something with one parameter that does nothing by itself, and the type
    /// that an argument for it has. `param` makes the type of the parameter
    /// from the type parameter `T`, whose argument is `type_arg`.
    fn callee(
        &mut self,
        b: &mut BodyBuilder,
        called: Called,
        param: impl FnOnce(&mut Types, Ty) -> Ty,
        type_arg: Option<Ty>,
    ) -> (Callee, Ty) {
        let span = self.span;
        let name = |symbol| Name { symbol, span };
        let own = name(self.p.name("T"));
        if called == Called::Value {
            let types = self.p.types_mut();
            let given = param(types, Ty::ERROR);
            let ty = types.function(&[given], Ty::INT);
            let local = b.param(self.p.name("f"), ty, span, LocalOrigin::Param(0));
            let value = b.expr(ty, span, ExprKind::Local(local));
            return (Callee::Value(value), given);
        }
        let owner = if called == Called::Entry {
            ParamOwner::Entry(self.entry("given"))
        } else {
            let lend = self.def("reading_room.desk.lend");
            let parent = self.p.program().def(lend).parent;
            let symbol = Some(name(self.p.name("given")));
            let def = self
                .p
                .def(parent, symbol, "given", span, Visibility::Module);
            ParamOwner::Def(def)
        };
        let types = self.p.types_mut();
        let own_ty = types.param(TypeParam {
            owner,
            index: 0,
            name: own.symbol,
        });
        let ty = param(types, own_ty);
        let given = type_arg.map_or(ty, |arg| types.substitute(ty, owner, &[arg]));
        let signature = Signature {
            type_params: vec![TypeParamDecl {
                name: own,
                bound: None,
            }],
            params: vec![Param {
                name: own,
                form: ParamForm::Value(ty),
                type_span: span,
                default: ParamDefault::None,
            }],
            result: ResultType::Inferred(Some(Ty::INT)),
        };
        let type_args = type_arg.into_iter().collect();
        let callee = match owner {
            ParamOwner::Def(def) => {
                let component = false;
                let decl = FunctionDecl {
                    signature,
                    component,
                };
                self.p.set_kind(def, DefKind::Function(decl));
                Callee::Function { def, type_args }
            }
            ParamOwner::Entry(entry) => {
                let implementation = Implementation::Native;
                let known = LibraryEntry {
                    signature,
                    implementation,
                };
                self.p.entry(entry, known);
                Callee::Library {
                    entry,
                    type_args,
                    job: None,
                    choices: Vec::new(),
                }
            }
        };
        (callee, given)
    }

    /// The slots of a body and of its lambdas.
    fn slots(
        mut self,
        kind: BodyKind,
        make: impl FnOnce(&mut Room, &mut BodyBuilder) -> ExprId,
    ) -> (Slots, Vec<Slots>) {
        let owner = BodyOwner::Def(self.def("reading_room.desk.lend"));
        let mut b = BodyBuilder::new(owner, kind, self.span);
        let root = make(&mut self, &mut b);
        let body = b.finish(root, Ty::VOID, self.p.types()).unwrap();
        facts::of_body(&self.p.finish_unchecked(), &self.library, &body)
    }
}

/// `table.name(args)`.
fn operation(
    room: &mut Room,
    b: &mut BodyBuilder,
    table: &str,
    name: &str,
    args: Vec<Arg>,
) -> ExprId {
    let (def, span) = (room.def(table), room.span);
    let symbol = room.p.name(name);
    let kind = ExprKind::Operation {
        subject: Subject::Table { def, span },
        name: Name { symbol, span },
        args,
        it: None,
    };
    b.expr(Ty::INT, span, kind)
}

/// What is around a value, from the outside in.
#[derive(Clone, Copy)]
enum Around {
    /// A call of an entry of the library that is given a lambda.
    Entry(&'static str),
    /// One of a function of the program.
    Function,
    /// An operation on a table without policies.
    Operation,
    /// A branch of a `parallel`.
    Parallel,
    /// A lambda that nothing calls.
    Lambda,
}

/// `Loan.count()`, and what is around it.
fn count(room: &mut Room, b: &mut BodyBuilder, around: &[Around]) -> ExprId {
    let span = room.span;
    let Some((first, inside)) = around.split_first() else {
        return operation(room, b, "reading_room.Loan", "count", Vec::new());
    };
    let inside = count(room, b, inside);
    let lambda = b.lambda(Vec::new(), inside, Ty::INT, span);
    if let Around::Parallel = first {
        let branch = Branch {
            pat: None,
            ty: None,
            lambda,
            span,
        };
        let stmts = vec![b.stmt(span, StmtKind::Parallel(vec![branch]))];
        let block = Block { stmts, value: None };
        return b.expr(Ty::VOID, span, ExprKind::Block(block));
    }
    let function = room.p.types_mut().function(&[], Ty::INT);
    let lambda = b.expr(function, span, ExprKind::Lambda(lambda));
    let args = vec![arg(0, lambda)];
    let callee = match first {
        Around::Entry(name) => Callee::Library {
            entry: room.entry(name),
            type_args: Vec::new(),
            job: None,
            choices: Vec::new(),
        },
        Around::Function => Callee::Function {
            def: room.def("reading_room.desk.noted"),
            type_args: Vec::new(),
        },
        Around::Operation => return operation(room, b, "reading_room.Copy", "where", args),
        Around::Lambda | Around::Parallel => return lambda,
    };
    b.expr(Ty::INT, span, call(callee, args, Vec::new()))
}

/// Whether policies count for the statement in the slots of the body and of
/// each lambda around the statement, the innermost first.
fn is_on(kind: BodyKind, around: &[Around]) -> Vec<bool> {
    let (root, lambdas) = Room::new().slots(kind, |room, b| count(room, b, around));
    // The table is read, whether or not a policy says what of it.
    let slots: Vec<&Slots> = [&root].into_iter().chain(&lambdas).collect();
    assert!(
        slots
            .iter()
            .all(|slots| !slots.tables_read.as_ref().unwrap().is_empty())
    );
    slots
        .iter()
        .map(
            |slots| match slots.policy_contexts.as_ref().unwrap().len() {
                0 => false,
                2 => true,
                other => panic!("{other} contexts"),
            },
        )
        .collect()
}

/// §21.5(1): what is over before the `sudo` is over sends its statements
/// without policies, and nothing else does. A test is like one (§29.6(2)).
#[test]
fn policies_are_off_in_sudo_and_in_a_test() {
    use Around::{Entry, Function, Lambda, Operation, Parallel};
    let sudo = Entry("sudo");
    let (commit, response) = (Entry("after_commit"), Entry("after_response"));
    let (stream, context) = (Entry("stream"), Entry("with_context"));
    // What is around the statement, and whether policies are on in the root
    // and in the lambdas, for a function and for a test.
    let cases: &[(&[Around], &[bool], &[bool])] = &[
        (&[], &[true], &[false]),
        (&[sudo], &[false, false], &[false, false]),
        (&[context], &[true, true], &[false, false]),
        (&[Operation], &[true, true], &[false, false]),
        (&[Parallel], &[true, true], &[false, false]),
        (&[commit], &[true, true], &[true, true]),
        (&[response], &[true, true], &[true, true]),
        (&[stream], &[true, true], &[true, true]),
        (&[Function], &[true, true], &[true, true]),
        (&[Lambda], &[true, true], &[true, true]),
        (&[sudo, context], &[false; 3], &[false; 3]),
        (&[sudo, Parallel], &[false; 3], &[false; 3]),
        (&[sudo, commit], &[true; 3], &[true; 3]),
        (&[sudo, stream, context], &[true; 4], &[true; 4]),
        (&[commit, sudo], &[false; 3], &[false; 3]),
    ];
    for (n, (around, function, test)) in cases.iter().enumerate() {
        assert_eq!(is_on(BodyKind::Function, around), *function, "case {n}");
        assert_eq!(is_on(BodyKind::Test, around), *test, "case {n}, in a test");
    }
}

/// §21.3(2): an id is looked up if its table has a policy for reading, however
/// deep it is in a value, and what the row holds is not.
#[test]
fn an_id_is_looked_up_under_a_policy() {
    let reads = |make: fn(&mut Room) -> Ty| {
        let mut room = Room::new();
        let ty = make(&mut room);
        let loan = room.def("reading_room.Loan");
        let slots = facts::of_ids_in(&room.p.finish_unchecked(), &room.library, ty);
        let read = slots.tables_read.unwrap();
        let is_read = slots.effects.unwrap().contains(Effect::DbRead);
        assert_eq!(slots.policy_contexts.unwrap().is_empty(), !is_read);
        assert!(read.is_empty() != is_read && read.iter().all(|&def| def == loan));
        is_read
    };
    assert!(reads(|room| room.id("reading_room.Loan")));
    assert!(reads(|room| {
        let id = room.id("reading_room.Loan");
        let types = room.p.types_mut();
        let maybe = types.nullable(id);
        types.list(maybe)
    }));
    assert!(reads(|room| {
        let (id, x) = (room.id("reading_room.Loan"), room.p.name("x"));
        let types = room.p.types_mut();
        let record = types.record(&[Field::optional(x, id)]);
        types.map(Ty::STR, record)
    }));
    assert!(!reads(|room| room.id("reading_room.Copy")));
    // A remark has the id of a loan, and the id of a remark has none.
    assert!(!reads(|room| room.id("reading_room.Remark")));
    assert!(!reads(|_| Ty::STR));
}

/// §16.4(3): the ids in a message are looked up in its turn, and an error
/// there ends the connection.
#[test]
fn the_ids_in_a_message_are_looked_up_where_it_is_received() {
    for (name, table, is_read) in [
        ("each", "reading_room.Loan", true),
        ("fold", "reading_room.Loan", true),
        ("each", "reading_room.Copy", false),
        ("log", "reading_room.Loan", false),
    ] {
        let (root, _) = Room::new().slots(BodyKind::Function, |room, b| {
            let (message, span) = (room.id(table), room.span);
            let nothing = nothing(b, span);
            let param = room.p.name("message");
            let param = b.local(param, message, span, LocalOrigin::Lambda(0));
            let lambda = b.lambda(vec![param], nothing, Ty::VOID, span);
            let ty = room.p.types_mut().function(&[message], Ty::VOID);
            let lambda = b.expr(ty, span, ExprKind::Lambda(lambda));
            let callee = Callee::Library {
                entry: room.entry(name),
                type_args: vec![message],
                job: None,
                choices: Vec::new(),
            };
            let args = vec![arg(0, int(b, span)), arg(1, lambda)];
            b.expr(Ty::VOID, span, call(callee, args, Vec::new()))
        });
        let effects = root.effects.unwrap();
        assert_eq!(effects.contains(Effect::DbRead), is_read, "{name}");
        assert_eq!(root.tables_read.unwrap().len(), usize::from(is_read));
        let contexts = root.policy_contexts.unwrap().len();
        assert_eq!(contexts, if is_read { 2 } else { 0 }, "{name}");
        assert!(root.errors.unwrap().is_empty(), "{name}");
    }
}

/// What a call goes to.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Called {
    /// An entry of the library.
    Entry,
    /// A function of the program.
    Function,
    /// A function value, here a parameter: it has no type parameters.
    Value,
}

/// §9.8(2), §10.3(3), §10.5(1): what a function that a call is given throws and
/// waits for is the call's if its parameter is function-typed. What it does,
/// reads and writes counts either way: the call may keep it for later, as one
/// with a parameter whose type is nullable does. If what is called is itself a
/// value, the call can wait whatever it is given (D-47).
#[test]
fn what_a_call_cannot_run_adds_no_error_and_no_wait() {
    type Made = fn(&mut Types, Ty, Ty) -> Ty;
    let nullable: Made = |types, function, _| types.nullable(function);
    // The type of the parameter, made from a function type and from a type
    // parameter, the type argument if there is one, and what counts.
    let cases: [(Made, Option<Made>, bool); 6] = [
        (|_, function, _| function, None, true),
        (nullable, None, false),
        (|_, _, own| own, Some(|_, function, _| function), true),
        (|_, _, own| own, Some(nullable), false),
        (
            |types, _, own| types.nullable(own),
            Some(|_, function, _| function),
            false,
        ),
        (|types, function, _| types.list(function), None, false),
    ];
    let callees = [Called::Entry, Called::Function, Called::Value];
    for (n, (param, type_arg, counts)) in cases.into_iter().enumerate() {
        for (called, lambda) in callees.iter().flat_map(|&it| [(it, true), (it, false)]) {
            if called == Called::Value && type_arg.is_some() {
                continue;
            }
            let what = format!("case {n}, {called:?}, lambda: {lambda}");
            let (root, lambdas) = Room::new().slots(BodyKind::Function, |room, b| {
                let span = room.span;
                let function = room.p.types_mut().function(&[], Ty::INT);
                let make = |types: &mut Types, own| param(types, function, own);
                let type_arg = type_arg.map(|make| {
                    let types = room.p.types_mut();
                    make(types, function, Ty::ERROR)
                });
                let (callee, given) = room.callee(b, called, make, type_arg);
                let mut value = if lambda {
                    let inside = count(room, b, &[]);
                    let lambda = b.lambda(Vec::new(), inside, Ty::INT, span);
                    b.expr(function, span, ExprKind::Lambda(lambda))
                } else {
                    let def = room.def("reading_room.desk.lend");
                    let name = NameRef::Function {
                        def,
                        type_args: Vec::new(),
                    };
                    b.expr(function, span, ExprKind::Name(name))
                };
                if given != function {
                    let kind = ExprKind::Convert {
                        operand: value,
                        conversion: Conversion::Nullable,
                    };
                    value = b.expr(given, span, kind);
                }
                let mut arg = arg(0, value);
                if called == Called::Value {
                    arg.param = ArgParam::Position(0);
                }
                b.expr(Ty::INT, span, call(callee, vec![arg], Vec::new()))
            });
            // A function that is named counts with its errors wherever it is.
            let throws = !root.errors.unwrap().is_empty();
            assert_eq!(throws, counts || !lambda, "{what}");
            let waits = counts || called == Called::Value;
            assert_eq!(root.can_wait, Some(waits), "{what}");
            assert!(root.effects.unwrap().contains(Effect::DbRead), "{what}");
            assert!(!root.tables_read.unwrap().is_empty(), "{what}");
            assert!(!root.policy_contexts.unwrap().is_empty(), "{what}");
            for own in lambdas {
                assert!(!own.errors.unwrap().is_empty(), "{what}");
                assert_eq!(own.can_wait, Some(true), "{what}");
            }
        }
    }
}

/// §13.2: what `respond` is given becomes a response, unless nothing comes of
/// it.
#[test]
fn a_call_given_what_yields_nothing_gets_no_conversion() {
    let mut all = all().into_iter();
    let mut harbour = all.find(|it| it.name == "harbour").unwrap();
    let program = &mut harbour.program;
    let given = |(_, expr): (ExprId, &Expr)| match &expr.kind {
        ExprKind::Call(Call {
            callee: Callee::Library { entry, .. },
            args,
            ..
        }) if program.types.text(entry.name) == "respond" => match args[0].value {
            ArgValue::Expr(value) => Some(value),
            _ => None,
        },
        _ => None,
    };
    let given_in = |(id, body): (BodyId, &Body)| Some((id, body.exprs().iter().find_map(given)?));
    let found = program.bodies().iter().find_map(given_in);
    let (body, value) = found.expect("harbour responds");
    let edited = program.edit(body, |edit, _| {
        let span = edit.body().expr(value).span;
        let thrown = edit.add(Ty::ERROR, span, ExprKind::Error(Vec::new()));
        edit.replace(value, Ty::NEVER, ExprKind::Throw(thrown));
    });
    edited.expect("it reads a local and declares none");
    // The verifier is asked there.
    let done = complete(harbour).program;
    let kind = &done.body(body).expr(value).kind;
    assert!(matches!(kind, ExprKind::Throw(_)), "{kind:?}");
}
