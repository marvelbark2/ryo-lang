//! What the plan asks the model to express, beyond one of every case: each is
//! looked for in the programs that make sense, not in `leftovers`.

use rustc_hash::FxHashSet;
use ryo_sema::hir::fixtures::{self, Fixture};
use ryo_sema::hir::{
    Arg, ArgParam, ArgValue, BinaryOp, Body, BodyOwner, Call, Callee, ContextRef, Conversion, Def,
    DefKind, ExprId, ExprKind, Implementation, Node, Parent, Program, ResultConversion, Slots,
    StepKind, StmtKind, Subject, Target, UnaryOp, UseDecl, UseModule, Value, WalkEvent,
};
use ryo_sema::ty::{
    ColumnKind, Condition, Contents, DefId, LibraryPart, Number, TableKey, Ty, TyKind, Types, Via,
};
use ryo_sig::{Effect, Effects};
use std::collections::BTreeSet;

fn completed() -> impl Iterator<Item = Fixture> {
    fixtures::all().into_iter().map(fixtures::complete)
}

/// Whether a coherent program has a body with such a node.
fn some_node(mut wanted: impl FnMut(&Program, &Body, Node) -> bool) -> bool {
    completed()
        .filter(|fixture| fixture.name != "leftovers")
        .any(|fixture| {
            fixture.program.bodies().iter().any(|(_, body)| {
                body.walk().any(|event| match event {
                    WalkEvent::Enter(node) => wanted(&fixture.program, body, node),
                    WalkEvent::Leave(_) => false,
                })
            })
        })
}

fn some_expr(mut wanted: impl FnMut(&Program, &Body, &ExprKind) -> bool) -> bool {
    some_node(|program, body, node| match node {
        Node::Expr(id) => wanted(program, body, &body.expr(id).kind),
        _ => false,
    })
}

fn some_call(mut wanted: impl FnMut(&Program, &Call) -> bool) -> bool {
    some_expr(|program, _, kind| match kind {
        ExprKind::Call(call) | ExprKind::Update { place: _, call } => wanted(program, call),
        _ => false,
    })
}

#[test]
fn library_calls_say_all_they_were_given() {
    let library = |call: &Call, wanted: &dyn Fn(&Call) -> bool| {
        matches!(call.callee, Callee::Library { .. }) && wanted(call)
    };
    // Type arguments, one of them named by an argument (form 2).
    assert!(some_call(|_, call| library(call, &|call| {
        let Callee::Library { type_args, .. } = &call.callee else {
            return false;
        };
        !type_args.is_empty()
            && call
                .args
                .iter()
                .any(|a| matches!(a.value, ArgValue::Type(_)))
    })));
    // A job (form 3), its arguments (form 4) and a default of its own.
    assert!(some_call(|_, call| {
        let Callee::Library { job: Some(job), .. } = &call.callee else {
            return false;
        };
        let given = |a: &Arg| matches!(a.param, ArgParam::JobParam(_));
        call.args.iter().any(given) && !job.defaults.is_empty()
    }));
    // Named contexts (form 4).
    assert!(some_call(|_, call| {
        call.args
            .iter()
            .any(|a| matches!(a.param, ArgParam::Context(_)))
    }));
    // The member of a choice (form 7).
    assert!(some_call(|_, call| {
        matches!(&call.callee, Callee::Library { choices, .. } if !choices.is_empty())
    }));
    // Defaults that run.
    assert!(some_call(|_, call| library(call, &|call| !call
        .defaults
        .is_empty())));
}

#[test]
fn an_updating_call_has_a_place_with_steps() {
    assert!(some_expr(|_, _, kind| {
        matches!(kind, ExprKind::Update { place, call } if place.ty() != Ty::ERROR
            && matches!(call.callee, Callee::Library { .. }))
    }));
    assert!(some_node(|_, body, node| {
        let Node::Stmt(id) = node else { return false };
        matches!(&body.stmt(id).kind, StmtKind::Assign { place, .. } if place.steps.len() > 1)
    }));
}

