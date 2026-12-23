//! The work of the verifier grows with a function and not with its square.
//!
//! Each shape is one where that is easily lost, at a size and at twice the
//! size, large enough for sets of several levels. What is counted is the
//! steps of the sets and the visits of blocks, which is all that can grow
//! faster than the code: everything else is done once for each instruction,
//! edge, or register that a map changes.

use std::fmt::Write;

use super::checked;
use super::set::STEPS;
use crate::image::{ConstValue, Constant, ImageBuilder};
use crate::lir::func::{Param, Signature};
use crate::lir::id::{BlockId, FuncId, TypeId};
use crate::lir::ty::{Kind, TyRef};
use crate::text::assemble;

/// What verifying costs.
#[derive(Clone, Copy, Debug)]
struct Cost {
    instructions: usize,
    /// Of the sets, and visits.
    steps: u64,
    along: usize,
    against: usize,
}

/// The parameters of every function here, and `r3`, a number.
const HEAD: &str = "fn f2 \"it\" function src0:0:0 suspending \
    (t4 borrow, t0 borrow, t13 move) -> ()\n  r0: ref t4\n  r1: t0\n  r2: own t13\n  r3: t1\n";

fn cost(code: &str) -> Cost {
    let mut b = ImageBuilder::new([0; 32]);
    b.add_file("a.ryo");
    let [str, bool, int] = [TypeId::STR, TypeId::BOOL, TypeId::INT].map(TyRef::of);
    let list = b.add_type("[str]", Kind::List { elem: str });
    b.add_constant(Constant::new(TypeId::STR, ConstValue::Str("a".into())));
    b.add_constant(Constant::new(TypeId::INT, ConstValue::Int(0)));
    b.declare(Signature::direct([Param::borrowed(str)], [int]));
    b.declare(Signature::suspending([], []));
    let params = [
        Param::borrowed(str),
        Param::borrowed(bool),
        Param::moved(TyRef::of(list)),
    ];
    b.declare(Signature::suspending(params, []));
    let functions = assemble(code, &b).unwrap_or_else(|e| panic!("{e}"));
    let (id, f) = &functions[0];
    assert_eq!(*id, FuncId(2));
    let before = STEPS.get();
    let work = checked(&b, f).unwrap_or_else(|(at, r)| panic!("{at:?}: {r}"));
    let blocks = (0..f.blocks()).map(BlockId);
    Cost {
        instructions: blocks.map(|b| f.code(b).count()).sum(),
        steps: STEPS.get() - before,
        along: work.along,
        against: work.against,
    }
}

/// Compares the shape at `n` with that at `2 * n`. A set of twice as many
/// registers can have a level more, so the work may grow a little more than
/// twice.
fn doubles(shape: impl Fn(usize) -> String, n: usize) {
    let (one, two) = (cost(&shape(n)), cost(&shape(2 * n)));
    println!("{one:?}\n{two:?}");
    assert!(
        two.instructions >= one.instructions * 19 / 10,
        "{one:?} {two:?}"
    );
    let work = |c: Cost| c.steps as f64 + (c.along + c.against) as f64;
    assert!(work(two) <= 2.6 * work(one), "{one:?} {two:?}");
    // And it is not large either: some steps for each instruction.
    assert!(work(two) <= 80.0 * two.instructions as f64, "{two:?}");
}

/// `n` owned registers from `r4` on, and what fills them.
fn owned(n: usize) -> (String, String) {
    let (mut regs, mut fill) = (String::new(), String::new());
    for r in 4..4 + n {
        writeln!(regs, "  r{r}: own t4").unwrap();
        writeln!(fill, "  r{r} = retain r0").unwrap();
    }
    (regs, fill)
}

#[test]
fn many_sites_with_many_full_registers() {
    let shape = |n: usize| {
        let (regs, fill) = owned(n);
        let mut code = format!("{HEAD}{regs}b0:\n{fill}");
        for _ in 0..n {
            code += "  signal_check hold @ src0:1:0\n  r3 = call f0, (r0) @ src0:2:0\n";
        }
        for r in 4..4 + n {
            writeln!(code, "  call_wait f1, () @ src0:3:0\n  release r{r}").unwrap();
        }
        code + "  release r2\n  return ()\n"
    };
    doubles(shape, 4_000);
}

/// All of them with every register full, and each from a block of its own.
#[test]
fn many_edges_into_one_block() {
    let shape = |n: usize| {
        let (regs, fill) = owned(n);
        let mut code = format!("{HEAD}{regs}b0:\n{fill}  jump b1\n");
        for b in 1..=n {
            writeln!(code, "b{b}:\n  call_wait f1, () @ src0:1:0").unwrap();
            writeln!(code, "  branch r1, b{}, b{}", n + 1, (b + 1).min(n + 1)).unwrap();
        }
        writeln!(code, "b{}:", n + 1).unwrap();
        for r in 4..4 + n {
            writeln!(code, "  release r{r}").unwrap();
        }
        code + "  release r2\n  return ()\n"
    };
    doubles(shape, 4_000);
}

