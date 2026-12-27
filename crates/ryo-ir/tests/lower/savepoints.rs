//! Which `catch` is a savepoint. The lowering finds it out for all operands of a
//! body in one walk. Here each operand is asked for alone, as the rule says it, and
//! what comes out is the same.

mod rule;

use crate::programs;
use rule::Rule;
use ryo_base::Encoding;
use ryo_ir::image::ImageBuilder;
use ryo_ir::lir::id::{BlockId, FuncId};
use ryo_ir::lir::inst::Inst;
use ryo_ir::lower::call::{close, functions};
use ryo_sema::calls::{Calls, Unit};
use ryo_sema::hir::fixtures::Fixture;
use ryo_sema::hir::{ExprId, ExprKind, Node, StmtKind};
use std::collections::BTreeMap;

/// A line and a column, as an instruction has them.
type Place = (u32, u32);

/// Compares the two for each function of a program that has its code. Gives the
/// number of the `catch`es, and of those that are savepoints. Several may begin at
/// one place, one in the operand of the other.
fn compared(fixture: &Fixture) -> (usize, usize) {
    let library = programs::library(fixture);
    let calls = Calls::new(&fixture.program, &library);
    let mut image = ImageBuilder::new([0; 32]);
    let mut whole = programs::lowering(fixture, &calls, &mut image);
    functions(&mut whole).expect("functions");
    close(&mut whole).expect("plans");
    let funcs: Vec<(Unit, FuncId)> = whole.funcs.iter().map(|(&unit, &id)| (unit, id)).collect();
    let mut rule = Rule::new(&calls);
    let mut count = (0, 0);
    for (unit, func) in funcs {
        let (Some(function), Unit::Body(id) | Unit::Lambda(id, _)) = (image.function(func), unit)
        else {
            continue;
        };
        let body = fixture.program.body(id);
        let place = |expr: ExprId| -> Place {
            let span = body.expr(expr).span;
            let file = fixture.sources.file(span.file);
            let at = file.position(span.range.start(), Encoding::Utf32);
            let at = at.expect("a place in the file");
            (at.line, at.column)
        };
        let mut wanted = BTreeMap::<Place, u32>::new();
        let mut defers = false;
        for node in calls.unit_nodes(unit) {
            if let Node::Stmt(stmt) = node {
                defers |= matches!(body.stmt(stmt).kind, StmtKind::Defer(_));
            }
            let Node::Expr(expr) = node else { continue };
            if let ExprKind::Catch { operand, .. } = body.expr(expr).kind {
                count.0 += 1;
                if rule.wants(id, operand) {
                    count.1 += 1;
                    *wanted.entry(place(expr)).or_default() += 1;
                }
            }
        }
        let mut found = BTreeMap::<Place, u32>::new();
        for block in (0..function.blocks()).map(BlockId) {
            for instr in function.code(block) {
                if matches!(instr.inst, Inst::Savepoint { .. }) {
                    let site = instr.site.and_then(|site| function.site(site));
                    let at = site.expect("one that can fail").pos.at;
                    *found.entry((at.line, at.column)).or_default() += 1;
                }
            }
        }
        if defers {
            // What is deferred may be there twice.
            for (place, found) in &mut found {
                if wanted.get(place).is_some_and(|wanted| *found == 2 * wanted) {
                    *found /= 2;
                }
            }
        }
        assert_eq!(found, wanted, "{}", function.name());
    }
    count
}

#[test]
fn those_of_the_programs() {
    let all = programs::all();
    let all = all.iter().map(|case| compared(&case.program()));
    let (_, savepoints) = all.fold((0, 0), |all, one| (all.0 + one.0, all.1 + one.1));
    assert!(savepoints > 0);
}

/// Operands that send something, each hidden in another way. Two have a `catch` in
/// them that sends nothing.
const HIDDEN: &str = r#"error Gone -> 410

type Told { by: int = write_row("a"), at: int }

type Later { run: () -> int }

context title: int { write_row("t") }

