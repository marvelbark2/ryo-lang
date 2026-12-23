//! The work of the verifier grows with a function and not with its square.
//!
//! Each shape is one where that is easily lost, at a size and at twice the
//! size, large enough for sets of several levels. What is counted is the
//! steps of the sets, those of the comparison of the maps, and the visits of
//! blocks, which is all that can grow faster than the code: everything else
//! is done once for each instruction, edge, or register that a map names.
//!
//! That the way which keeps it small finds what the simple one does is the
//! last test.

use std::fmt::Write;

use super::graph::Graph;
use super::maps::Later;
use super::set::STEPS;
use super::{checked, code, flow};
use crate::image::{ConstValue, Constant, ImageBuilder};
use crate::lir::func::{Function, Param, Signature};
use crate::lir::id::{BlockId, FuncId, TypeId};
use crate::lir::ty::{Kind, TyRef};
use crate::text::{assemble, parse};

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

/// A function whose maps the builder makes, or one that is written with its
/// maps.
fn function(code: &str) -> (ImageBuilder, Function) {
    let is_written = code.contains(" owned (") || code.contains("; no maps");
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
    let functions = if is_written {
        parse(code, &b)
    } else {
        assemble(code, &b)
    };
    let mut functions = functions.unwrap_or_else(|e| panic!("{e}"));
    let (id, f) = functions.remove(0);
    assert_eq!(id, FuncId(2));
    (b, f)
}

fn cost(code: &str) -> Cost {
    let (env, f) = function(code);
    let before = STEPS.get();
    let work = checked(&env, &f).unwrap_or_else(|(at, r)| panic!("{at:?}: {r}"));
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
    doubles_within(shape, n, 80.0);
}

