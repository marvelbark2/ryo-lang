//! Printing and reading take time in proportion to the text. Each test has
//! one large thing of a kind that a text can have. A square of it would take
//! minutes or more; what is there takes seconds, also without optimisation,
//! and the limit lies far from both.

#[path = "text/world.rs"]
mod world;

use std::fmt::Write;
use std::sync::{Mutex, PoisonError, mpsc};
use std::time::{Duration, Instant};

use ryo_ir::image::{ConstValue, Constant, ImageBuilder};
use ryo_ir::lir::func::Signature;
use ryo_ir::lir::id::TypeId;
use ryo_ir::lir::ty::{Kind, TyRef};
use ryo_ir::text::{parse, print};

const LIMIT: Duration = Duration::from_secs(30);

/// Runs `work` and fails when the limit is over, whether it has ended or not.
fn within_the_limit(work: impl FnOnce() + Send + 'static) {
    static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());
    let _turn = ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner);
    let (done, wait) = mpsc::channel();
    let started = Instant::now();
    std::thread::spawn(move || {
        work();
        let _ = done.send(());
    });
    match wait.recv_timeout(LIMIT) {
        Ok(()) => println!("{:?}", started.elapsed()),
        Err(mpsc::RecvTimeoutError::Timeout) => panic!("it takes more than {LIMIT:?}"),
        Err(mpsc::RecvTimeoutError::Disconnected) => panic!("it panicked"),
    }
}

const HEAD: &str = "fn f5 \"it\" function src0:9:0 direct (t4 borrow) -> ()\n  r0: ref t4\n";

/// Reads a text, puts it into an image and goes there and back.
fn go(text: &str) -> String {
    world::there_and_back(&world::image(text))
}

/// The sets are whole, so this text is the square of the code: 1,000 sites
/// with 1,000 full registers, a million of them in the text.
#[test]
fn many_long_sets() {
    within_the_limit(|| {
        let n = 1_000;
        let mut code = String::from(HEAD);
        (1..=n).for_each(|r| writeln!(code, "  r{r}: own t4").unwrap());
        code += "b0:\n";
        (1..=n).for_each(|r| writeln!(code, "  r{r} = retain r0").unwrap());
        let all: Vec<String> = (1..=n).map(|r| format!("r{r}")).collect();
        let site = format!("  call f0, (r0) @ src0:9:1 owned ({})\n", all.join(", "));
        let code = code + &site.repeat(n);
        let text = go(&(code + "  return ()\n"));
        assert!(text.len() > 4 * n * n);
    });
}

/// Blocks that are named long before they stand in the text, registers that
/// borrow from a later one, handlers inside each other, inlined calls inside
/// each other.
#[test]
fn many_things_that_name_each_other() {
    within_the_limit(|| {
        let n = 30_000;
        let mut code = String::from(HEAD);
        (1..n).for_each(|r| writeln!(code, "  r{r}: ref(r{}) t4", 2 * n - r).unwrap());
        (n..2 * n).for_each(|r| writeln!(code, "  r{r}: own failure").unwrap());
        code += "  i0: f0 @ src0:1:1\n";
        (1..n).for_each(|i| writeln!(code, "  i{i}: f0 @ src0:1:1@i{}", i - 1).unwrap());
        writeln!(code, "  h0: cleanup b{} r{n}", 2 * n).unwrap();
        for h in 1..n {
            let (entry, failure) = (2 * n - h, 2 * n - h);
            writeln!(code, "  h{h}: catch b{entry} r{failure} outer h{}", h - 1).unwrap();
        }
        for b in 0..2 * n {
            writeln!(code, "b{b}:\n  branch r0, b{}, b{}", 2 * n - b, b + 1).unwrap();
        }
        writeln!(code, "b{}:\n  return ()", 2 * n).unwrap();
        go(&code);
    });
}

/// Lines with one long operand of each kind.
#[test]
fn long_lines() {
    within_the_limit(|| {
        let n = 100_000;
        let list = |one: &str| vec![one; n].join(", ");
        let code = format!(
            "{HEAD}  r1: t1\nb0:\n  \
             call f0, ({}) @ src0:9:1\n  \
             r0 = text_build [{}] @ src0:9:1\n  \
             r0 = new_object t14, {{{}}}\n  \
             r0 = new_map {{{}}}\n  \
             r0 = new_list ({})\n  \
             switch r1, [{}], b0\n",
            list("move r0"),
            list("k0"),
            list("r1"),
            list("r0: r1"),
            list("r0"),
            list("b0"),
        );
        go(&code);
    });
}

/// Constants that share their parts: each is a list of the one before it,
/// many times. The whole of the last one would never end.
#[test]
fn constants_that_share_their_parts() {
    within_the_limit(|| {
        let mut b = ImageBuilder::new([0; 32]);
        b.add_file("a.ryo");
        let (mut ty, value) = (TypeId::INT, ConstValue::Int(1));
        let mut part = b.add_constant(Constant::new(ty, value));
        let mut code = String::from("fn f0 \"it\" function src0:0:0 direct () -> ()\n");
        let n = 200;
        for i in 0..n {
            let elem = TyRef::of(ty);
            ty = b.add_type("list", Kind::List { elem });
            let value = ConstValue::List(vec![part; 1_000].into());
            part = b.add_constant(Constant::new(ty, value));
            writeln!(code, "  r{i}: ref {ty}").unwrap();
        }
        code += "b0:\n";
        (0..n).for_each(|i| writeln!(code, "  r{i} = const k{}", i + 1).unwrap());
        code += "  return ()\n";
        b.declare(Signature::direct([], []));
        for (id, f) in parse(&code, &b).unwrap() {
            b.define(id, f);
        }
        let image = b.finish().unwrap();
        let mut text = String::new();
        print(&mut text, &image).unwrap();
        assert!(text.lines().all(|l| l.chars().count() < 100), "{text}");
    });
}

/// Long names and a long text, plain to the end, that every line names in its
/// comment.
#[test]
fn many_lines_that_name_a_long_text() {
    within_the_limit(|| {
        let n = 50_000;
        let long = "é".repeat(500_000);
        let mut b = ImageBuilder::new([0; 32]);
        b.add_file("a.ryo");
        let ty = b.add_type(
            &*long,
            Kind::List {
                elem: TyRef::of(TypeId::INT),
            },
        );
        let value = ConstValue::Str(long.clone().into());
        b.add_constant(Constant::new(TypeId::STR, value));
        b.declare(Signature::direct([], []));
        let mut code = format!("fn f0 \"{long}\" function src0:0:0 direct () -> ()\n");
        code += "  r0: ref t4\n";
        (1..n).for_each(|r| writeln!(code, "  r{r}: own {ty}").unwrap());
        code += "b0:\n";
        code += &"  r0 = const k0\n  call f0, () @ src0:1:0\n".repeat(n);
        code += "  return ()\n";
        for (id, f) in parse(&code, &b).unwrap() {
            b.define(id, f);
        }
        let image = b.finish().unwrap();
        let mut text = String::new();
        print(&mut text, &image).unwrap();
        // The name is whole in the first line.
        let mut lines = text.lines().map(|l| l.chars().count());
        assert!(lines.next().unwrap() > long.chars().count());
        assert!(lines.all(|n| n < 100));
    });
}
