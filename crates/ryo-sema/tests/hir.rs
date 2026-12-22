//! Bodies and programs as data: walking, changing and mapping them, the
//! limits of §1.4, and depth on a small stack.

#![forbid(unsafe_code)]

use ryo_base::{FileId, SourceDb, Span, Symbol, TextRange};
use ryo_sema::hir::{
    BinaryOp, Block, Body, BodyBuilder, BodyKind, BodyOwner, Call, CallForm, Callee, Conversion,
    DefKind, Edit, ErrorSet, ExprId, ExprKind, FunctionDecl, ItRole, Literal, LiteralKind, LocalId,
    LocalOrigin, ModuleFile, Node, Over, Parent, PatKind, Program, ProgramBuilder, ProjectEntry,
    Slots, StmtKind, TreeError, UnaryOp, Value, ValueSlot, Visibility, WalkEvent,
};
use ryo_sema::ty::{
    CaseDecl, Contents, DeclKind, DefId, Field, Id, IdMap, Merge, Name, Param, ParamDefault,
    ParamForm, RecordDecl, ResultType, Signature, Ty, Types,
};
use ryo_sig::{Effect, Effects};
use std::collections::BTreeSet;
use std::time::{Duration, Instant};

const TEXT: &str = "0123456789012345678901234567890123456789";

fn file() -> FileId {
    SourceDb::new().add("a.ryo", TEXT).unwrap()
}

fn at(start: u32) -> Span {
    Span::new(file(), TextRange::at(start, 1))
}

fn literal(b: &mut BodyBuilder, text: &str) -> ExprId {
    let kind = LiteralKind::Int;
    b.expr(
        Ty::INT,
        at(0),
        ExprKind::Literal(Literal {
            kind,
            text: text.into(),
            value: None,
        }),
    )
}

fn body(types: &mut Types, name: &str) -> BodyBuilder {
    let def = types.add_def(name);
    BodyBuilder::new(BodyOwner::Def(def), BodyKind::Function, at(0))
}

/// `(n) { let m = n + 1; () => m * n }`, with the names given.
fn closure(types: &mut Types, b: &mut BodyBuilder, names: [&str; 2]) -> ExprId {
    let [n, m] = names.map(|name| types.name(name));
    let n = b.param(n, Ty::INT, at(0), LocalOrigin::Param(0));
    let left = b.expr(Ty::INT, at(1), ExprKind::Local(n));
    let right = literal(b, "1");
    let sum = b.expr(
        Ty::INT,
        at(1),
        ExprKind::Binary {
            op: BinaryOp::Add,
            left,
            right,
        },
    );
    let m = b.local(m, Ty::INT, at(2), LocalOrigin::Let);
    let pat = b.pat(Ty::INT, at(2), PatKind::Bind(m));
    let bound = b.stmt(
        at(2),
        StmtKind::Let {
            pat,
            ty: None,
            value: sum,
        },
    );
    let left = b.expr(Ty::INT, at(3), ExprKind::Local(m));
    let right = b.expr(Ty::INT, at(3), ExprKind::Local(n));
    let product = b.expr(
        Ty::INT,
        at(3),
        ExprKind::Binary {
            op: BinaryOp::Mul,
            left,
            right,
        },
    );
    let lambda = b.lambda(Vec::new(), product, Ty::INT, at(3));
    let ty = types.function(&[], Ty::INT);
    let lambda = b.expr(ty, at(3), ExprKind::Lambda(lambda));
    b.expr(
        ty,
        at(0),
        ExprKind::Block(Block {
            stmts: vec![bound],
            value: Some(lambda),
        }),
    )
}

