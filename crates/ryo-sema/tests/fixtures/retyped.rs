//! That the verifier notices a node with another type, in whole programs.

use ryo_base::Span;
use ryo_sema::hir::{
    Block, Body, BodyId, BodyKind, BodyOwner, Call, Callee, ContextRef, DefKind, Edit, Expr,
    ExprId, ExprKind, HirError, LambdaId, LocalOrigin, NameRef, Node, PatId, PatKind, StmtKind,
    Subject, Verb, WalkEvent, fixtures,
};
use ryo_sema::ty::{DefId, Id, ResultType, Ty, Types};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Debug;

/// The most nodes of one kind that are tried in one program.
const TRIED: usize = 12;

/// Something that has a type.
#[derive(Clone, Copy)]
enum Typed {
    Expr(ExprId),
    Pat(PatId),
    Lambda(LambdaId),
    Body,
}

impl Typed {
    fn retype(self, edit: &mut Edit<'_>, ty: Ty) {
        match self {
            Typed::Expr(expr) => edit.retype(expr, ty),
            Typed::Pat(pat) => edit.retype_pat(pat, ty),
            Typed::Lambda(lambda) => edit.retype_result(Some(lambda), ty),
            Typed::Body => edit.retype_result(None, ty),
        }
    }
}

fn kind(of: &str, kind: &dyn Debug) -> String {
    let text = format!("{kind:?}");
    let end = text.find(|c: char| !c.is_ascii_alphanumeric());
    format!("{of} {}", &text[..end.unwrap_or(text.len())])
}

/// Every node but an operation on a table or a query has a type that follows
/// from what is around it.
#[test]
fn another_type_is_noticed() {
    let mut tried = BTreeSet::new();
    let mut passed = BTreeSet::new();
    let complete = fixtures::all().into_iter().map(fixtures::complete);
    for mut fixture in fixtures::all().into_iter().chain(complete) {
        let mut nodes: BTreeMap<String, Vec<(BodyId, Typed, Ty)>> = BTreeMap::new();
        for (id, body) in fixture.program.bodies().iter() {
            let mut add = |kind, node, ty| nodes.entry(kind).or_default().push((id, node, ty));
            // Nothing follows from a body that has an error in place of all.
            if body.expr(body.root).ty != Ty::ERROR {
                add(kind("body", &body.kind), Typed::Body, body.result);
            }
            for event in body.walk() {
                let WalkEvent::Enter(node) = event else {
                    continue;
                };
                match node {
                    Node::Expr(id) => {
                        let expr = body.expr(id);
                        add(kind("expr", &expr.kind), Typed::Expr(id), expr.ty);
                    }
                    Node::Pat(id) => {
                        let pat = body.pat(id);
                        add(kind("pat", &pat.kind), Typed::Pat(id), pat.ty);
                    }
                    Node::Lambda(id) => {
                        let result = body.lambda(id).result;
                        add("lambda".to_owned(), Typed::Lambda(id), result);
                    }
                    Node::Stmt(_) => {}
                }
            }
        }
        let program = &mut fixture.program;
        for (kind, nodes) in nodes {
            let step = nodes.len().div_ceil(TRIED);
            for &(id, node, own) in nodes.iter().step_by(step) {
                if own == Ty::ERROR {
                    continue;
                }
                let other = if own == Ty::DATE { Ty::BYTES } else { Ty::DATE };
                let edit = program.edit(id, |edit, _| node.retype(edit, other));
                edit.unwrap();
                tried.insert(kind.clone());
                if program.verify().is_ok() {
                    passed.insert(kind.clone());
                }
                program.edit(id, |edit, _| node.retype(edit, own)).unwrap();
            }
        }
        program.verify().unwrap();
    }
    assert_eq!(Vec::from_iter(passed), ["expr Operation"], "of {tried:#?}");
    let of = |what: &str| tried.iter().filter(|kind| kind.starts_with(what)).count();
    // Every kind of expression and of pattern but those of an error.
    assert_eq!((of("expr"), of("pat"), of("body")), (34, 9, 13));
}

/// The kind of a node, by its name, and what it is of.
fn named(body: &Body, node: Node) -> String {
    match node {
        Node::Expr(id) => match &body.expr(id).kind {
            ExprKind::Call(call) => format!("Call of{}", kind("", &call.callee)),
            ExprKind::Name(NameRef::Context(ContextRef::Request)) => "Name of req".into(),
            ExprKind::Name(name) => format!("Name of{}", kind("", name)),
            other => kind("", other).trim_start().to_owned(),
        },
        Node::Stmt(id) => match &body.stmt(id).kind {
            StmtKind::Assign { place, .. } if place.ty() == Ty::ERROR => {
                "Assign of an error".into()
            }
            other => kind("", other).trim_start().to_owned(),
        },
        Node::Pat(id) => kind("pattern", &body.pat(id).kind),
        Node::Lambda(_) => "lambda".to_owned(),
    }
}