#[test]
fn a_prelude_entry_may_have_a_body() {
    let slots: Vec<bool> = completed()
        .flat_map(|fixture| {
            let entries = fixture
                .program
                .library()
                .map(|(_, entry)| entry.implementation);
            entries.collect::<Vec<_>>()
        })
        .filter_map(|implementation| match implementation {
            Implementation::Prelude { function } => Some(function.is_some()),
            Implementation::Native => None,
        })
        .collect();
    assert!(slots.contains(&true) && slots.contains(&false));
}

#[test]
fn the_conversion_of_a_result_has_its_facts() {
    let conversion = |wanted: fn(&ResultConversion) -> bool| {
        some_expr(|_, _, kind| matches!(kind, ExprKind::ResultConversion(it) if wanted(it)))
    };
    assert!(conversion(
        |it| it.effects.is_some_and(|e| !e.is_empty()) && it.can_wait == Some(true)
    ));
    assert!(conversion(
        |it| it.effects == Some(Effects::NONE) && it.can_wait == Some(false)
    ));
    assert!(conversion(|it| it.operand.is_none()));
}

#[test]
fn json_waits_only_where_the_value_may_hold_html() {
    let room = completed().find(|it| it.name == "reading_room").unwrap();
    let program = &room.program;
    for (name, waits) in [
        ("Facts", false),
        ("Drawn", true),
        ("as_facts", false),
        ("as_drawn", true),
    ] {
        let path = format!("reading_room.{name}");
        let (def, _) = program
            .defs()
            .iter()
            .find(|(def, _)| program.types.path(*def) == path)
            .unwrap();
        let id = program.bodies_of(BodyOwner::Def(def)).next().unwrap();
        let body = program.body(id);
        assert_eq!(body.slots.can_wait, Some(waits), "{name}");
    }
}

/// The body of the definition that prints so.
fn body_of<'p>(program: &'p Program, path: &str) -> &'p Body {
    let mut defs = program.defs().iter();
    let (def, _) = defs
        .find(|(def, _)| program.types.path(*def) == path)
        .unwrap_or_else(|| panic!("no {path}"));
    let id = program.bodies_of(BodyOwner::Def(def)).next().unwrap();
    program.body(id)
}

/// The errors, `any` among them, the contexts that policies read and the
/// tables read.
fn slots_of(program: &Program, slots: &Slots) -> [Vec<String>; 3] {
    let own = |def: DefId| {
        let path = program.types.path(def);
        path.rsplit('.').next().unwrap().to_owned()
    };
    let errors = slots.errors.as_ref().unwrap();
    let any = errors.any().then(|| "any".to_owned());
    let contexts = slots.policy_contexts.as_ref().unwrap();
    [
        errors
            .errors()
            .iter()
            .map(|&def| own(def))
            .chain(any)
            .collect(),
        contexts
            .iter()
            .map(|context| match context {
                ContextRef::Request => "req".to_owned(),
                ContextRef::Def(def) => own(*def),
            })
            .collect(),
        slots
            .tables_read
            .iter()
            .flatten()
            .map(|&def| own(def))
            .collect(),
    ]
}

/// A route that is given the id of a row looks the row up as the policy of its
/// table says, ahead of its own body (§12.4(9), §21.3(2)).
#[test]
fn ids_from_outside_are_resolved() {
    let room = completed().find(|it| it.name == "reading_room").unwrap();
    let program = &room.program;
    let remark = body_of(program, "reading_room.desk.group /desk.post /remarks");
    let [errors, contexts, read] = slots_of(program, &remark.slots);
    let inputs = [
        "BadRequest",
        "Unauthorized",
        "NotFound",
        "UnsupportedMediaType",
        "Invalid",
    ];
    assert_eq!(errors, inputs);
    assert_eq!(contexts, ["reader", "me"]);
    assert_eq!(read, ["Loan"]);
    let effects = remark.slots.effects.unwrap();
    assert!(effects.contains(Effect::DbRead) && effects.contains(Effect::DbWrite));
    // The id is a part of the parameter, not the whole.
    let types = &program.types;
    let remark = remark.local(remark.params[0]).ty;
    assert!(
        types
            .field(remark, types.names().get("loan").unwrap())
            .is_some()
    );
}

