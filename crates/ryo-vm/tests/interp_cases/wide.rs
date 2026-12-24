//! Functions with many registers that stay full: more at each site than the
//! interpreter lists for a site on an average, so that what is given back at
//! the last ones is read from the maps of the image.

use std::fmt::Write;

use ryo_ir::lir::abi::SignalKind;
use ryo_ir::lir::ty::Kind;

use super::failures::BOOM;
use super::{Case, Kit};

pub fn cases() -> Vec<Case> {
    vec![wide(), nested()]
}

/// The texts that a handler keeps, and those that it does not. With the fewer
/// ones for Miri the last sites are not listed either.
const KEPT: usize = if cfg!(miri) { 14 } else { 24 };
const GIVEN_UP: usize = if cfg!(miri) { 26 } else { 40 };

/// Makes many texts, some of them where a handler takes over, and then waits,
/// and fails or not in a function that waits as well. Beside the texts a query,
/// a reader and an empty failure are full at that time.
fn wide() -> Case {
    let mut kit = Kit::new("wide");
    let row = kit.ty_ref("$pair");
    kit.ty("query", Kind::Query { row });
    kit.plan("all", 4, "", "$query", false);
    kit.code(BOOM);
    kit.code(
        "fn $slow function @8:0 suspending ($int borrow, $str borrow) -> ($int)
          r0: $int
          r1: ref $str
          r2: $int
        b0:
          signal_check deliver @8:1
          r2 = call $boom, (r0, r1) @8:2
          return (r2)",
    );

    let first = 8;
    let (texts, last) = (first..first + KEPT + GIVEN_UP, first + KEPT);
    let mut f = String::from(
        "fn $it function @1:0 suspending ($int borrow, $str borrow) -> ($str)
          r0: $int
          r1: ref $str
          r2: own $query
          r3: own reader($query)
          r4: own failure
          r5: own failure
          r6: $int
          r7: own $str",
    );
    let line = |f: &mut String, line: String| write!(f, "\n{line}").expect("a text");
    for r in texts.clone() {
        line(&mut f, format!("r{r}: own $str"));
    }
    line(&mut f, "h0: catch faults b1 r5".into());
    line(&mut f, "b0:".into());
    line(&mut f, "r4 = no_failure".into());
    line(&mut f, "r2 = run_plan $all, () @1:1".into());
    line(&mut f, "r3 = reader_open r2".into());
    for r in texts.clone() {
        let handler = if r < last { "" } else { " h0" };
        line(&mut f, format!("r{r} = text_build [r1] @2:{r}{handler}"));
    }
    line(&mut f, "signal_check deliver @3:1 h0".into());
    line(&mut f, "r6 = call_wait $slow, (r0, r1) @3:2 h0".into());
    line(&mut f, format!("r7 = text_build [r{first}, r6] @3:3"));
    for r in texts {
        line(&mut f, format!("release r{r}"));
    }
    line(&mut f, "release r4\nrelease r3\nrelease r2".into());
    line(&mut f, "return (r7)".into());
    line(&mut f, "b1:".into());
    line(&mut f, "release r5\nrelease r2".into());
    let parts: Vec<_> = (first..last).map(|r| format!("r{r}")).collect();
    line(
        &mut f,
        format!("r7 = text_build [{}] @4:1", parts.join(", ")),
    );
    for r in first..last {
        line(&mut f, format!("release r{r}"));
    }
    line(&mut f, "return (r7)".into());
    kit.code(&f);

    kit.object("a", "$oops", "$\"a\"");
    let kept = format!("$\"{}\"", "a".repeat(KEPT));
    let query = kit.answer("query $query");
    for (about, how, end) in [
        ("nothing fails", "$7", "$\"a7\""),
        ("an error is caught", "$0", &kept),
        ("a fault is caught", "$1", &kept),
        ("a signal is not", "$0", "signal cancel"),
    ] {
        let run = kit.run(about, &format!("{how}, $\"a\" => {end}"));
        run.given(|s| {
            s.plans.push(query.clone());
            s.readers.push(Vec::new());
        });
        if end.starts_with("signal") {
            // In the check of `boom`, the third one.
            run.given(|s| s.at_steps.push((2, SignalKind::Cancel)));
        }
    }
    kit.finish()
}

/// One handler inside of another: the inner one takes errors, and the outer
/// one faults and signals. Each keeps texts of its own and gives up the other
/// texts, and some are kept by neither.
fn nested() -> Case {
    let mut kit = Kit::new("wide, nested");
    kit.code(BOOM);
    let first = 7;
    let (inner, outer) = (first..first + KEPT, first + KEPT..first + 2 * KEPT);
    let texts = first..first + 2 * KEPT + GIVEN_UP;
    let mut f = String::from(
        "fn $it function @1:0 direct ($int borrow, $str borrow, $int borrow) -> ($str)
          r0: $int
          r1: ref $str
          r2: $int
          r3: own failure
          r4: own failure
          r5: $int
          r6: own $str",
    );
    let line = |f: &mut String, line: String| write!(f, "\n{line}").expect("a text");
    for r in texts.clone() {
        line(&mut f, format!("r{r}: own $str"));
    }
    line(&mut f, "h0: cleanup b3 r3".into());
    line(&mut f, "h1: catch b2 r4 outer h0".into());
    line(&mut f, "b0:".into());
    for r in texts.clone() {
        line(&mut f, format!("r{r} = text_build [r1] @2:{r}"));
    }
    line(&mut f, "r5 = call $boom, (r0, r1) @3:1 h1".into());
    // The same without the inner one.
    line(&mut f, "r5 = call $boom, (r2, r1) @3:2 h0".into());
    for r in texts {
        line(&mut f, format!("release r{r}"));
    }
    line(&mut f, "jump b1\nb1:".into());
    line(&mut f, "r6 = text_build [r5] @3:3\nreturn (r6)".into());
    let joined = |f: &mut String, regs: std::ops::Range<usize>, at: &str| {
        let parts: Vec<_> = regs.clone().map(|r| format!("r{r}")).collect();
        line(f, format!("r6 = text_build [{}] {at}", parts.join(", ")));
        for r in regs {
            line(f, format!("release r{r}"));
        }
    };
    f.push_str("\nb2:\nrelease r4");
    joined(&mut f, inner, "@4:1");
    f.push_str("\nreturn (r6)\nb3:");
    joined(&mut f, outer, "@5:1");
    f.push_str("\nrelease r6\nrethrow r3 @5:2");
    kit.code(&f);

    kit.object("a", "$oops", "$\"a\"");
    let kept = format!("$\"{}\"", "a".repeat(KEPT));
    for (about, how, then, end) in [
        ("nothing fails", "$7", "$8", "$\"8\""),
        ("an error for the inner one", "$0", "$8", &kept),
        ("a fault goes past it", "$1", "$8", "fault refinement 9:3"),
        ("a signal goes past it", "$7", "$8", "signal cancel"),
        ("an error for the outer one", "$7", "$0", "error $a 9:2"),
    ] {
        let run = kit.run(about, &format!("{how}, $\"a\", {then} => {end}"));
        if end.starts_with("signal") {
            run.given(|s| s.at_steps.push((0, SignalKind::Cancel)));
        }
    }
    kit.finish()
}