/// `{ var v = <an error>; v }`: a value of any type with nothing wrong in it.
fn any_value(edit: &mut Edit<'_>, types: &mut Types, ty: Ty, span: Span) -> ExprKind {
    let local = edit.add_local(types.name("v"), ty, span, LocalOrigin::Var);
    let value = edit.add(Ty::ERROR, span, ExprKind::Error(Vec::new()));
    let var = StmtKind::Var {
        local,
        ty: None,
        value,
    };
    let stmts = vec![edit.add_stmt(span, var)];
    let value = Some(edit.add(ty, span, ExprKind::Local(local)));
    ExprKind::Block(Block { stmts, value })
}

fn another(own: Ty) -> Ty {
    if own == Ty::DATE { Ty::BYTES } else { Ty::DATE }
}

/// Tries `change` on some expressions of each group in every program, and
/// gives the groups of which the verifier accepted one, or refused it for
/// something else.
fn accepted(
    group: impl Fn(&Body, ExprId) -> Option<String>,
    change: impl Fn(&mut Edit<'_>, &mut Types, ExprId),
    wanted: fn(&HirError) -> bool,
) -> (BTreeSet<String>, BTreeSet<String>) {
    let (mut tried, mut passed) = (BTreeSet::new(), BTreeSet::new());
    for mut fixture in fixtures::all() {
        let program = &mut fixture.program;
        let mut groups: BTreeMap<String, Vec<(BodyId, ExprId)>> = BTreeMap::new();
        for (id, body) in program.bodies().iter() {
            for event in body.walk() {
                if let WalkEvent::Enter(Node::Expr(expr)) = event
                    && body.expr(expr).ty != Ty::ERROR
                    && let Some(group) = group(body, expr)
                {
                    groups.entry(group).or_default().push((id, expr));
                }
            }
        }
        for (group, nodes) in groups {
            let step = nodes.len().div_ceil(TRIED);
            for &(id, expr) in nodes.iter().step_by(step) {
                let own = program.body(id).clone();
                let edited = program.edit(id, |edit, types| change(edit, types, expr));
                // What declares a local that is used elsewhere stays.
                if edited.is_ok() {
                    tried.insert(group.clone());
                    let errors = program.verify().err().unwrap_or_default();
                    if !errors.iter().any(wanted) {
                        passed.insert(group.clone());
                    }
                }
                *program.body_mut(id) = own;
            }
        }
        program.verify().unwrap();
    }
    (tried, passed)
}

/// What stands in a node has the type that the node asks for: another value
/// in its place is noticed though nothing is wrong with the value.
#[test]
fn another_value_is_noticed() {
    let group = |body: &Body, expr: ExprId| {
        let mut found = None;
        let mut around = None;
        let mut walk = body.walk();
        while let Some(event) = walk.next() {
            if event == WalkEvent::Enter(Node::Expr(expr)) {
                around = walk.ancestors().last().copied();
                break;
            }
        }
        if let Some(around) = around {
            let mut place = 0;
            body.each_child(around, &mut |child| {
                if child == Node::Expr(expr) {
                    found = Some(place);
                }
                place += 1;
            });
            let place = found?.min(3);
            return Some(format!("{} at {place}", named(body, around)));
        }
        Some(kind("the value of", &body.kind))
    };
    let (tried, passed) = accepted(
        group,
        |edit, types, expr| {
            let (ty, span) = (edit.body().expr(expr).ty, edit.body().expr(expr).span);
            let kind = any_value(edit, types, another(ty), span);
            edit.replace(expr, another(ty), kind);
        },
        |_| true,
    );
    let of_operation = |group: &&String| !group.starts_with("Operation at");
    let passed: Vec<&str> = passed
        .iter()
        .filter(of_operation)
        .map(String::as_str)
        .collect();
    let free = [
        "Assign of an error at 0",
        // `str(x)` takes whatever has a text form, as a hole does.
        "Call of Convert at 0",
        "Element at 0",
        "Element at 1",
        "Element at 2",
        "Element at 3",
        "Error at 1",
        "Fragment at 1",
        "Fragment at 2",
        // The branches of an `if` that is a statement.
        "If at 1",
        "If at 2",
        "Template at 0",
        "Template at 1",
        "Template at 2",
        "Template at 3",
        // Whatever becomes a response.
        "the value of Route",
    ];
    assert_eq!(passed, free, "of {tried:#?}");
    assert!(tried.len() > 90, "{}", tried.len());
}

/// The type of a node follows from what is in it, whatever is around it: a
/// wrong one is noticed though the value is dropped.
#[test]
fn a_wrong_type_is_noticed_at_the_node() {
    let group = |body: &Body, expr| Some(named(body, Node::Expr(expr)));
    let (tried, passed) = accepted(
        group,
        |edit, types, expr| {
            let Expr { ty, span, kind } = edit.body().expr(expr).clone();
            let other = another(ty);
            let ExprKind::Block(Block { mut stmts, value }) = any_value(edit, types, ty, span)
            else {
                unreachable!()
            };
            let node = edit.add(other, span, kind);
            let held = StmtKind::Let {
                pat: edit.add_pat(other, span, PatKind::Wildcard),
                ty: None,
                value: node,
            };
            stmts.push(edit.add_stmt(span, held));
            edit.replace(expr, ty, ExprKind::Block(Block { stmts, value }));
        },
        |_| true,
    );
    // The type of `req` is known to the checker, not to the program.
    let free = ["Name of req", "Operation"];
    assert_eq!(Vec::from_iter(passed), free, "of {tried:#?}");
    assert!(tried.len() > 40, "{}", tried.len());
}

/// A name that stands for something of another kind.
#[test]
fn a_definition_of_another_kind_is_refused() {
    let defs = |kind: &ExprKind| match kind {
        ExprKind::Name(
            NameRef::Function { .. }
            | NameRef::ClientFn(_)
            | NameRef::Let(_)
            | NameRef::Table(_)
            | NameRef::Context(ContextRef::Def(_)),
        )
        | ExprKind::Operation {
            subject: Subject::Table { .. },
            ..
        } => true,
        ExprKind::Call(call) => matches!(
            call.callee,
            Callee::Function { .. } | Callee::Job(_) | Callee::ClientFn(_) | Callee::Error(_)
        ),
        _ => false,
    };
    let group = |body: &Body, expr| {
        let is_one = defs(&body.expr(expr).kind);
        is_one.then(|| named(body, Node::Expr(expr)))
    };
    // The library's types come first, and are none of these.
    let other = DefId::new(0);
    let wanted = |error: &HirError| matches!(error, HirError::WrongDef { .. });
    let (tried, passed) = accepted(
        group,
        |edit, _, expr| {
            let Expr { ty, mut kind, .. } = edit.body().expr(expr).clone();
            let (ExprKind::Name(
                NameRef::Function { def, .. }
                | NameRef::ClientFn(def)
                | NameRef::Let(def)
                | NameRef::Table(def)
                | NameRef::Context(ContextRef::Def(def)),
            )
            | ExprKind::Call(Call {
                callee:
                    Callee::Function { def, .. }
                    | Callee::Job(def)
                    | Callee::ClientFn(def)
                    | Callee::Error(def),
                ..
            })
            | ExprKind::Operation {
                subject: Subject::Table { def, .. },
                ..
            }) = &mut kind
            else {
                unreachable!()
            };
            *def = other;
            edit.replace(expr, ty, kind);
        },
        wanted,
    );
    assert_eq!(Vec::from_iter(passed), [""; 0]);
    assert_eq!(tried.len(), 10, "{tried:#?}");
}

/// One type argument more than the callee has parameters.
#[test]
fn a_type_argument_too_many_is_refused() {
    let args = |kind: &mut ExprKind| match kind {
        ExprKind::Name(NameRef::Function { type_args, .. } | NameRef::Entry { type_args, .. }) => {
            type_args.push(Ty::INT);
            true
        }
        ExprKind::Call(call) | ExprKind::Update { call, .. } => match &mut call.callee {
            Callee::Function { type_args, .. } | Callee::Library { type_args, .. } => {
                type_args.push(Ty::INT);
                true
            }
            _ => false,
        },
        _ => false,
    };
    let (tried, passed) = accepted(
        |body, expr| {
            let has = args(&mut body.expr(expr).kind.clone());
            has.then(|| named(body, Node::Expr(expr)))
        },
        |edit, _, expr| {
            let Expr { ty, mut kind, .. } = edit.body().expr(expr).clone();
            args(&mut kind);
            edit.replace(expr, ty, kind);
        },
        |error| matches!(error, HirError::TypeArguments(_)),
    );
    assert_eq!(Vec::from_iter(passed), [""; 0]);
    assert_eq!(tried.len(), 5, "{tried:#?}");
}

/// A field or a relation that the value does not have.
#[test]
fn a_member_that_is_not_there_is_refused() {
    let has = |kind: &ExprKind| {
        matches!(
            kind,
            ExprKind::Field { .. } | ExprKind::OwnField(_) | ExprKind::Relation { .. }
        )
    };
    let (tried, passed) = accepted(
        |body, expr| has(&body.expr(expr).kind).then(|| named(body, Node::Expr(expr))),
        |edit, types, expr| {
            let Expr { ty, mut kind, .. } = edit.body().expr(expr).clone();
            if let ExprKind::Field { name, .. }
            | ExprKind::OwnField(name)
            | ExprKind::Relation { name, .. } = &mut kind
            {
                *name = types.name("no such name");
            }
            edit.replace(expr, ty, kind);
        },
        |error| matches!(error, HirError::UnknownMember(_)),
    );
    assert_eq!(Vec::from_iter(passed), [""; 0]);
    assert_eq!(tried.len(), 3, "{tried:#?}");
}

/// A route that always throws has the result `never`.
#[test]
fn a_route_without_a_result_has_none() {
    let mut program = fixtures::harbour().program;
    let is_route = |(id, body): (BodyId, &Body)| match body.owner {
        BodyOwner::Def(def) => {
            let kind = &program.def(def).kind;
            matches!(kind, DefKind::Route(route) if route.verb != Verb::Ws).then_some(id)
        }
        _ => None,
    };
    let id = program.bodies().iter().find_map(is_route).unwrap();
    for (result, errors) in [
        (Ty::NEVER, Vec::new()),
        (Ty::DATE, vec![HirError::BodyDiffers(id)]),
    ] {
        let throws = |edit: &mut Edit<'_>, _: &mut Types| {
            let root = edit.body().root;
            let span = edit.body().expr(root).span;
            let error = edit.add(Ty::ERROR, span, ExprKind::Error(Vec::new()));
            edit.replace(root, Ty::NEVER, ExprKind::Throw(error));
            edit.retype_result(None, result);
        };
        program.edit(id, throws).unwrap();
        assert_eq!(program.verify().err().unwrap_or_default(), errors);
    }
}