/// Nothing that a policy reads or throws is in the slots of a test, nor in
/// those of the lambdas that run in it (§29.6(2)); the same function called
/// from a route has both.
#[test]
fn a_test_runs_with_policies_off() {
    let room = completed().find(|it| it.name == "reading_room").unwrap();
    let program = &room.program;
    let test = body_of(
        program,
        "reading_room.desk.test a copy is lent to one reader",
    );
    let [errors, contexts, read] = slots_of(program, &test.slots);
    assert_eq!(errors, ["Conflict", "Invalid", "CardBlocked", "any"]);
    assert!(contexts.is_empty(), "{contexts:?}");
    // The table is read all the same.
    assert_eq!(read, ["Loan"]);
    assert_eq!(test.lambdas().len(), 3);
    for (_, lambda) in test.lambdas().iter() {
        let [errors, contexts, read] = slots_of(program, &lambda.slots);
        assert_eq!(errors, ["Invalid", "CardBlocked"]);
        assert!(contexts.is_empty(), "{contexts:?}");
        assert_eq!(read, ["Loan"]);
    }
    let lend = body_of(program, "reading_room.desk.lend");
    let [errors, contexts, _] = slots_of(program, &lend.slots);
    let of_policies = ["Unauthorized", "Forbidden", "Invalid", "CardBlocked"];
    assert_eq!(errors, of_policies);
    assert_eq!(contexts, ["reader", "me"]);
}

/// A position that was made for another query is `Invalid` (§18.8(4)).
#[test]
fn a_page_after_a_position_can_be_refused() {
    let harbour = completed().find(|it| it.name == "harbour").unwrap();
    let program = &harbour.program;
    let later = body_of(program, "harbour.later_visits");
    assert_eq!(slots_of(program, &later.slots)[0], ["Invalid"]);
}

/// A field that may be absent is set to what reading it yields (§5.4(3)).
#[test]
fn a_field_that_may_be_absent_is_assigned() {
    assert!(some_node(|program, body, node| {
        let Node::Stmt(id) = node else { return false };
        let StmtKind::Assign { place, value, .. } = &body.stmt(id).kind else {
            return false;
        };
        let types = &program.types;
        let [step] = &place.steps[..] else {
            return false;
        };
        let StepKind::Field(name) = step.kind else {
            return false;
        };
        let around = types.field(place.root_ty, name);
        around.is_some_and(|field| field.is_optional())
            && types.is_nullable(step.ty)
            && matches!(
                body.expr(*value).kind,
                ExprKind::Convert {
                    conversion: Conversion::Nullable,
                    ..
                }
            )
    }));
}

/// `use std.{ … }` brings in names of the prelude: types and functions.
#[test]
fn the_root_of_the_library_is_imported_from() {
    let harbour = completed().find(|it| it.name == "harbour").unwrap();
    let program = &harbour.program;
    let of_root = |def: &Def| match &def.kind {
        DefKind::Use(UseDecl {
            module: UseModule::Library(path),
            names: Some(names),
            ..
        }) if program.types.text(*path) == "std" => Some(names.clone()),
        _ => None,
    };
    let names = program.defs().iter().find_map(|(_, def)| of_root(def));
    let names = names.unwrap();
    let is_prelude = |target: &Target| match target {
        Target::Def(def) => matches!(
            program.def(*def).parent,
            Parent::Library(LibraryPart::Prelude(_))
        ),
        Target::Entry(entry) => matches!(entry.part, LibraryPart::Prelude(_)),
        Target::Error => false,
    };
    assert!(names.iter().all(|name| is_prelude(&name.target)));
    let defs = names
        .iter()
        .filter(|name| matches!(name.target, Target::Def(_)));
    assert_eq!((defs.count(), names.len()), (1, 2));
}