fn by_field() -> int { let told: Told = { at: 1 } told.by }

fn a_field() -> int { by_field() catch _ => 1 }

fn in_a_record(at: int) -> int {
  { let told: Told = { at: at } told.by } catch _ => 1
}

fn by_default(n: int = publish_text("c")) -> int { n }

fn a_default() -> int { by_default() catch _ => 1 }

fn a_context() -> int { title catch _ => 1 }

fn a_read() -> int { find_row("o") catch _ => 1 }

fn in_a_context() -> int { (title + 1) catch _ => 1 }

fn even(n: int) -> int { if n == 0 { enqueue_job("d") } else { odd(n - 1) } }

fn odd(n: int) -> int { if n == 0 { 1 } else { even(n - 1) } }

fn a_circle(n: int) -> int { odd(n) catch _ => 1 }

fn ping(n: int) -> int { if n == 0 { 1 } else { pong(n - 1) } }

fn pong(n: int) -> int { if n == 0 { emit_event("k") } else { ping(n - 1) } }

fn a_circle_from_behind(n: int) -> int { ping(n) catch _ => 1 }

fn later(f: () -> int) { after_commit(f) }

fn for_the_commit() -> int { { pause(1ms) later(() => 1) 1 } catch _ => 2 }

fn deep(n: int) -> int { a_circle(n) + 1 }

fn further_in(n: int) -> int { deep(n) catch _ => 1 }

fn beside(n: int) -> int { { pause(1ms) deep(n) } catch _ => 1 }

fn a_field_called(later: Later) -> int { later.run() catch _ => 1 }

fn an_argument(n: int) -> int { apply(() => write_row("e")) catch _ => n }

fn a_branch() -> int {
  { parallel { let a = emit_event("f") let b = 1 } a + b } catch _ => 1
}

fn in_an_arm(n: int) -> int {
  { { pause(1ms) n } catch _ => write_row("g") } catch _ => 1
}

fn in_a_guard(n: int) -> int {
  { { pause(1ms) n } catch { _ if write_row("h") > 1 => 1 } } catch _ => 1
}

fn registered(n: int) -> int { { defer write_row("i") pause(1ms) n } catch _ => 1 }

fn read(names: [stream<str>]) -> int {
  { var n = 0 for name in names[0] { n += 1 } n } catch _ => 1
}

fn counted() -> int { var n = 0 for line in lines_of("l") { n += 1 } n }

fn read_elsewhere() -> int { counted() catch _ => 1 }

fn decoded(text: str) -> int { decode(text, Told).at }

fn a_decoder(text: str) -> int { decoded(text) catch _ => 1 }

fn in_a_row() -> int { write_row("m") catch { Gone => 1 } catch { Fault => 2 } }

fn in_a_let(n: int) -> int { { let a = write_row("n") catch _ => 1 a + n } catch _ => 1 }

fn made_beside_a_wait() -> int {
  let send: () -> int = { pause(1ms) () => write_row("j") } catch _ => () => 1
  send()
}
"#;

/// Operands that send nothing.
const QUIET: &str = r#"error Gone -> 410

fn only_made() -> int {
  let send: () -> int = { () => write_row("a") } catch _ => () => 1
  send()
}

fn only_waits(n: int) -> int { { pause(1ms) fetch("b") n } catch _ => 1 }

fn only_fails(n: int) -> int { { if n == 0 { throw Gone() } n } catch _ => write_row("c") }

fn only_later(n: int) -> int {
  { pause(1ms) after_commit(() => write_row("d")) n } catch _ => 1
}

fn before_and_behind(n: int) -> int {
  write_row("e")
  let found = { pause(1ms) n } catch _ => 1
  found + write_row("f")
}
"#;

#[test]
fn those_of_what_is_hidden() {
    let hidden = programs::inferred("hidden", HIDDEN);
    assert_eq!(compared(&hidden), (27, 25));
    let quiet = programs::inferred("quiet", QUIET);
    assert_eq!(compared(&quiet), (5, 0));
}