#[test]
fn a_walk_knows_what_is_around_a_node() {
    let mut types = Types::new();
    let mut b = body(&mut types, "f");
    let root = closure(&mut types, &mut b, ["n", "m"]);
    let ty = b.exprs()[root].ty;
    let body = b.finish(root, ty, &types).unwrap();

    let mut walk = body.walk();
    let (mut entered, mut open) = (Vec::new(), Vec::new());
    while let Some(event) = walk.next() {
        match event {
            WalkEvent::Enter(node) => {
                assert_eq!(walk.ancestors(), open);
                assert_eq!(walk.depth(), open.len());
                open.push(node);
                entered.push(node);
            }
            WalkEvent::Leave(node) => {
                assert_eq!(open.pop(), Some(node));
                assert_eq!(walk.ancestors(), open);
            }
        }
    }
    assert_eq!(entered.len(), body.node_count());
    // In the order written: the block, the `let` with its pattern before the
    // value, then the lambda.
    let kinds: Vec<&str> = entered
        .iter()
        .map(|node| match node {
            Node::Expr(_) => "expr",
            Node::Stmt(_) => "stmt",
            Node::Pat(_) => "pat",
            Node::Lambda(_) => "lambda",
        })
        .collect();
    let expected = [
        "expr", "stmt", "pat", "expr", "expr", "expr", "expr", "lambda", "expr", "expr", "expr",
    ];
    assert_eq!(kinds, expected);

    let mut walk = body.walk();
    let mut count = 0;
    while let Some(event) = walk.next() {
        if let WalkEvent::Enter(node) = event {
            count += 1;
            if let Node::Stmt(_) = node {
                walk.skip_children();
                assert_eq!(walk.next(), Some(WalkEvent::Leave(node)));
            }
            let inside = matches!(node, Node::Expr(id) if body.expr(id).span == at(3));
            assert_eq!(walk.lambda().is_some(), inside && walk.depth() > 1);
        }
    }
    assert_eq!(count, 7);
}

#[test]
fn a_lambda_lists_what_it_captures() {
    let mut types = Types::new();
    let mut b = body(&mut types, "f");
    let root = closure(&mut types, &mut b, ["n", "m"]);
    let ty = b.exprs()[root].ty;
    let body = b.finish(root, ty, &types).unwrap();
    let (_, lambda) = body.lambdas().iter().next().unwrap();
    let names: Vec<&str> = lambda
        .captures
        .iter()
        .map(|&id| types.text(body.local(id).name))
        .collect();
    assert_eq!(names, ["n", "m"]);
}

#[test]
fn an_edit_changes_no_other_id() {
    let mut types = Types::new();
    let mut b = body(&mut types, "f");
    let root = closure(&mut types, &mut b, ["n", "m"]);
    let ty = b.exprs()[root].ty;
    let mut body = b.finish(root, ty, &types).unwrap();
    let before = body.clone();
    let product = ExprId::new(5);
    assert!(matches!(
        body.expr(product).kind,
        ExprKind::Binary {
            op: BinaryOp::Mul,
            ..
        }
    ));

    // The product becomes `-(m * n)`, and what is around it follows.
    let minus = body
        .edit(&mut types, |edit, _| {
            assert_eq!(edit.post_order().last(), Some(&Node::Expr(root)));
            assert_eq!(
                edit.ancestors(Node::Expr(product)).last(),
                Some(Node::Expr(root))
            );
            let unary = |operand| ExprKind::Unary {
                op: UnaryOp::Neg,
                operand,
            };
            let minus = edit.wrap(product, Ty::INT, unary);
            assert_eq!(edit.parent(Node::Expr(product)), Some(Node::Expr(minus)));
            minus
        })
        .unwrap();
    assert_eq!(minus.index(), before.exprs().len());
    assert_eq!(body.expr(minus).span, before.expr(product).span);
    for (id, expr) in before.exprs().iter() {
        assert_eq!(body.expr(id), expr);
    }
    let (_, lambda) = body.lambdas().iter().next().unwrap();
    assert_eq!(lambda.body, minus);

    // The same expression becomes a decimal, wrapped twice.
    body.edit(&mut types, |edit, types| {
        let first = edit.wrap(minus, Ty::DECIMAL, |operand| ExprKind::Convert {
            operand,
            conversion: Conversion::IntToDecimal,
        });
        let maybe = types.nullable(Ty::DECIMAL);
        let second = edit.wrap(first, maybe, |operand| ExprKind::Convert {
            operand,
            conversion: Conversion::Nullable,
        });
        assert_eq!(edit.parent(Node::Expr(first)), Some(Node::Expr(second)));
    })
    .unwrap();

    // `m` is replaced by a literal: the local is captured no more, and the
    // node that is cut off keeps its id.
    let left = ExprId::new(3);
    body.edit(&mut types, |edit, _| {
        let literal = Literal {
            kind: LiteralKind::Int,
            text: "7".into(),
            value: None,
        };
        edit.replace(left, Ty::INT, ExprKind::Literal(literal));
    })
    .unwrap();
    let (_, lambda) = body.lambdas().iter().next().unwrap();
    assert_eq!(lambda.captures.len(), 1);

    body.edit(&mut types, |edit, _| {
        let literal = Literal {
            kind: LiteralKind::Int,
            text: "0".into(),
            value: None,
        };
        edit.replace(product, Ty::INT, ExprKind::Literal(literal));
    })
    .unwrap();
    assert!(!body.print(&types).to_string().contains("Mul"));
    assert_eq!(body.expr(left).span, before.expr(left).span);
    let (_, lambda) = body.lambdas().iter().next().unwrap();
    assert!(lambda.captures.is_empty());
}