#[test]
fn held_blocks_have_effects_of_their_own() {
    let has = |wanted: fn(&Slots) -> bool| {
        completed().any(|fixture| {
            fixture.name != "leftovers"
                && fixture
                    .program
                    .bodies()
                    .iter()
                    .any(|(_, body)| wanted(&body.slots))
        })
    };
    assert!(has(|slots| slots
        .after_commit
        .is_some_and(|e| !e.is_empty())));
    assert!(has(|slots| slots
        .after_response
        .is_some_and(|e| !e.is_empty())));
    assert!(has(|slots| slots.errors.as_ref().is_some_and(|e| e.any())));
    assert!(has(|slots| slots.runs_sql == Some(true)));
    assert!(has(|slots| slots
        .policy_contexts
        .as_ref()
        .is_some_and(|c| !c.is_empty())));
}

#[test]
fn conversions_nest() {
    assert!(some_expr(|_, body, kind| {
        let ExprKind::Convert { operand, .. } = kind else {
            return false;
        };
        matches!(body.expr(*operand).kind, ExprKind::Convert { .. })
    }));
    assert!(some_expr(|_, _, kind| matches!(kind, ExprKind::Convert {
        conversion: Conversion::Record { dropped, filled }, ..
    } if !dropped.is_empty() || !filled.is_empty())));
    for proved in [true, false] {
        assert!(some_expr(|_, _, kind| matches!(kind, ExprKind::Convert {
            conversion: Conversion::Refine { proved: it }, ..
        } if *it == proved)));
    }
}

/// Every modifier of a column, every member of a table and every way in which
/// two tables are related (§17.1 to §17.4).
#[test]
fn tables_with_everything() {
    let mut found = [false; 13];
    for fixture in completed().filter(|fixture| fixture.name != "leftovers") {
        let types = &fixture.program.types;
        for (id, _) in fixture.program.defs().iter() {
            let Some(Contents::Table(table)) = types.contents(id) else {
                continue;
            };
            found[0] |= matches!(table.key, TableKey::Column(_));
            found[1] |= table.stored_name.is_some();
            found[2] |= !table.indexes.is_empty();
            found[3] |= !table.uniques.is_empty();
            found[4] |= table.policies.len() == 3;
            found[5] |= !table.invariants.is_empty();
            for column in &table.columns {
                found[6] |= column.unique;
                found[7] |= column.default.is_some();
                found[8] |= column.stored_name.is_some();
                found[9] |= matches!(column.kind, ColumnKind::ToOne { cascade: true, .. });
                found[10] |= matches!(column.kind, ColumnKind::ToOne { .. })
                    && matches!(types.kind(column.ty), TyKind::Nullable(_));
            }
            for many in &table.many {
                found[11] |= matches!(many.via, Via::Table { .. });
                found[12] |= matches!(many.via, Via::Field(_));
            }
        }
    }
    assert_eq!(found, [true; 13]);
}

/// The facts of the library cover the entries that a program names, no more.
#[test]
fn the_library_is_described() {
    for fixture in completed() {
        let described: FxHashSet<_> = fixture.library.iter().map(|facts| facts.entry).collect();
        let named: FxHashSet<_> = fixture.program.library().map(|(entry, _)| entry).collect();
        assert_eq!(described.len(), fixture.library.len(), "{}", fixture.name);
        assert_eq!(described, named, "{}", fixture.name);
        assert!(named.len() > 1);
    }
}

/// A type parameter that only an omitted argument could bind is bound to the
/// placeholder type, and then to nothing else (SFI-80).
#[test]
fn an_omitted_argument_binds_the_placeholder() {
    let first = |call: &Call| match &call.callee {
        Callee::Library { type_args, .. } => type_args.first().copied(),
        _ => None,
    };
    assert!(some_call(|_, call| {
        first(call) == Some(Ty::PLACEHOLDER) && !call.defaults.is_empty()
    }));
    assert!(some_call(|_, call| {
        first(call) == Some(Ty::INT) && call.args.len() == 2
    }));
}