/// Each of the handlers takes errors alone, but for the outermost one: a
/// fault and a signal go past all of them. Each keeps one register more than
/// the one around it.
#[test]
fn many_handlers_inside_each_other_around_many_sites() {
    let shape = |n: usize| {
        let (mut code, fill) = owned(n);
        code.insert_str(0, HEAD);
        for h in 0..n {
            writeln!(code, "  r{}: own failure", 4 + n + h).unwrap();
        }
        for h in 0..n {
            let kind = if h == 0 { "cleanup" } else { "catch" };
            write!(code, "  h{h}: {kind} b{} r{}", h + 1, 4 + n + h).unwrap();
            if h > 0 {
                write!(code, " outer h{}", h - 1).unwrap();
            }
            code.push('\n');
        }
        writeln!(code, "b0:\n{fill}").unwrap();
        for h in 0..n {
            writeln!(code, "  r3 = call f0, (r0) @ src0:1:0 h{h}").unwrap();
            writeln!(code, "  call_wait f1, () @ src0:1:0 h{}", n - 1).unwrap();
        }
        for r in 4..4 + n {
            writeln!(code, "  release r{r}").unwrap();
        }
        code += "  release r2\n  return ()\n";
        for h in 0..n {
            writeln!(code, "b{}:\n  release r{}", h + 1, 4 + h).unwrap();
            write!(code, "  rethrow r{} @ src0:2:0", 4 + n + h).unwrap();
            if h > 0 {
                write!(code, " h{}", h - 1).unwrap();
            }
            code.push('\n');
        }
        code
    };
    doubles(shape, 2_000);
}

/// Each element is borrowed from the list and lost when it grows.
#[test]
fn many_that_borrow_from_one_that_is_updated_often() {
    let shape = |n: usize| {
        let mut code = String::from(HEAD);
        for r in 4..4 + n {
            writeln!(code, "  r{r}: ref(r2) t4").unwrap();
        }
        writeln!(code, "  r{}: own t4\nb0:\n  r3 = const k1", 4 + n).unwrap();
        for r in 4..4 + n {
            writeln!(code, "  r{r} = list_get r2, r3, proved=false @ src0:1:0").unwrap();
        }
        for r in 4..4 + n {
            writeln!(code, "  r3 = len r{r}\n  r{} = retain r0", 4 + n).unwrap();
            writeln!(code, "  list_append r2, r{} @ src0:1:0", 4 + n).unwrap();
            if r + 1 < 4 + n {
                writeln!(
                    code,
                    "  r{} = list_get r2, r3, proved=false @ src0:1:0",
                    r + 1
                )
                .unwrap();
            }
            code += "  call_wait f1, () @ src0:1:0\n";
        }
        code + "  release r2\n  return ()\n"
    };
    doubles(shape, 4_000);
}

/// `n` loops inside each other. Each makes a value that all inside it read,
/// one that is read after it, and one that is borrowed and lost in it.
#[test]
fn many_loops_inside_each_other() {
    let shape = |n: usize| {
        let mut code = String::from(HEAD);
        let value = |k: usize| 4 + k;
        let list = 4 + n;
        let part = |k: usize| 5 + n + k;
        (0..n).for_each(|k| writeln!(code, "  r{}: t1", value(k)).unwrap());
        writeln!(code, "  r{list}: own t4").unwrap();
        (0..n).for_each(|k| writeln!(code, "  r{}: ref(r2) t4", part(k)).unwrap());
        // Loop `k` begins at block `1 + k`; behind it is block `2 * n - k`,
        // from which the loop around it goes on.
        let behind = |k: usize| 2 * n + 1 - k;
        code += "b0:\n  r3 = const k1\n";
        (0..n).for_each(|k| writeln!(code, "  r{} = const k1", value(k)).unwrap());
        code += "  jump b1\n";
        for k in 0..n {
            writeln!(code, "b{}:\n  signal_check deliver @ src0:1:0", 1 + k).unwrap();
            writeln!(
                code,
                "  r{} = list_get r2, r3, proved=false @ src0:1:0",
                part(k)
            )
            .unwrap();
            writeln!(
                code,
                "  r3 = len r{}\n  r3 = copy r{}",
                part(k),
                value(n - 1 - k)
            )
            .unwrap();
            writeln!(code, "  branch r1, b{}, b{}", 2 + k, behind(k)).unwrap();
        }
        writeln!(code, "b{}:\n  r{list} = retain r0", 1 + n).unwrap();
        writeln!(code, "  list_append r2, r{list} @ src0:1:0\n  jump b{n}").unwrap();
        for k in (1..n).rev() {
            writeln!(
                code,
                "b{}:\n  r{} = copy r{}",
                behind(k),
                value(k),
                value(k - 1)
            )
            .unwrap();
            writeln!(
                code,
                "  r{list} = retain r0\n  list_append r2, r{list} @ src0:1:0"
            )
            .unwrap();
            writeln!(code, "  jump b{k}").unwrap();
        }
        writeln!(code, "b{}:\n  release r2\n  return ()", behind(0)).unwrap();
        code
    };
    doubles(shape, 600);
}