/// With `most` steps for each instruction.
fn doubles_within(shape: impl Fn(usize) -> String, n: usize, most: f64) {
    let (one, two) = (cost(&shape(n)), cost(&shape(2 * n)));
    println!("{one:?}\n{two:?}");
    assert!(
        two.instructions >= one.instructions * 19 / 10,
        "{one:?} {two:?}"
    );
    let work = |c: Cost| c.steps as f64 + (c.along + c.against) as f64;
    assert!(work(two) <= 2.6 * work(one), "{one:?} {two:?}");
    // And it is not large either: some steps for each instruction.
    assert!(work(two) <= most * two.instructions as f64, "{two:?}");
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

/// All of them kept by one handler, into which all the sites fail.
#[test]
fn many_sites_with_a_handler_that_keeps_much() {
    let shape = |n: usize| {
        let (regs, fill) = owned(n);
        let failure = 4 + n;
        let mut code = format!("{HEAD}{regs}  r{failure}: own failure\n");
        write!(code, "  h0: cleanup b1 r{failure}\nb0:\n{fill}").unwrap();
        code += &"  r3 = call f0, (r0) @ src0:1:0 h0\n".repeat(n);
        for (b, end) in [
            "release r2\n  return ()".to_string(),
            format!("rethrow r{failure} @ src0:2:0"),
        ]
        .iter()
        .enumerate()
        {
            if b == 1 {
                code += "b1:\n";
            }
            (4..4 + n).for_each(|r| writeln!(code, "  release r{r}").unwrap());
            writeln!(code, "  {end}").unwrap();
        }
        code
    };
    doubles(shape, 12_000);
}

/// Two rows of blocks beside each other, one with every register full and one
/// with none, whose numbers take turns.
#[test]
fn many_blocks_that_have_little_in_common_with_the_one_before() {
    let shape = |n: usize| {
        let (regs, fill) = owned(n);
        let mut code = format!("{HEAD}{regs}b0: ; no maps\n  release r2\n");
        code += "  branch r1, b1, b2\n";
        write!(code, "b1:\n{fill}  jump b3\nb2:\n  jump b4\n").unwrap();
        for b in 3..2 * n {
            writeln!(code, "b{b}:\n  jump b{}", b + 2).unwrap();
        }
        for b in [2 * n, 2 * n + 1] {
            writeln!(code, "b{b}:").unwrap();
            for r in (4..4 + n).filter(|_| b % 2 == 1) {
                writeln!(code, "  release r{r}").unwrap();
            }
            code += "  return ()\n";
        }
        code
    };
    doubles(shape, 4_000);
}

/// Sites that wait and whose live maps have all that is owned there, which
/// they may, while at every other one nothing of it is read later.
#[test]
fn many_live_maps_that_have_more_than_is_read() {
    let shape = |n: usize| {
        let regs = 400;
        let (decls, fill) = owned(regs);
        let all: Vec<String> = (4..4 + regs).map(|r| format!("r{r}")).collect();
        let all = all.join(", ");
        let mut code = format!("{HEAD}{decls}b0:\n  release r2\n{fill}  r3 = const k1\n");
        let blocks: Vec<String> = (1..=n).map(|b| format!("b{b}")).collect();
        writeln!(code, "  switch r3, [{}], b1", blocks.join(", ")).unwrap();
        for b in 1..=n {
            let wait = "call_wait f1, () @ src0:1:0 owned";
            if b % 2 == 1 {
                writeln!(code, "b{b}:\n  {wait} ({all}) live ({all})").unwrap();
                writeln!(code, "  jump b{}", n + 1).unwrap();
            } else {
                writeln!(code, "b{b}:\n  {wait} ({all}) live (r0, {all})").unwrap();
                writeln!(code, "  fault internal, r0 @ src0:1:0 owned ({all})").unwrap();
            }
        }
        writeln!(code, "b{}:", n + 1).unwrap();
        (4..4 + regs).for_each(|r| writeln!(code, "  release r{r}").unwrap());
        code + "  return ()\n"
    };
    // One step for each of the registers would be more than 100.
    let one = cost(&shape(1_000));
    assert!(one.steps <= 30 * one.instructions as u64, "{one:?}");
}

/// A graph as a function: each block reads a value of its own, which was made
/// at the beginning, and block `b` begins with `more(b)`. As many registers as
/// a leaf has are never named, so that the sets have two levels: the builder
/// takes the square of such a function.
fn graph(to: &[Vec<usize>], decls: &str, more: impl Fn(usize) -> String) -> String {
    let n = to.len();
    let mut code = String::from(HEAD);
    (4..4 + n).for_each(|r| writeln!(code, "  r{r}: t1").unwrap());
    code += decls;
    let regs = decls.lines().count() + 4 + n;
    (regs..regs + 1_024).for_each(|r| writeln!(code, "  r{r}: t1").unwrap());
    for (b, to) in to.iter().enumerate() {
        writeln!(code, "b{b}:").unwrap();
        if b == 0 {
            code += "  r3 = const k1\n";
            (4..4 + n).for_each(|r| writeln!(code, "  r{r} = const k1").unwrap());
        }
        code += &more(b);
        writeln!(
            code,
            "  signal_check hold @ src0:1:0\n  r3 = copy r{}",
            4 + b
        )
        .unwrap();
        match to[..] {
            [] => code += "  release r2\n  return ()\n",
            [a] => writeln!(code, "  jump b{a}").unwrap(),
            [a, b] => writeln!(code, "  branch r1, b{a}, b{b}").unwrap(),
            [a, b, c] => writeln!(code, "  switch r3, [b{a}, b{b}], b{c}").unwrap(),
            _ => unreachable!("three ways at most"),
        }
    }
    code
}

/// Loops inside each other of which only the innermost returns, so what is
/// read in one has to go against the edges out of all of them.
#[test]
fn many_loops_that_are_left_from_the_innermost_one() {
    let shape = |n: usize| {
        let mut to = vec![vec![1], vec![2]];
        to.extend((2..n).map(|b| vec![b + 1, b - 1]));
        to.push(vec![]);
        graph(&to, "", |_| String::new())
    };
    doubles_within(shape, 300, 120.0);
}

/// The same, and what each has borrowed is gone in the one inside it.
#[test]
fn many_loops_in_which_something_is_lost() {
    let shape = |n: usize| {
        let mut to = vec![vec![1], vec![2]];
        to.extend((2..n).map(|b| vec![b + 1, b - 1]));
        to.push(vec![]);
        // The number, the list and the element of a block.
        let list = |b: usize| 6 + n + b;
        let part = |b: usize| 7 + 2 * n + b;
        let mut decls = format!("  r{}: own t4\n", 5 + n);
        (0..=n).for_each(|b| writeln!(decls, "  r{}: own t13", list(b)).unwrap());
        (0..=n).for_each(|b| writeln!(decls, "  r{}: ref(r{}) t4", part(b), list(b)).unwrap());
        graph(&to, &decls, |b| {
            let mut code = String::new();
            for b in (0..=n).filter(|_| b == 0) {
                writeln!(code, "  r{} = new_list ()", list(b)).unwrap();
                let get = "list_get";
                writeln!(
                    code,
                    "  r{} = {get} r{}, r3, proved=false @ src0:1:0",
                    part(b),
                    list(b)
                )
                .unwrap();
            }
            if (1..n).contains(&b) {
                writeln!(code, "  r{} = retain r0", 5 + n).unwrap();
                writeln!(code, "  list_append r{}, r{} @ src0:1:0", list(b), 5 + n).unwrap();
            }
            (0..=n)
                .filter(|_| b == n)
                .for_each(|b| writeln!(code, "  release r{}", list(b)).unwrap());
            code
        })
    };
    doubles_within(shape, 300, 120.0);
}

/// Loops of three blocks inside each other. The way out of each goes through
/// two of them, in one order or in the other as chance has it, so no order of
/// the blocks goes with it for long.
#[test]
fn many_loops_that_no_order_goes_out_of() {
    let shape = |n: usize| {
        let at = |loop_: usize, i: usize| 1 + 3 * loop_ + i;
        let mut to = vec![vec![1]];
        let mut random = 1u32;
        let mut coin = || {
            random = random.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (random >> 24) as usize % 2
        };
        for l in 0..n {
            let (a, b) = [(1, 2), (2, 1)][coin()];
            to.push(vec![at(l, a), at(l, b)]);
            let mut two = [vec![at(l, 0)], vec![at(l, 0)]];
            two[a - 1].push(at(l + 1, 0));
            if l > 0 {
                two[b - 1].push(at(l - 1, 1 + coin()));
            }
            to.extend(two);
        }
        to.push(vec![]);
        graph(&to, "", |_| String::new())
    };
    doubles_within(shape, 100, 160.0);
}

/// One long row with ways in both directions, which can be entered in many
/// places: no block of it stands before the others.
#[test]
fn many_blocks_of_a_cycle_with_many_entries() {
    let shape = |n: usize| {
        // The entries are a row of their own.
        let mut to: Vec<Vec<usize>> = (0..n / 10)
            .map(|k| vec![k + 1, n / 10 + 10 * k + 1])
            .collect();
        to.push(vec![n / 10 + 1]);
        let first = to.len();
        for b in first..first + n {
            to.push(vec![
                (b + 1).min(first + n),
                if b > first { b - 1 } else { b + 1 },
            ]);
        }
        to.push(vec![]);
        graph(&to, "", |_| String::new())
    };
    doubles_within(shape, 300, 120.0);
}

/// A long row in which each goes to the next one and to five others near by,
/// so that few can be taken out, and it is far from one end to the other. In
/// each something is borrowed and lost, which is gone in all of them: so the
/// sets are full of it, and each of these takes a step for 1,024 registers.
/// It is written with its maps, since the builder takes the square of it.
#[test]
fn many_blocks_that_go_to_others_near_by() {
    let shape = |n: usize| {
        let mut code = String::from(HEAD);
        for r in (4..4 + 2 * n).step_by(2) {
            writeln!(code, "  r{r}: own t4\n  r{}: ref(r{r}) t4", r + 1).unwrap();
        }
        code += "b0:\n  r3 = const k1\n  jump b1\n";
        let mut seed = 1u64;
        for b in 1..=n {
            let r = 2 + 2 * b;
            writeln!(code, "b{b}:\n  r{r} = retain r0").unwrap();
            writeln!(code, "  r{} = copy r{r}\n  release r{r}", r + 1).unwrap();
            code += "  signal_check hold @ src0:1:0 owned (r2) live (r0, r2, r3)\n  switch r3, [";
            for _ in 0..5 {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                let near = (b + (seed >> 33) as usize % 21).saturating_sub(10);
                write!(code, "b{}, ", near.clamp(1, n)).unwrap();
            }
            code.truncate(code.len() - 2);
            writeln!(code, "], b{}", b + 1).unwrap();
        }
        writeln!(code, "b{}:\n  release r2\n  return ()", n + 1).unwrap();
        code
    };
    doubles_within(shape, 1_400, 480.0);
}

/// Each goes to two others anywhere, too. To take all of them out would leave a
/// way from nearly each to nearly each other.
#[test]
fn many_blocks_that_go_anywhere() {
    let shape = |n: usize| {
        let mut seed = 1u64;
        let mut to: Vec<Vec<usize>> = Vec::new();
        for b in 0..n {
            to.push(vec![b + 1]);
            for _ in 0..2 {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                to[b].push(1 + (seed >> 33) as usize % n);
            }
        }
        to.push(vec![]);
        graph(&to, "", |_| String::new())
    };
    doubles_within(shape, 250, 160.0);
}

/// `n` layers of blocks, five of one kind and five of another. The second
/// kind goes to all of the first kind one layer back, and the first kind to
/// all of the second in its own layer; both go on to the next layer. What is
/// lost in a layer comes to the one before by a step against any order and
/// then one along it, so visits alone would go around once for each layer.
#[test]
fn many_layers_that_go_back_and_forth() {
    const K: usize = 5;
    let shape = |n: usize| {
        let mut code = String::from(HEAD);
        for r in (4..4 + 2 * n).step_by(2) {
            writeln!(code, "  r{r}: own t4\n  r{}: ref(r{r}) t4", r + 1).unwrap();
        }
        let of = |kind: usize, layer: usize| {
            let first = 1 + K * (2 * layer + kind);
            (first..first + K)
                .map(|b| format!("b{b}"))
                .collect::<Vec<_>>()
        };
        let last = 1 + 2 * K * n;
        let start = [of(0, 0), of(1, 0)].concat().join(", ");
        writeln!(
            code,
            "b0:\n  r3 = const k1\n  switch r3, [{start}], b{last}"
        )
        .unwrap();
        for (layer, kind) in (0..n).flat_map(|layer| [(layer, 0), (layer, 1)]) {
            let mut to = match (kind, layer) {
                (0, _) => of(1, layer),
                (_, 0) => Vec::new(),
                _ => of(0, layer - 1),
            };
            if layer + 1 < n {
                to.extend(of(kind, layer + 1));
            }
            for (i, b) in of(kind, layer).iter().enumerate() {
                writeln!(code, "{b}:").unwrap();
                if (kind, i) == (1, 0) {
                    let r = 4 + 2 * layer;
                    writeln!(code, "  r{r} = retain r0\n  r{} = copy r{r}", r + 1).unwrap();
                    writeln!(code, "  release r{r}").unwrap();
                }
                code += "  signal_check hold @ src0:1:0 owned (r2) live (r0, r2, r3)\n";
                writeln!(code, "  switch r3, [{}], b{last}", to.join(", ")).unwrap();
            }
        }
        writeln!(code, "b{last}:\n  release r2\n  return ()").unwrap();
        code
    };
    doubles_within(shape, 60, 100.0);
}

/// A block with `ways` ways to one other, and a row of `m` blocks in which a
/// sweep over all blocks brings facts one block farther, so that each sweep
/// has something new for the one with many ways: what is lost in the row,
/// along the edges, or what is read in it, `against` them. The others only
/// follow each other. To look at every way of that block in each sweep is
/// what must not be.
fn hub(m: usize, others: usize, ways: usize, against: bool) -> String {
    let mut code = String::from(HEAD);
    for r in (4..4 + 2 * m).step_by(2) {
        let decls = if against {
            ["t1".to_string(), "t1".to_string()]
        } else {
            ["own t4".to_string(), format!("ref(r{r}) t4")]
        };
        writeln!(code, "  r{r}: {}\n  r{}: {}", decls[0], r + 1, decls[1]).unwrap();
    }
    let row = |i: usize| 1 + i;
    let (many, to, other) = (1 + m, 2 + m, 3 + m);
    code += "b0:\n  r3 = const k1\n";
    if against {
        (0..m).for_each(|i| writeln!(code, "  r{} = const k1", 4 + 2 * i).unwrap());
        writeln!(code, "  switch r3, [b{}, b{many}], b{other}", row(m - 1)).unwrap();
    } else {
        writeln!(code, "  branch r1, b{}, b{other}", row(0)).unwrap();
    }
    let read: Vec<String> = (0..m).map(|i| format!("r{}", 4 + 2 * i)).collect();
    let read = format!("r3, {}", read.join(", "));
    for i in 0..m {
        writeln!(code, "b{}:", row(i)).unwrap();
        let (r, before, after) = (4 + 2 * i, row(i.max(1) - 1), row((i + 1).min(m - 1)));
        if against {
            writeln!(
                code,
                "  signal_check hold @ src0:1:0 owned (r2) live ({read})"
            )
            .unwrap();
            writeln!(code, "  r{} = copy r{r}", r + 1).unwrap();
            writeln!(code, "  switch r3, [b{before}], b{after}").unwrap();
        } else {
            code += "  signal_check hold @ src0:1:0 owned (r2) live (r0, r2, r3)\n";
            writeln!(code, "  r{r} = retain r0\n  r{} = copy r{r}", r + 1).unwrap();
            let last = if i == 0 { many } else { before };
            writeln!(code, "  release r{r}\n  switch r3, [b{after}], b{last}").unwrap();
        }
    }
    let all = vec![format!("b{to}"); ways - 1].join(", ");
    writeln!(code, "b{many}:\n  switch r3, [{all}], b{to}\nb{to}:").unwrap();
    if against {
        writeln!(code, "  jump b{}", row(0)).unwrap();
    } else {
        code += "  release r2\n  return ()\n";
    }
    for b in other..other + others {
        writeln!(code, "b{b}:\n  jump b{}", b + 1).unwrap();
    }
    writeln!(code, "b{}:\n  release r2\n  return ()", other + others).unwrap();
    code
}

#[test]
fn many_ways_between_two_blocks() {
    for against in [false, true] {
        let (m, others, ways) = (150, 12_000, 20_000);
        let one = cost(&hub(m, others, ways, against));
        println!("{one:?}");
        let size = (one.instructions + ways) as u64;
        assert!(one.steps <= 20 * size, "{one:?}");
    }
}

/// What is found by sweeps alone, or by one sweep and the blocks taken out,
/// is the same for functions of any graph: what may be empty or gone where
/// each block begins, and what is read later at each site.
#[test]
fn both_ways_find_the_same() {
    let mut seed = 1u64;
    let mut below = |n: usize| {
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
        (seed >> 33) as usize % n
    };
    let mut found = [0; 3];
    for i in 0..400 {
        // In every second function the sets have more than four words.
        let far = |r: usize| r * if i % 2 == 0 { 1 } else { 40 };
        let blocks = 2 + below(30);
        let regs = 14;
        // Plain, owned, and borrowed from an owned one, by turns; and the
        // failures of the two handlers.
        let mut decls = vec!["t1".to_string(); far(regs) + 6];
        for r in 0..regs {
            decls[far(r)] = match r % 3 {
                0 => "t1".into(),
                1 => "own t4".into(),
                _ => format!("ref(r{}) t4", 4 + far(r - 1)),
            };
        }
        let failures = [4 + decls.len(), 5 + decls.len()];
        decls.extend(["own failure".into(), "own failure".into()]);
        let mut code = String::from(HEAD);
        for (r, decl) in decls.iter().enumerate() {
            writeln!(code, "  r{}: {decl}", 4 + r).unwrap();
        }
        // The last two blocks are the handlers'.
        writeln!(code, "  h0: cleanup b{blocks} r{}", failures[0]).unwrap();
        writeln!(
            code,
            "  h1: catch b{} r{} outer h0",
            blocks + 1,
            failures[1]
        )
        .unwrap();
        for b in 0..blocks + 2 {
            writeln!(code, "b{b}:").unwrap();
            if b == 0 {
                code += "  r3 = call f0, (r0) @ src0:1:0 h1\n";
            }
            for _ in 0..below(4) {
                let [plain, own, part] = [0, 1, 2].map(|k| 4 + far(k + 3 * below(4)));
                let handler = ["", " h0", " h1"][below(3)];
                match below(8) {
                    0 => writeln!(code, "  r{plain} = const k1"),
                    1 => writeln!(code, "  r3 = copy r{plain}"),
                    2 => writeln!(code, "  r{own} = retain r0"),
                    3 => writeln!(code, "  release r{own}"),
                    4 => writeln!(code, "  r{part} = copy r0"),
                    5 => writeln!(code, "  r3 = len r{part}"),
                    6 => writeln!(code, "  r{plain} = call f0, (r{part}) @ src0:1:0{handler}"),
                    _ => writeln!(code, "  call_wait f1, () @ src0:1:0{handler}"),
                }
                .unwrap();
            }
            // To the next, so that each is reached, and to any others.
            let mut to: Vec<String> = (0..below(3))
                .map(|_| format!("b{}", 1 + below(blocks - 1)))
                .collect();
            if b < blocks - 1 {
                to.push(format!("b{}", b + 1));
            }
            match to.split_last() {
                None => code += "  return ()\n",
                Some((last, [])) => writeln!(code, "  jump {last}").unwrap(),
                Some((last, first)) => {
                    writeln!(code, "  switch r3, [{}], {last}", first.join(", ")).unwrap();
                }
            }
        }
        // It is not asked whether it is right, only what is found.
        let text = code + "; no maps";
        let (env, f) = function(&text);
        let code = code::Code::read(&env, &f).unwrap_or_else(|(at, r)| panic!("{at:?}: {r}"));
        let g = Graph::of(&code);
        assert_eq!(g.unreached(), None);
        let [one, other] = [usize::MAX, 0].map(|enough| {
            let (may, _) = flow::may(&code, &g, 3, enough);
            [may.empty, may.gone, Later::of(&code, &g, &f, enough).sites]
        });
        for ((one, other), found) in one.iter().zip(&other).zip(&mut found) {
            assert_eq!(one.len(), other.len());
            for (one, other) in one.iter().zip(other) {
                assert_eq!(one.first_difference(other), None, "{text}");
                *found += usize::from(!one.is_empty());
            }
        }
    }
    assert!(found.iter().all(|n| *n > 1_000), "{found:?}");
}