/// An operation on a table, a row or a query, taken apart.
struct Operation<'a> {
    program: &'a Program,
    body: &'a Body,
    /// The operation.
    expr: ExprId,
    name: &'a str,
    args: &'a [Arg],
    /// The table, by its name or by its row.
    table: Option<DefId>,
    /// What a query yields; the row for a table and for a row.
    item: Option<Ty>,
    is_row: bool,
    /// What is computed there: the innermost lambda, or the body.
    slots: &'a Slots,
}

impl Operation<'_> {
    fn arg(&self, n: usize) -> Option<ExprId> {
        match self.args.get(n)?.value {
            ArgValue::Expr(value) => Some(value),
            _ => None,
        }
    }
}

/// Every operation of a program that belongs to something.
fn each_operation(program: &Program, f: &mut dyn FnMut(&Operation<'_>)) {
    let types = &program.types;
    for (_, body) in program.bodies().iter() {
        let mut around = vec![&body.slots];
        for event in body.walk() {
            match event {
                WalkEvent::Enter(Node::Lambda(id)) => around.push(&body.lambda(id).slots),
                WalkEvent::Leave(Node::Lambda(_)) => {
                    around.pop();
                }
                WalkEvent::Enter(Node::Expr(expr)) => {
                    let ExprKind::Operation {
                        subject,
                        name,
                        args,
                        ..
                    } = &body.expr(expr).kind
                    else {
                        continue;
                    };
                    let (table, item, is_row) = match *subject {
                        Subject::Table { def, .. } => (Some(def), None, false),
                        Subject::Value(value) => {
                            let ty = types.resolve(body.expr(value).ty);
                            match types.kind(ty) {
                                TyKind::Query(item) => (types.row_table(item), Some(item), false),
                                _ => (types.row_table(ty), Some(ty), true),
                            }
                        }
                        Subject::Markup => continue,
                    };
                    f(&Operation {
                        program,
                        body,
                        expr,
                        name: types.text(name.symbol),
                        args,
                        table,
                        item,
                        is_row,
                        slots: around.last().unwrap(),
                    });
                }
                _ => {}
            }
        }
    }
}

/// The runtime makes a generated key when it stores the row, which reads the
/// clock (§10.2, §17.4(2)). A declared key comes with the row.
#[test]
fn a_generated_key_has_the_effect_time() {
    let writes = Effects::NONE.with(Effect::DbWrite);
    let mut found = Vec::new();
    for fixture in completed() {
        let program = &fixture.program;
        let types = &program.types;
        each_operation(program, &mut |op| {
            let Some(table) = op.table.filter(|_| op.name.contains("sert")) else {
                return;
            };
            let effects = op.slots.effects.unwrap();
            let is_generated = types.table(table).unwrap().key == TableKey::Generated;
            assert!(!is_generated || effects.contains(Effect::Time));
            let name = types.text(types.decl_name(table));
            found.push((fixture.name, op.name.to_owned(), name.to_owned(), effects));
        });
        // The effect belongs to whoever calls such a function as well.
        for (_, body) in program.bodies().iter() {
            let calls = body.exprs().iter().any(|(_, expr)| {
                matches!(&expr.kind, ExprKind::Call(Call { callee: Callee::Function { def, .. }, .. })
                    if program.def(*def).name.is_some_and(|n| types.text(n.symbol) == "charge"))
            });
            if calls
                && matches!(body.owner, BodyOwner::Def(def) if matches!(program.def(def).kind, DefKind::Route(_)))
            {
                let effects = body.slots.effects.unwrap();
                found.push((fixture.name, "a call".into(), "charge".into(), effects));
            }
        }
    }
    let read = writes.with(Effect::DbRead);
    for (program, operation, table, effects) in [
        ("reading_room", "insert", "Fine", writes.with(Effect::Time)),
        ("reading_room", "upsert", "Book", read.with(Effect::Time)),
        ("reading_room", "a call", "charge", read.with(Effect::Time)),
        ("harbour", "insert", "Visit", read.with(Effect::Time)),
        ("leftovers", "insert", "Thing", writes.with(Effect::Time)),
        ("leftovers", "insert", "Word", writes),
    ] {
        let wanted = (program, operation.to_owned(), table.to_owned(), effects);
        assert!(found.contains(&wanted), "{wanted:?} in {found:#?}");
    }
}

/// What an operation yields (§17.4 to §17.6, §18.2, §18.7 to §18.9). The
/// verifier leaves this to the checker, so the exported programs are held to
/// a table of their own.
#[test]
fn an_operation_has_the_type_of_its_result() {
    let mut seen = BTreeSet::new();
    for mut fixture in completed() {
        let mut found = Vec::new();
        each_operation(&fixture.program, &mut |op| {
            let types = &op.program.types;
            let by = op.arg(0).map(|arg| op.body.expr(arg).ty);
            let by = by.and_then(|ty| match types.kind(ty) {
                TyKind::Function(_, result) => Some(result),
                _ => None,
            });
            let given = op.args.first().and_then(|arg| match arg.value {
                ArgValue::Type(ty) => Some(ty.ty),
                _ => None,
            });
            let ty = op.body.expr(op.expr).ty;
            found.push((
                op.name.to_owned(),
                op.table,
                op.item,
                op.is_row,
                by,
                given,
                ty,
            ));
        });
        let types = &mut fixture.program.types;
        for (name, table, item, is_row, by, given, ty) in found {
            let row = table.map(|table| types.declared(table, &[]));
            let Some(item) = item.or(row) else {
                panic!("{name} of nothing")
            };
            let expected = match name.as_str() {
                "insert" | "upsert" | "get" | "one" => item,
                "update" if is_row => item,
                "delete" if is_row => Ty::VOID,
                "find" | "first" => types.nullable(item),
                "id" => types.id(item),
                "where" | "order_by" | "limit" | "offset" => types.query(item),
                "all" => types.list(given.unwrap_or(item)),
                "count" | "run" => Ty::INT,
                "exists" => Ty::BOOL,
                "batches" => {
                    let list = types.list(item);
                    types.stream(list)
                }
                "page" => {
                    let TyKind::Declared(page, _) = types.kind(ty) else {
                        panic!("a page")
                    };
                    assert_eq!(types.text(types.decl_name(page)), "Page");
                    types.declared(page, &[item])
                }
                // The smallest price is one of the prices (§18.7).
                "min" | "max" => {
                    let by = types.without_null(by.unwrap());
                    types.nullable(by)
                }
                "sum" => types.base(types.without_null(by.unwrap())),
                "avg" => {
                    let by = types.base(types.without_null(by.unwrap()));
                    types.nullable(if by == Ty::FLOAT { by } else { Ty::DECIMAL })
                }
                other => panic!("nothing is said about {other}"),
            };
            let show = |ty| types.show(ty).to_string();
            assert_eq!(show(ty), show(expected), "{name} in {}", fixture.name);
            assert_eq!(types.try_identity(ty), types.try_identity(expected));
            seen.insert(name);
        }
    }
    assert!(seen.len() > 17 && seen.contains("max"), "{seen:?}");
}

/// The arguments of an operation are converted like all others.
#[test]
fn an_argument_of_an_operation_is_converted() {
    let mut seen = BTreeSet::new();
    for fixture in completed() {
        each_operation(&fixture.program, &mut |op| {
            let types = &op.program.types;
            for (n, arg) in op.args.iter().enumerate() {
                let Some(value) = op.arg(n) else { continue };
                let ty = op.body.expr(value).ty;
                let table = op.table.and_then(|table| types.table(table));
                let label = arg.label.map(|label| types.text(label.symbol));
                match (op.name, label) {
                    ("limit" | "offset" | "batches", _) | ("page", Some("size")) => {
                        assert_eq!(ty, Ty::INT, "{}", op.name);
                    }
                    ("id", _) => match table.unwrap().key {
                        TableKey::Generated => assert_eq!(ty, Ty::STR),
                        TableKey::Column(n) => {
                            let key = table.unwrap().columns[n as usize].ty;
                            assert_eq!(types.show(ty).to_string(), types.show(key).to_string());
                        }
                    },
                    ("get" | "find", _) if !matches!(types.kind(ty), TyKind::Function(..)) => {
                        let id = types.kind(types.resolve(ty));
                        assert!(matches!(id, TyKind::Id(row) if types.row_table(row) == op.table));
                    }
                    ("where", Some(_)) => {
                        let ArgParam::Label(field) = arg.param else {
                            panic!("a field")
                        };
                        let base = |ty| types.try_identity(types.base(types.without_null(ty)));
                        let own = table.unwrap().column(field).unwrap().ty;
                        assert_eq!(base(ty), base(own));
                    }
                    _ => continue,
                }
                let row = match &op.body.expr(value).kind {
                    ExprKind::Convert { conversion, .. } => format!("{conversion:?}"),
                    _ => "none".into(),
                };
                seen.insert(format!("{} {row}", op.name));
            }
        });
    }
    // The check of a key that is given as text, and what loses its limits.
    for wanted in [
        "id Refine { proved: false }",
        "page Unrefine",
        "where Nullable",
        "where RowToId",
    ] {
        assert!(seen.contains(wanted), "{wanted} in {seen:?}");
    }
}

/// The number that a literal, or `-` before one, stands for.
fn number(body: &Body, expr: ExprId) -> Option<f64> {
    match &body.expr(expr).kind {
        ExprKind::Literal(literal) => match literal.value.as_ref()? {
            Value::Int(n) => Some(approximate(Number::Int(*n))),
            Value::Decimal(n) => Some(approximate(Number::Decimal(*n))),
            Value::Float(n) => Some(approximate(Number::Float(*n))),
            Value::Duration(n) => Some(approximate(Number::Duration(*n))),
            _ => None,
        },
        ExprKind::Unary {
            op: UnaryOp::Neg,
            operand,
        } => number(body, *operand).map(|n| -n),
        ExprKind::Convert { operand, .. } => number(body, *operand),
        _ => None,
    }
}

#[expect(
    clippy::cast_precision_loss,
    reason = "the programs have small numbers"
)]
fn approximate(number: Number) -> f64 {
    match number {
        Number::Int(n) | Number::Duration(n) => n as f64,
        Number::Decimal(n) => n as f64 / 1e18,
        Number::Float(n) => n.get(),
    }
}