/// The value and the result of a body agree with each other and not with the
/// owner; and in a route, where every result becomes a response, a construct
/// has the type of its branches.
#[test]
fn a_body_yields_what_its_owner_says() {
    let (mut kinds, mut routes) = (BTreeSet::new(), 0);
    for mut fixture in fixtures::all() {
        let program = &mut fixture.program;
        for id in program.bodies().ids().collect::<Vec<_>>() {
            let own = program.body(id).clone();
            if own.expr(own.root).ty == Ty::ERROR {
                continue;
            }
            let (ty, span) = (another(own.result), own.expr(own.root).span);
            program
                .edit(id, |edit, types| {
                    let kind = any_value(edit, types, ty, span);
                    edit.replace(own.root, ty, kind);
                    edit.retype_result(None, ty);
                })
                .unwrap();
            let differs = |error: &HirError| *error == HirError::BodyDiffers(id);
            let errors = program.verify().err().unwrap_or_default();
            let is_noticed = errors.iter().any(differs);
            let is_free = match own.owner {
                // What an option takes is known to the checker, and a route
                // may yield whatever becomes a response.
                BodyOwner::Site(_) => own.kind == BodyKind::Option,
                BodyOwner::Def(def) => match &program.def(def).kind {
                    DefKind::Route(route) => route.verb != Verb::Ws,
                    // Each instance has the result that follows from its body.
                    DefKind::Function(function) => {
                        !own.type_args.is_empty()
                            && function.signature.result == ResultType::Inferred(None)
                    }
                    _ => false,
                },
                // One body for every instance.
                BodyOwner::EntryDefault { .. } => program.types.has_param(own.result),
            };
            assert_eq!(is_noticed, !is_free, "{:?} {:?}", own.kind, own.owner);
            kinds.insert((kind("", &own.kind), is_noticed));
            *program.body_mut(id) = own.clone();
            let BodyOwner::Def(def) = own.owner else {
                continue;
            };
            if !matches!(program.def(def).kind, DefKind::Route(_)) {
                continue;
            }
            let mut chain = vec![own.root];
            while let ExprKind::Block(Block {
                value: Some(value), ..
            }) = own.expr(chain[chain.len() - 1]).kind
            {
                chain.push(value);
            }
            let last = &own.expr(chain[chain.len() - 1]).kind;
            if matches!(
                last,
                ExprKind::If { .. } | ExprKind::Match { .. } | ExprKind::Catch { .. }
            ) {
                let retype = |edit: &mut Edit<'_>, _: &mut Types| {
                    chain.iter().for_each(|&expr| edit.retype(expr, Ty::DATE));
                };
                program.edit(id, retype).unwrap();
                assert!(program.verify().is_err());
                routes += 1;
                *program.body_mut(id) = own;
            }
        }
        program.verify().unwrap();
    }
    let noticed = kinds.iter().filter(|(_, is_noticed)| *is_noticed);
    assert_eq!((noticed.count(), kinds.len()), (12, 16), "{kinds:#?}");
    // One route of the programs ends in a branch.
    assert_eq!(routes, 1);
}