/// `[1, 1, …]` as the root of a body: the elements are the first `count` nodes.
fn ones(types: &mut Types, count: usize) -> (Body, ExprId) {
    let list = types.list(Ty::INT);
    let mut b = body(types, "f");
    let items = (0..count).map(|_| literal(&mut b, "1")).collect();
    let root = b.expr(list, at(0), ExprKind::List(items));
    (b.finish(root, list, types).unwrap(), root)
}

fn as_decimal(operand: ExprId) -> ExprKind {
    ExprKind::Convert {
        operand,
        conversion: Conversion::IntToDecimal,
    }
}

/// Puts each element of the list `root` in a conversion and replaces the list
/// once, as the documentation of `wrap` says.
fn widen(body: &mut Body, types: &mut Types, root: ExprId, then: impl FnOnce(&mut Edit<'_>)) {
    let list = types.list(Ty::DECIMAL);
    body.edit(types, |edit, _| {
        let ExprKind::List(items) = edit.body().expr(root).kind.clone() else {
            panic!("a list")
        };
        let wide = |item| edit.add(Ty::DECIMAL, at(0), as_decimal(item));
        let items = items.into_iter().map(wide).collect();
        edit.replace(root, list, ExprKind::List(items));
        then(edit);
    })
    .unwrap();
}

/// What an added node has taken over is not cut off with its old place.
#[test]
fn a_replacement_keeps_the_parents_of_what_was_taken_over() {
    let mut types = Types::new();
    let (mut body, root) = ones(&mut types, 3);
    let first = ExprId::new(0);
    widen(&mut body, &mut types, root, |edit| {
        for n in 0..3 {
            let around = [ExprId::new(root.index() + 1 + n), root].map(Node::Expr);
            let found: Vec<Node> = edit.ancestors(Node::Expr(ExprId::new(n))).collect();
            assert_eq!(found, around);
        }
        // So an element can be changed again.
        let minus = |operand| ExprKind::Unary {
            op: UnaryOp::Neg,
            operand,
        };
        let minus = edit.wrap(first, Ty::INT, minus);
        let around: Vec<Node> = edit.ancestors(Node::Expr(first)).collect();
        assert_eq!(around.len(), 3);
        assert_eq!(around[0], Node::Expr(minus));
    });
    assert!(body.print(&types).to_string().contains("Neg"));

    // The whole moves into a new node, and the old id becomes a block around
    // it.
    let (mut body, root) = ones(&mut types, 2);
    body.edit(&mut types, |edit, _| {
        let list = edit.body().expr(root).clone();
        let inner = edit.add(list.ty, list.span, list.kind);
        assert_eq!(edit.parent(Node::Expr(first)), Some(Node::Expr(inner)));
        let block = Block {
            stmts: Vec::new(),
            value: Some(inner),
        };
        edit.replace(root, list.ty, ExprKind::Block(block));
        let around: Vec<Node> = edit.ancestors(Node::Expr(first)).collect();
        assert_eq!(around, [inner, root].map(Node::Expr));
    })
    .unwrap();
}

/// What is cut off can be put back, in the same edit or a later one, and what
/// is put around it is cut off with it.
#[test]
fn what_was_cut_off_can_be_put_back() {
    let mut types = Types::new();
    let list = types.list(Ty::INT);
    let (mut body, root) = ones(&mut types, 3);
    let [first, second, third] = [0, 1, 2].map(ExprId::new);
    let keep = |items: &[ExprId]| ExprKind::List(items.to_vec());
    body.edit(&mut types, |edit, _| {
        edit.replace(root, list, keep(&[second]));
        assert_eq!(edit.parent(Node::Expr(first)), None);
        assert_eq!(edit.parent(Node::Expr(second)), Some(Node::Expr(root)));
        edit.replace(root, list, keep(&[second, first]));
        assert_eq!(edit.parent(Node::Expr(first)), Some(Node::Expr(root)));
        // It stands nowhere, and neither does what is put around it.
        edit.wrap(third, Ty::DECIMAL, as_decimal);
    })
    .unwrap();
    assert!(!body.print(&types).to_string().contains("int to decimal"));
    body.edit(&mut types, |edit, _| {
        assert_eq!(edit.parent(Node::Expr(first)), Some(Node::Expr(root)));
        let around = edit.parent(Node::Expr(third)).unwrap();
        assert_eq!(edit.parent(around), None);
        let Node::Expr(around) = around else {
            panic!("an expression")
        };
        let lists = ExprKind::List(vec![around]);
        edit.replace(root, list, lists);
        assert_eq!(edit.parent(Node::Expr(second)), None);
    })
    .unwrap();
    assert!(body.print(&types).to_string().contains("int to decimal"));
    // With everything back in its place, nothing is left of the change.
    let (mut body, root) = ones(&mut types, 3);
    let before = body.clone();
    body.edit(&mut types, |edit, _| {
        let whole = edit.body().expr(root).kind.clone();
        edit.replace(root, list, keep(&[]));
        edit.replace(root, list, whole);
    })
    .unwrap();
    assert_eq!(body, before);
}

/// The locals that `node` and what is in it declare, and that something else
/// reads: those without which it cannot be taken away.
fn needed(body: &Body, node: Node) -> BTreeSet<LocalId> {
    let (mut own, mut inside) = (BTreeSet::new(), BTreeSet::new());
    for event in body.walk_from(node) {
        if let WalkEvent::Enter(node) = event {
            inside.insert(node);
            body.each_declared(node, &mut |local| {
                own.insert(local);
            });
        }
    }
    let mut needed = BTreeSet::new();
    for event in body.walk() {
        if let WalkEvent::Enter(node) = event
            && !inside.contains(&node)
        {
            body.each_read(node, &mut |local| {
                if own.contains(&local) {
                    needed.insert(local);
                }
            });
        }
    }
    needed
}

/// Whatever is replaced, what it declared goes with it. Only what is read
/// elsewhere cannot go.
#[test]
fn a_replaced_node_takes_its_locals_with_it() {
    let (mut own, mut refused) = (BTreeSet::new(), 0);
    for fixture in ryo_sema::hir::fixtures::all() {
        let program = fixture.program;
        let mut types = program.types.clone();
        for (_, body) in program.bodies().iter() {
            for (id, expr) in body.exprs().iter() {
                let node = Node::Expr(id);
                let mut edited = body.clone();
                let result = edited.edit(&mut types, |edit, _| {
                    edit.replace(id, Ty::ERROR, ExprKind::Error(Vec::new()));
                });
                let needed = needed(body, node);
                match result {
                    Ok(()) => assert!(needed.is_empty(), "{node:?}: {needed:?} is read"),
                    Err(TreeError::LocalUndeclared(local)) if needed.contains(&local) => {
                        refused += 1;
                        continue;
                    }
                    Err(error) => panic!("{node:?}: {error}"),
                }
                body.each_declared(node, &mut |_| {
                    let kind = format!("{:?}", expr.kind);
                    let name = kind.split([' ', '(']).next().unwrap();
                    own.insert(name.to_owned());
                });
                // It can be put back, and everything declares what it did.
                let result = edited.edit(&mut types, |edit, _| {
                    edit.replace(id, expr.ty, expr.kind.clone());
                });
                assert_eq!(result, Ok(()), "{node:?}");
                assert_eq!(&edited, body);
            }
        }
    }
    let expected = ["Catch", "For", "Operation", "Project", "Safe"];
    assert_eq!(own.iter().map(String::as_str).collect::<Vec<_>>(), expected);
    assert!(refused > 0);
}

/// `for x in [1] { x }` and `r.{ x: it }`: each declares a local that only
/// what is in it reads. A second reader outside refuses the edit, until it is
/// replaced as well.
#[test]
fn the_local_of_a_replaced_node_is_gone_unless_it_is_read() {
    type Make = fn(&mut Types, &mut BodyBuilder, LocalId, ExprId) -> ExprKind;
    let each: Make = |types, b, local, read| {
        let one = literal(b, "1");
        let ints = types.list(Ty::INT);
        ExprKind::For {
            over: Over::List(b.expr(ints, at(0), ExprKind::List(vec![one]))),
            names: vec![local],
            body: read,
            yields: false,
        }
    };
    let project: Make = |types, b, local, read| ExprKind::Project {
        subject: literal(b, "1"),
        it: local,
        entries: vec![ProjectEntry::Field {
            name: Name {
                symbol: types.name("x"),
                span: at(0),
            },
            value: read,
        }],
    };
    for (make, origin) in [
        (each, LocalOrigin::For),
        (project, LocalOrigin::It(ItRole::Subject)),
    ] {
        for read_outside in [false, true] {
            let mut types = Types::new();
            let mut b = body(&mut types, "f");
            let name = types.name("x");
            let local = b.local(name, Ty::INT, at(0), origin);
            let inside = b.expr(Ty::INT, at(0), ExprKind::Local(local));
            let kind = make(&mut types, &mut b, local, inside);
            let whole = b.expr(Ty::VOID, at(0), kind);
            let first = b.stmt(at(0), StmtKind::Expr(whole));
            // Something that may read the local is put after it.
            let last = literal(&mut b, "2");
            let root = Block {
                stmts: vec![first],
                value: Some(last),
            };
            let root = b.expr(Ty::INT, at(0), ExprKind::Block(root));
            let mut body = b.finish(root, Ty::INT, &types).unwrap();
            let empty = || ExprKind::Error(Vec::new());
            let result = body.edit(&mut types, |edit, _| {
                edit.replace(whole, Ty::ERROR, empty());
                if read_outside {
                    edit.replace(last, Ty::INT, ExprKind::Local(local));
                }
            });
            if read_outside {
                assert_eq!(result, Err(TreeError::LocalUndeclared(local)));
                continue;
            }
            assert_eq!(result, Ok(()));
            // The next edit does not know it, either.
            let result = body.edit(&mut types, |edit, _| {
                edit.replace(last, Ty::INT, ExprKind::Local(local));
            });
            assert_eq!(result, Err(TreeError::LocalUndeclared(local)));
        }
    }
}

/// A node with many parts is replaced in time that grows with their number and
/// not with its square: with 200 000 parts that would be minutes.
#[test]
fn a_long_list_is_replaced_at_once() {
    let mut types = Types::new();
    let (mut body, root) = ones(&mut types, 200_000);
    let start = Instant::now();
    widen(&mut body, &mut types, root, |edit| {
        // Everything is cut off, and put back.
        let list = edit.body().expr(root).clone();
        let nothing = ExprKind::List(Vec::new());
        edit.replace(root, list.ty, nothing);
        edit.replace(root, list.ty, list.kind);
    });
    let taken = start.elapsed();
    assert!(taken < Duration::from_secs(20), "{taken:?}");
}

/// `1` becomes `{ let x = 1; (() => x)() }`: nodes of all four kinds are added.
#[test]
fn an_edit_adds_nodes_of_every_kind() {
    let mut types = Types::new();
    let mut b = body(&mut types, "f");
    let root = literal(&mut b, "1");
    let mut body = b.finish(root, Ty::INT, &types).unwrap();
    let kind = body.expr(root).kind.clone();
    let (name, function) = (types.name("x"), types.function(&[], Ty::INT));
    body.edit(&mut types, |edit, _| {
        let one = edit.add(Ty::INT, at(0), kind);
        let x = edit.add_local(name, Ty::INT, at(0), LocalOrigin::Let);
        let pat = edit.add_pat(Ty::INT, at(0), PatKind::Bind(x));
        let held = StmtKind::Let {
            pat,
            ty: None,
            value: one,
        };
        let held = edit.add_stmt(at(0), held);
        assert_eq!(edit.parent(Node::Pat(pat)), Some(Node::Stmt(held)));
        assert_eq!(edit.parent(Node::Stmt(held)), None);
        let read = edit.add(Ty::INT, at(0), ExprKind::Local(x));
        let lambda = edit.add_lambda(Vec::new(), read, Ty::INT, at(0));
        assert_eq!(edit.parent(Node::Expr(read)), Some(Node::Lambda(lambda)));
        let value = edit.add(function, at(0), ExprKind::Lambda(lambda));
        let call = ExprKind::Call(Call {
            callee: Callee::Value(value),
            args: Vec::new(),
            defaults: Vec::new(),
            form: CallForm::Plain,
            name: at(0),
        });
        let block = Block {
            stmts: vec![held],
            value: Some(edit.add(Ty::INT, at(0), call)),
        };
        edit.replace(root, Ty::INT, ExprKind::Block(block));
        assert_eq!(edit.parent(Node::Stmt(held)), Some(Node::Expr(root)));
    })
    .unwrap();
    let (_, lambda) = body.lambdas().iter().next().unwrap();
    assert_eq!(lambda.captures.len(), 1);
}

#[test]
fn an_edit_that_breaks_the_tree_is_refused() {
    let mut types = Types::new();
    let mut b = body(&mut types, "f");
    let one = literal(&mut b, "1");
    let root = b.expr(
        Ty::INT,
        at(0),
        ExprKind::Unary {
            op: UnaryOp::Neg,
            operand: one,
        },
    );
    let mut body = b.finish(root, Ty::INT, &types).unwrap();
    let result = body.edit(&mut types, |edit, _| {
        let twice = ExprKind::Binary {
            op: BinaryOp::Add,
            left: one,
            right: one,
        };
        edit.replace(root, Ty::INT, twice);
    });
    assert!(result.is_err());
}

#[test]
fn values_are_filled_in() {
    let mut types = Types::new();
    let mut b = body(&mut types, "f");
    let root = literal(&mut b, "41");
    let mut body = b.finish(root, Ty::INT, &types).unwrap();
    assert!(body.print(&types).to_string().contains("Literal Int `41`"));
    body.edit(&mut types, |edit, types| {
        edit.each_value(types, &mut |slot| {
            if let ValueSlot::Literal {
                literal,
                ty: Ty::INT,
            } = slot
            {
                literal.value = Some(Value::Int(literal.text.parse().unwrap()));
            }
        });
    })
    .unwrap();
    let ExprKind::Literal(literal) = &body.expr(root).kind else {
        panic!("a literal")
    };
    assert_eq!(literal.value, Some(Value::Int(41)));
}

/// The headers of functions like [`closure`], preceded by `extra` others.
fn headers(extra: u32) -> (ProgramBuilder, Vec<DefId>) {
    let mut sources = SourceDb::new();
    let file = sources.add("a.ryo", TEXT).unwrap();
    let mut p = ProgramBuilder::new();
    let package = p.package("app", "1");
    let module = p.module(
        package,
        "",
        vec![ModuleFile {
            file,
            name: "a.ryo".into(),
        }],
    );
    let mut defs = Vec::new();
    for n in 0..extra + 3 {
        let name = format!("f{}", if n < extra { n + 100 } else { n - extra });
        let name = Name {
            symbol: p.name(&name),
            span: at(n),
        };
        let def = p.def(
            Parent::Module(module),
            Some(name),
            "fn",
            at(n),
            Visibility::Module,
        );
        let number = p.name("n");
        let param = Param {
            name: Name {
                symbol: number,
                span: at(n),
            },
            form: ParamForm::Value(Ty::INT),
            type_span: at(n),
            default: ParamDefault::None,
        };
        let signature = Signature {
            type_params: Vec::new(),
            params: vec![param],
            result: ResultType::Inferred(None),
        };
        p.set_kind(
            def,
            DefKind::Function(FunctionDecl {
                signature,
                component: false,
            }),
        );
        defs.push(def);
    }
    let defs = defs.split_off(extra as usize);
    (p, defs)
}

fn check(def: DefId, types: &mut Types) -> Body {
    let mut b = BodyBuilder::new(
        BodyOwner::Def(def),
        BodyKind::Function,
        at(def.index() as u32),
    );
    let own = format!("m{}", types.path(def));
    let root = closure(types, &mut b, ["n", &own]);
    let ty = b.exprs()[root].ty;
    let mut body = b.finish(root, ty, types).unwrap();
    body.slots = Slots {
        errors: Some(ErrorSet::of([def], true)),
        tables_read: Some(vec![def]),
        effects: Some(Effects::NONE.with(Effect::DbRead)),
        ..Slots::default()
    };
    body
}

#[test]
fn threads_intern_each_into_a_copy() {
    // One thread after the other, in the table itself.
    let (mut alone, defs) = headers(0);
    for &def in &defs {
        let body = check(def, alone.types_mut());
        alone.body(body);
    }
    let alone = alone.finish().unwrap();

    // Each in a copy, which also gains types that the others do not have.
    let (mut together, defs) = headers(0);
    let checked: Vec<_> = std::thread::scope(|scope| {
        let threads: Vec<_> = defs
            .iter()
            .enumerate()
            .map(|(n, &def)| {
                let mut fork = together.types().fork();
                scope.spawn(move || {
                    let mut own = Ty::INT;
                    for _ in 0..n * 10 {
                        own = fork.types.list(own);
                    }
                    let body = check(def, &mut fork.types);
                    (fork, body)
                })
            })
            .collect();
        threads
            .into_iter()
            .map(|thread| thread.join().unwrap())
            .collect()
    });
    for (fork, mut body) in checked {
        body.map_ids(&mut Merge::fork(&fork, together.types_mut()));
        together.body(body);
    }
    let together = together.finish().unwrap();
    assert_eq!(together.print().to_string(), alone.print().to_string());
    assert_eq!(together.bodies(), alone.bodies());
    assert_eq!(together.types.len(), alone.types.len());
}

#[test]
fn a_cached_body_survives_new_declarations() {
    let (mut old, old_defs) = headers(0);
    let (mut new, new_defs) = headers(5);
    for (&before, &after) in old_defs.iter().zip(&new_defs) {
        assert_ne!(before, after);
        let mut body = check(before, old.types_mut());
        let defs: IdMap<DefId, DefId> = old_defs
            .iter()
            .copied()
            .zip(new_defs.iter().copied())
            .collect();
        let mut merge = Merge::across(old.types(), new.types_mut(), defs, IdMap::new());
        body.map_ids(&mut merge);
        assert_eq!(body.owner, BodyOwner::Def(after));
        let errors = body.slots.errors.as_ref().unwrap();
        assert!(errors.contains(after) && !errors.contains(before) && errors.any());
        assert_eq!(body.slots.tables_read, Some(vec![after]));

        let mut fresh = check(after, new.types_mut());
        // The new declaration stands elsewhere in the file.
        fresh.span = body.span;
        assert_eq!(body, fresh);
        new.body(body);
    }
    // Without a body for each new declaration it is no program.
    let missing = new.clone().finish().unwrap_err();
    assert_eq!(missing.len(), 5);
    for n in 0..5 {
        let body = check(DefId::new(n), new.types_mut());
        new.body(body);
    }
    // What a cache holds is opened again when something is declared.
    let program = new.finish().unwrap().reopen().finish().unwrap();
    assert_eq!(program.bodies().len(), 8);
}

#[test]
fn a_checked_program_can_go_to_another_thread() {
    fn check<T: Send + Sync + 'static>() {}
    check::<Program>();
    check::<ProgramBuilder>();
    check::<Body>();
    check::<Types>();
}

#[test]
fn the_limits_of_names_in_one_place() {
    // §1.4: 255 parameters, fields and cases.
    let mut types = Types::new();
    let names: Vec<Symbol> = (0..255).map(|n| types.name(&format!("p{n}"))).collect();
    let mut b = body(&mut types, "f");
    let locals: Vec<_> = (0..)
        .zip(&names)
        .map(|(n, &name)| b.param(name, Ty::INT, at(0), LocalOrigin::Param(n)))
        .collect();
    let items = locals
        .iter()
        .map(|&l| b.expr(Ty::INT, at(0), ExprKind::Local(l)))
        .collect();
    let list = types.list(Ty::INT);
    let root = b.expr(list, at(0), ExprKind::List(items));
    let body = b.finish(root, list, &types).unwrap();
    assert_eq!(body.params.len(), 255);
    assert_eq!(body.walk().count(), 2 * 256);

    let fields: Vec<Field> = names
        .iter()
        .map(|&name| Field::required(name, Ty::INT))
        .collect();
    let record = types.record(&fields);
    assert_eq!(types.fields(record).unwrap().len(), 255);
    let def = types.add_def("R");
    types.declare(def, DeclKind::Record, "R", &[]);
    let contents = RecordDecl {
        fields: record,
        invariants: Vec::new(),
    };
    types.set_contents(def, Contents::Record(contents));
    let def = types.add_def("E");
    types.declare(def, DeclKind::Enum, "E", &[]);
    let cases = names
        .iter()
        .map(|&name| CaseDecl {
            name,
            payload: record,
        })
        .collect();
    types.set_contents(def, Contents::Enum(cases));
    assert_eq!(types.settle(), []);
    let choice = types.declared(def, &[]);
    assert_eq!(types.payload(choice, 254).unwrap().len(), 255);
}

/// Builds, checks, walks, edits, maps, prints and drops a body with the depth
/// `depth` that `wrap` adds to one node at a time.
fn deep(depth: usize, wrap: fn(&mut Types, &mut BodyBuilder, ExprId) -> ExprId) {
    let mut types = Types::new();
    let mut b = body(&mut types, "f");
    let mut root = literal(&mut b, "1");
    for _ in 0..depth {
        root = wrap(&mut types, &mut b, root);
    }
    let ty = b.exprs()[root].ty;
    let mut body = b.finish(root, ty, &types).unwrap();

    let mut walk = body.walk();
    let (mut deepest, mut events) = (0, 0);
    while walk.next().is_some() {
        deepest = deepest.max(walk.depth());
        events += 1;
    }
    assert!(deepest >= depth);
    assert_eq!(events, 2 * body.node_count());

    // A pass over all of it, which goes over a list and does not recurse.
    let count = body.node_count();
    body.edit(&mut types, |edit, _| {
        for node in edit.post_order() {
            if let Node::Expr(id) = node
                && matches!(edit.body().expr(id).kind, ExprKind::Literal(_))
            {
                edit.wrap(id, Ty::INT, |operand| ExprKind::Unary {
                    op: UnaryOp::Neg,
                    operand,
                });
            }
        }
    })
    .unwrap();
    assert!(body.node_count() > count);

    let mut other = Types::new();
    let mut defs = IdMap::new();
    defs.insert(DefId::new(0), other.add_def("f"));
    let mut mapped = body.clone();
    mapped.map_ids(&mut Merge::across(&types, &mut other, defs, IdMap::new()));
    let printed = body.print(&types).to_string();
    assert_eq!(mapped.print(&other).to_string(), printed);
    let widest = printed.lines().map(str::len).max().unwrap();
    assert!(widest < 200, "a line of {widest} bytes");
    assert!(printed.lines().count() >= body.node_count());
}

fn on_a_small_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn a_chain_of_operators_needs_no_stack() {
    // Even the smallest frame for each operator would not fit on the stack.
    // More of them would show nothing else, and take their memory.
    on_a_small_stack(|| {
        deep(50_000, |_, b, left| {
            let right = literal(b, "2");
            b.expr(
                Ty::INT,
                at(0),
                ExprKind::Binary {
                    op: BinaryOp::Add,
                    left,
                    right,
                },
            )
        });
    });
}

#[test]
fn a_program_with_a_deep_body_is_checked_without_stack() {
    const DEPTH: usize = 50_000;
    on_a_small_stack(|| {
        let (mut p, defs) = headers(0);
        for &def in &defs {
            let mut b = BodyBuilder::new(BodyOwner::Def(def), BodyKind::Function, at(0));
            let n = p.name("n");
            b.param(n, Ty::INT, at(0), LocalOrigin::Param(0));
            let mut root = literal(&mut b, "1");
            for _ in 0..DEPTH {
                let right = literal(&mut b, "2");
                let sum = ExprKind::Binary {
                    op: BinaryOp::Add,
                    left: root,
                    right,
                };
                root = b.expr(Ty::INT, at(0), sum);
            }
            let body = b.finish(root, Ty::INT, p.types()).unwrap();
            p.body(body);
        }
        let program = p.finish().unwrap();
        program.verify().unwrap();
        assert!(program.at(file(), 0).is_some());
        assert!(program.print().to_string().lines().count() > 6 * DEPTH);
    });
}

#[test]
fn nesting_needs_no_stack() {
    // 256 levels (§1.4), each of them a lambda, a block and a statement, with
    // the type that follows.
    on_a_small_stack(|| {
        deep(256, |types, b, inner| {
            let ty = b.exprs()[inner].ty;
            let stmt = b.stmt(at(0), StmtKind::Expr(inner));
            let value = literal(b, "3");
            let block = Block {
                stmts: vec![stmt],
                value: Some(value),
            };
            let body = b.expr(Ty::INT, at(0), ExprKind::Block(block));
            let lambda = b.lambda(Vec::new(), body, Ty::INT, at(0));
            let _ = ty;
            let ty = types.function(&[], Ty::INT);
            b.expr(ty, at(0), ExprKind::Lambda(lambda))
        });
    });
}

#[test]
fn facts_of_single_expressions() {
    let mut types = Types::new();
    let mut b = body(&mut types, "f");
    let left = literal(&mut b, "1");
    let right = literal(&mut b, "2");
    let sum = ExprKind::Binary {
        op: BinaryOp::Add,
        left,
        right,
    };
    let root = b.expr(Ty::INT, at(0), sum);
    let mut waits: IdMap<ExprId, bool> = IdMap::new();
    assert_eq!(waits.insert(root, true), None);
    assert_eq!(waits.insert(left, false), None);
    assert_eq!(waits.insert(root, false), Some(true));
    assert!(waits.contains(left) && !waits.contains(right));
    let all: Vec<_> = waits.iter().map(|(id, &wait)| (id, wait)).collect();
    assert_eq!(all, [(left, false), (root, false)]);
    assert_eq!(waits.remove(left), Some(false));
    assert_eq!(waits.get(left), None);
}