/// Whether a number meets the ranges of a refined type.
fn lies_in(types: &Types, ty: Ty, n: f64) -> bool {
    types.conditions(ty).all(|condition| match condition {
        Condition::Range {
            low,
            high,
            inclusive,
        } => {
            low.is_none_or(|low| approximate(low) <= n)
                && high.is_none_or(|high| {
                    let high = approximate(high);
                    n < high || *inclusive && n <= high
                })
        }
        _ => true,
    })
}

/// It is open whether a literal beside a refined value may lie outside of the
/// refinement (§5.10(2), §5.5(4)), so no program has one.
#[test]
fn a_literal_beside_a_refined_value_fits_it() {
    let mut compared = 0;
    for fixture in completed() {
        let types = &fixture.program.types;
        for (_, body) in fixture.program.bodies().iter() {
            for (_, expr) in body.exprs().iter() {
                let ExprKind::Binary { op, left, right } = &expr.kind else {
                    continue;
                };
                use BinaryOp::{Eq, Ge, Gt, Le, Lt, Ne};
                if !matches!(op, Eq | Ne | Lt | Le | Gt | Ge) {
                    continue;
                }
                for (side, other) in [(*left, *right), (*right, *left)] {
                    let mut own = body.expr(side);
                    while let ExprKind::Convert { operand, .. } = &own.kind {
                        own = body.expr(*operand);
                    }
                    let refined = types.without_null(own.ty);
                    if types.conditions(refined).len() > 0
                        && let Some(n) = number(body, other)
                    {
                        let shown = types.show(refined);
                        assert!(lies_in(types, refined, n), "{n} beside {shown}");
                        compared += 1;
                    }
                }
            }
        }
    }
    assert!(compared > 3, "{compared}");
}
