#![doc = include_str!("close_in_order.md")]

use super::{End, Example, Fails, FuncTable, Kit, Needs, Run, SiteTable, run};
use crate::lir::builder::FuncBuilder;
use crate::lir::func::{FuncKind, HandlerKind, Param, Signature};
use crate::lir::id::{BlockId, ConstId, FieldId, FuncId, Reg, TypeId};
use crate::lir::inst::Inst;
use crate::lir::operand::{CheckMode, FieldInit, Step, TextPart};
use crate::lir::reg::{RegType, Use};
use crate::lir::ty::{FieldDecl, Kind, TyRef};
use crate::lir::wire::List;

/// The source.
pub const SOURCE: &str = "\
error Stuck(door: str) -> 409

fn close(name: str, stuck: [str]) -> void {
  require !(name in stuck) else Stuck(door: name)
}

fn close_in_order(names: [str], extra: bool, stuck: [str]) -> int {
  defer close(\"base\", stuck)
  var opened = 0
  if extra {
    defer close(\"extra\", stuck)
  }
  for name in names {
    var label = name
    for part in 1..2 {
      defer close(\"{label}.{part}\", stuck)
      opened += 1
    }
    label = label + \"!\"
  }
  require opened < 4 else Stuck(door: \"body\")
  opened
}
";

/// The fields of an entry of the list: the variables of the loops that the
/// deferred expression names.
const LABEL: FieldId = FieldId(0);
const PART: FieldId = FieldId(1);

/// The registers that the copies of deferred code share.
#[derive(Clone, Copy)]
struct Regs {
    stuck: Reg,
    zero: Reg,
    one: Reg,
    cond: Reg,
    /// The list, and how many of its entries are still to run.
    entries: Reg,
    left: Reg,
    fewer: Reg,
    entry: Reg,
    as_close: Reg,
    label: Reg,
    part: Reg,
    text: Reg,
    /// The name in a call that no loop is around.
    fixed: Reg,
}

/// What the copies of deferred code name.
#[derive(Clone, Copy)]
struct Names {
    close: FuncId,
    case: TypeId,
    dot: ConstId,
}

/// Runs the list from its end, and goes on at `done`: a loop that lowering
/// adds, so its check holds signals back.
fn run_list(f: &mut FuncBuilder, kit: &Kit, r: Regs, n: Names, head: BlockId, done: BlockId) {
    let body = f.block();
    f.start(head);
    f.push(Inst::Lt {
        dst: r.cond,
        a: r.zero,
        b: r.left,
    });
    f.branch(r.cond, body, done);

    f.start(body);
    f.at(kit.at("^defer close(\"{label}"));
    f.push(Inst::SignalCheck {
        mode: CheckMode::Hold,
    });
    // It counts as run before it runs: if it fails, the others are left. The
    // handler reads the count, and what fails has written nothing: hence a
    // register between.
    f.push(Inst::IntSub {
        dst: r.fewer,
        a: r.left,
        b: r.one,
    });
    f.push(Inst::Copy {
        dst: r.left,
        src: r.fewer,
    });
    f.push(Inst::ListGet {
        dst: r.entry,
        list: r.entries,
        index: r.left,
        proved: false,
    });
    f.push(Inst::AsType {
        dst: r.as_close,
        value: Use::read(r.entry),
        ty: n.case,
    });
    f.push(Inst::FieldGet {
        dst: r.label,
        object: r.as_close,
        field: LABEL,
    });
    f.push(Inst::FieldGet {
        dst: r.part,
        object: r.as_close,
        field: PART,
    });
    f.at(kit.at("^\"{label}.{part}\""));
    f.push(Inst::TextBuild {
        dst: r.text,
        parts: List::of(&[
            TextPart::Value {
                reg: r.label,
                places: None,
            },
            TextPart::Const(n.dot),
            TextPart::Value {
                reg: r.part,
                places: None,
            },
        ]),
    });
    f.at(kit.at("defer ^close(\"{label}"));
    f.push(Inst::Call {
        results: List::EMPTY,
        func: n.close,
        args: List::of(&[Use::read(r.text), Use::read(r.stuck)]),
    });
    f.push(Inst::Release { value: r.text });
    f.jump(head);
}

/// Gives the entries from `from` on the last value of `label`, whose scope
/// ends: another added loop.
fn end_scope(
    f: &mut FuncBuilder,
    kit: &Kit,
    r: Regs,
    n: Names,
    (at, from, label, copy): (Reg, Reg, Reg, Reg),
    done: BlockId,
) {
    let body = f.block();
    f.push(Inst::Copy { dst: at, src: from });
    f.push(Inst::Lt {
        dst: r.cond,
        a: at,
        b: r.left,
    });
    f.branch(r.cond, body, done);

    f.start(body);
    f.at(kit.at("^defer close(\"{label}"));
    f.push(Inst::SignalCheck {
        mode: CheckMode::Hold,
    });
    f.push(Inst::Retain {
        dst: copy,
        src: label,
    });
    f.push(Inst::Store {
        root: r.entries,
        path: List::of(&[
            Step::Index { at, proved: false },
            Step::Case(n.case),
            Step::Field(LABEL),
        ]),
        value: copy,
    });
    f.push(Inst::RangeNext {
        at,
        end: r.left,
        inclusive: false,
        body,
        done,
    });
}

/// Calls `close` for a `defer` outside the loops, whose variables are read
/// where they are.
fn close_fixed(f: &mut FuncBuilder, kit: &Kit, r: Regs, n: Names, name: ConstId, at: &str) {
    f.konst(r.fixed, name);
    f.at(kit.at(at));
    f.push(Inst::Call {
        results: List::EMPTY,
        func: n.close,
        args: List::of(&[Use::read(r.fixed), Use::read(r.stuck)]),
    });
}

/// The example.
pub fn example() -> Example {
    let mut kit = Kit::new("close_in_order", SOURCE);
    let (int, bool) = (TypeId::INT, TypeId::BOOL);
    let str = TyRef::of(TypeId::STR);
    let names_type = kit.image.add_type("[str]", Kind::List { elem: str });
    let stuck_type = kit.image.add_type(
        "Stuck",
        Kind::Error {
            status: 409,
            fields: [FieldDecl::new("door", str)].into(),
            default_message: "stuck".into(),
        },
    );
    // What lowering adds: one case for each `defer` in the loops.
    let deferred = kit.image.reserve_type();
    let case = kit.image.add_type(
        "deferred.close",
        Kind::Case {
            parent: deferred,
            index: 0,
            fields: [FieldDecl::new("label", str), FieldDecl::new("part", int)].into(),
        },
    );
    kit.image.define_type(
        deferred,
        "deferred",
        Kind::Enum {
            cases: [case].into(),
        },
    );
    let entries_type = kit.image.add_type(
        "[deferred]",
        Kind::List {
            elem: deferred.into(),
        },
    );
    let close_sig = Signature::direct([Param::borrowed(str), Param::borrowed(names_type)], []);
    let sig = Signature::direct(
        [
            Param::borrowed(names_type),
            Param::borrowed(bool),
            Param::borrowed(names_type),
        ],
        [TyRef::of(int)],
    );
    let close = kit.image.declare(close_sig.clone());
    let id = kit.image.declare(sig.clone());
    let [minus, zero, one, two, four] = [-1, 0, 1, 2, 4].map(|n| kit.int(n));
    let (no, yes) = (kit.bool(false), kit.bool(true));
    let [base_name, extra_name, body_name, bang, dot] =
        ["base", "extra", "body", "!", "."].map(|s| kit.str(s));
    let n = Names { close, case, dot };

    let mut f = kit.func("close", FuncKind::Function, "fn ^close(", &close_sig);
    let (name, stuck) = (f.param(0), f.param(1));
    let found = f.plain(bool);
    let copy = f.owned(str);
    let error = f.owned(stuck_type);
    let (refused, fine) = (f.block(), f.block());
    f.push(Inst::ListContains {
        dst: found,
        list: stuck,
        value: name,
    });
    f.branch(found, refused, fine);
    f.start(refused);
    f.push(Inst::Retain {
        dst: copy,
        src: name,
    });
    f.push(Inst::NewObject {
        dst: error,
        ty: stuck_type,
        fields: List::of(&[FieldInit::Value(copy)]),
    });
    f.at(kit.at("^require !("));
    f.push(Inst::Throw { error });
    f.start(fine);
    f.ret(&[]);
    kit.define(close, f);

    let mut f = kit.func(
        "close_in_order",
        FuncKind::Function,
        "fn ^close_in_order",
        &sig,
    );
    let (names, extra, stuck) = (f.param(0), f.param(1), f.param(2));
    let (opened, has_extra) = (f.plain(int), f.plain(bool));
    let entries = f.owned(entries_type);
    let r = Regs {
        stuck,
        zero: f.plain(int),
        one: f.plain(int),
        cond: f.plain(bool),
        entries,
        left: f.plain(int),
        fewer: f.plain(int),
        entry: f.borrowed(deferred, entries),
        as_close: f.borrowed(case, entries),
        label: f.borrowed(str, entries),
        part: f.plain(int),
        text: f.owned(str),
        fixed: f.lasting(str),
    };
    let at = f.plain(int);
    let name = f.lasting(str);
    let label = f.owned(str);
    let (from, i) = (f.plain(int), f.plain(int));
    let (part, last_part) = (f.plain(int), f.plain(int));
    let copy = f.owned(str);
    let made = f.owned(case);
    let longer = f.owned(str);
    let limit = f.plain(int);
    let error = f.owned(stuck_type);
    // The failure that goes on, and one that comes later.
    let (first, later) = (f.owned(RegType::Failure), f.owned(RegType::Failure));

    // For each stretch of deferred code there is a handler that runs it
    // while a failure unwinds, and one for a failure of that code itself.
    let [base_entry, base_after, base_again] = [(); 3].map(|()| f.block());
    let [extra_entry, extra_call, extra_after, extra_again] = [(); 4].map(|()| f.block());
    let [list_entry, list_head, list_after, list_again] = [(); 4].map(|()| f.block());
    let [scope_entry, scope_after, scope_again] = [(); 3].map(|()| f.block());
    let cleanup = HandlerKind::Cleanup;
    let on_base = f.handler(cleanup, base_entry, first, None);
    let in_base = f.handler(cleanup, base_again, later, None);
    let on_extra = f.handler(cleanup, extra_entry, first, Some(on_base));
    let in_extra = f.handler(cleanup, extra_again, later, Some(on_base));
    let on_list = f.handler(cleanup, list_entry, first, Some(on_extra));
    let in_list = f.handler(cleanup, list_again, later, Some(on_extra));
    let on_scope = f.handler(cleanup, scope_entry, first, Some(on_list));
    let in_scope = f.handler(cleanup, scope_again, later, Some(on_list));

    let [with_extra, start, head, body, inner, inner_end, inner_after] =
        [(); 7].map(|()| f.block());
    let [
        end,
        refused,
        normal_list,
        after_list,
        normal_extra,
        normal_base,
    ] = [(); 6].map(|()| f.block());

    f.konst(r.zero, zero);
    f.konst(r.one, one);
    f.konst(opened, zero);
    f.konst(has_extra, no);
    f.branch(extra, with_extra, start);

    f.start(with_extra);
    f.konst(has_extra, yes);
    f.jump(start);

    f.start(start);
    f.push(Inst::NewList {
        dst: entries,
        items: List::EMPTY,
    });
    f.konst(r.left, zero);
    f.konst(at, minus);
    f.jump(head);

    f.start(head);
    f.push(Inst::ListNext {
        item: name,
        list: names,
        at,
        body,
        done: end,
    });

    f.start(body);
    f.protect(Some(on_list));
    f.at(kit.at("^for name"));
    f.push(Inst::SignalCheck {
        mode: CheckMode::Deliver,
    });
    f.push(Inst::Retain {
        dst: label,
        src: name,
    });
    f.push(Inst::Copy {
        dst: from,
        src: r.left,
    });
    f.konst(part, one);
    f.konst(last_part, two);
    f.jump(inner);

    f.start(inner);
    f.protect(Some(on_scope));
    f.at(kit.at("^for part"));
    f.push(Inst::SignalCheck {
        mode: CheckMode::Deliver,
    });
    f.push(Inst::Retain {
        dst: copy,
        src: label,
    });
    f.push(Inst::NewObject {
        dst: made,
        ty: case,
        fields: List::of(&[FieldInit::Value(copy), FieldInit::Value(part)]),
    });
    f.at(kit.at("^defer close(\"{label}"));
    f.push(Inst::ListAppend {
        list: entries,
        value: made,
    });
    f.push(Inst::Len {
        dst: r.left,
        value: entries,
    });
    f.at(kit.at("^opened += 1"));
    f.push(Inst::IntAdd {
        dst: opened,
        a: opened,
        b: r.one,
    });
    f.push(Inst::RangeNext {
        at: part,
        end: last_part,
        inclusive: true,
        body: inner,
        done: inner_end,
    });

    f.start(inner_end);
    f.konst(r.fixed, bang);
    f.at(kit.at("^label + \"!\""));
    f.push(Inst::Concat {
        dst: longer,
        left: Use::read(label),
        right: r.fixed,
    });
    f.push(Inst::Release { value: label });
    f.push(Inst::Move {
        dst: label,
        src: longer,
    });
    f.protect(Some(on_list));
    end_scope(&mut f, &kit, r, n, (i, from, label, copy), inner_after);

    f.start(inner_after);
    f.push(Inst::Release { value: label });
    f.jump(head);

    f.start(end);
    f.konst(limit, four);
    f.push(Inst::Lt {
        dst: r.cond,
        a: opened,
        b: limit,
    });
    f.branch(r.cond, normal_list, refused);

    f.start(refused);
    f.konst(r.fixed, body_name);
    f.push(Inst::Retain {
        dst: copy,
        src: r.fixed,
    });
    f.push(Inst::NewObject {
        dst: error,
        ty: stuck_type,
        fields: List::of(&[FieldInit::Value(copy)]),
    });
    f.protect(Some(on_list));
    f.at(kit.at("^require opened"));
    f.push(Inst::Throw { error });

    // The body has its value. What is deferred runs, each part with the
    // handler for what is left after it.
    run_list(&mut f, &kit, r, n, normal_list, after_list);
    f.start(after_list);
    f.push(Inst::Release { value: entries });
    f.branch(has_extra, normal_extra, normal_base);
    f.start(normal_extra);
    f.protect(Some(on_base));
    close_fixed(&mut f, &kit, r, n, extra_name, "defer ^close(\"extra");
    f.jump(normal_base);
    f.start(normal_base);
    f.protect(None);
    close_fixed(&mut f, &kit, r, n, base_name, "defer ^close(\"base");
    f.ret(&[opened]);

    // The same while a failure unwinds. A failure of the deferred code is
    // joined to the one before it, and what is left still runs.
    let again = |f: &mut FuncBuilder, entry, next| {
        f.start(entry);
        f.push(Inst::JoinFailures {
            dst: first,
            earlier: first,
            later,
        });
        f.jump(next);
    };
    f.start(scope_entry);
    f.protect(Some(in_scope));
    end_scope(&mut f, &kit, r, n, (i, from, label, copy), scope_after);
    f.start(scope_after);
    f.push(Inst::Release { value: label });
    f.protect(Some(on_list));
    f.push(Inst::Rethrow { failure: first });
    again(&mut f, scope_again, scope_after);

    f.start(list_entry);
    f.jump(list_head);
    f.protect(Some(in_list));
    run_list(&mut f, &kit, r, n, list_head, list_after);
    f.start(list_after);
    f.push(Inst::Release { value: entries });
    f.protect(Some(on_extra));
    f.push(Inst::Rethrow { failure: first });
    again(&mut f, list_again, list_head);

    f.start(extra_entry);
    f.branch(has_extra, extra_call, extra_after);
    f.start(extra_call);
    f.protect(Some(in_extra));
    close_fixed(&mut f, &kit, r, n, extra_name, "defer ^close(\"extra");
    f.jump(extra_after);
    f.start(extra_after);
    f.protect(Some(on_base));
    f.push(Inst::Rethrow { failure: first });
    again(&mut f, extra_again, extra_after);

    f.start(base_entry);
    f.protect(Some(in_base));
    close_fixed(&mut f, &kit, r, n, base_name, "defer ^close(\"base");
    f.jump(base_after);
    f.start(base_after);
    f.protect(None);
    f.push(Inst::Rethrow { failure: first });
    again(&mut f, base_again, base_after);
    kit.define(id, f);

    let mut fails = |name: &str, at: &str| {
        let name = kit.str(name);
        Fails::Error {
            error: kit.object(stuck_type, &[name]),
            at: kit.at(at),
        }
    };
    let in_close = "^require !(";
    let from_body = fails("body", "^require opened");
    let of_a = fails("a!.1", in_close);
    let of_b = fails("b!.2", in_close);
    let (of_extra, of_base) = (fails("extra", in_close), fails("base", in_close));
    let mut args = |names: &[&str], extra, stuck: &[&str]| {
        vec![
            kit.strs(names_type, names),
            if extra { yes } else { no },
            kit.strs(names_type, stuck),
        ]
    };
    let runs = vec![
        run("closes all", args(&["a"], true, &[]), End::Done(vec![two])),
        run(
            "has nothing in the loops",
            args(&[], false, &[]),
            End::Done(vec![zero]),
        ),
        Run {
            logged: vec![of_extra],
            ..run(
                "goes on after one that fails",
                args(&["a"], true, &["extra", "a!.1"]),
                End::Failed(of_a.clone()),
            )
        },
        Run {
            logged: vec![of_b, of_a, of_base],
            ..run(
                "keeps the failure of the body",
                args(&["a", "b"], true, &["base", "a!.1", "b!.2"]),
                End::Failed(from_body),
            )
        },
    ];
    Example {
        name: "close_in_order",
        source: SOURCE,
        image: kit.finish(),
        entry: id,
        needs: Needs::NOTHING,
        runs,
        tables: TABLES,
    }
}

/// As the builder gave them, kept so that a change shows. That they are right
/// is checked by `tests/lir_tables.rs`, which works them out another way.
const TABLES: &[FuncTable] = &[
    // close
    FuncTable {
        words: 7,
        results: &[],
        regs: &[2, 3, 4, 5, 6],
        sites: &[SiteTable {
            op: "throw",
            at: (3, 2),
            handler: None,
            writes: &[],
            owned: &[],
            live: None,
        }],
        kept: &[],
    },
    // close_in_order
    FuncTable {
        words: 34,
        results: &[2],
        regs: &[
            3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25,
            26, 27, 28, 29, 30, 31, 32, 33,
        ],
        sites: &[
            SiteTable {
                op: "call",
                at: (7, 8),
                handler: Some(1),
                writes: &[],
                owned: &[29],
                live: None,
            },
            SiteTable {
                op: "rethrow",
                at: (7, 8),
                handler: None,
                writes: &[],
                owned: &[],
                live: None,
            },
            SiteTable {
                op: "call",
                at: (10, 10),
                handler: Some(3),
                writes: &[],
                owned: &[29],
                live: None,
            },
            SiteTable {
                op: "rethrow",
                at: (10, 10),
                handler: Some(0),
                writes: &[],
                owned: &[],
                live: None,
            },
            SiteTable {
                op: "rethrow",
                at: (15, 12),
                handler: Some(2),
                writes: &[],
                owned: &[],
                live: None,
            },
            SiteTable {
                op: "rethrow",
                at: (15, 6),
                handler: Some(4),
                writes: &[],
                owned: &[5],
                live: None,
            },
            SiteTable {
                op: "signal_check",
                at: (12, 2),
                handler: Some(4),
                writes: &[],
                owned: &[5],
                live: None,
            },
            SiteTable {
                op: "signal_check",
                at: (14, 4),
                handler: Some(6),
                writes: &[],
                owned: &[5, 19],
                live: None,
            },
            SiteTable {
                op: "list_append",
                at: (15, 6),
                handler: Some(6),
                writes: &[],
                owned: &[5, 19],
                live: None,
            },
            SiteTable {
                op: "int_add",
                at: (16, 6),
                handler: Some(6),
                writes: &[3],
                owned: &[5, 19],
                live: None,
            },
            SiteTable {
                op: "concat",
                at: (18, 12),
                handler: Some(6),
                writes: &[26],
                owned: &[5, 19],
                live: None,
            },
            SiteTable {
                op: "throw",
                at: (20, 2),
                handler: Some(4),
                writes: &[],
                owned: &[5],
                live: None,
            },
            SiteTable {
                op: "call",
                at: (10, 10),
                handler: Some(0),
                writes: &[],
                owned: &[],
                live: None,
            },
            SiteTable {
                op: "call",
                at: (7, 8),
                handler: None,
                writes: &[],
                owned: &[],
                live: None,
            },
            SiteTable {
                op: "signal_check",
                at: (15, 6),
                handler: Some(4),
                writes: &[],
                owned: &[5, 19],
                live: None,
            },
            SiteTable {
                op: "store",
                at: (15, 6),
                handler: Some(4),
                writes: &[],
                owned: &[5, 19],
                live: None,
            },
            SiteTable {
                op: "signal_check",
                at: (15, 6),
                handler: Some(4),
                writes: &[],
                owned: &[5],
                live: None,
            },
            SiteTable {
                op: "int_sub",
                at: (15, 6),
                handler: Some(4),
                writes: &[10],
                owned: &[5],
                live: None,
            },
            SiteTable {
                op: "list_get",
                at: (15, 6),
                handler: Some(4),
                writes: &[11],
                owned: &[5],
                live: None,
            },
            SiteTable {
                op: "as_type",
                at: (15, 6),
                handler: Some(4),
                writes: &[12],
                owned: &[5],
                live: None,
            },
            SiteTable {
                op: "text_build",
                at: (15, 18),
                handler: Some(4),
                writes: &[15],
                owned: &[5],
                live: None,
            },
            SiteTable {
                op: "call",
                at: (15, 12),
                handler: Some(4),
                writes: &[],
                owned: &[5, 15],
                live: None,
            },
            SiteTable {
                op: "signal_check",
                at: (15, 6),
                handler: Some(7),
                writes: &[],
                owned: &[5, 19, 29],
                live: None,
            },
            SiteTable {
                op: "store",
                at: (15, 6),
                handler: Some(7),
                writes: &[],
                owned: &[5, 19, 29],
                live: None,
            },
            SiteTable {
                op: "signal_check",
                at: (15, 6),
                handler: Some(5),
                writes: &[],
                owned: &[5, 29],
                live: None,
            },
            SiteTable {
                op: "int_sub",
                at: (15, 6),
                handler: Some(5),
                writes: &[10],
                owned: &[5, 29],
                live: None,
            },
            SiteTable {
                op: "list_get",
                at: (15, 6),
                handler: Some(5),
                writes: &[11],
                owned: &[5, 29],
                live: None,
            },
            SiteTable {
                op: "as_type",
                at: (15, 6),
                handler: Some(5),
                writes: &[12],
                owned: &[5, 29],
                live: None,
            },
            SiteTable {
                op: "text_build",
                at: (15, 18),
                handler: Some(5),
                writes: &[15],
                owned: &[5, 29],
                live: None,
            },
            SiteTable {
                op: "call",
                at: (15, 12),
                handler: Some(5),
                writes: &[],
                owned: &[5, 15, 29],
                live: None,
            },
        ],
        kept: &[
            &[],
            &[29],
            &[],
            &[29],
            &[5],
            &[5, 29],
            &[5, 19],
            &[5, 19, 29],
        ],
    },
];
