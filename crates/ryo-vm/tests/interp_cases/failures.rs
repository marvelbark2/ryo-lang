//! Failures: each kind of handler table with an error, a fault and a signal,
//! registers kept and not, failures inside handlers, and the instructions
//! that look at a failure.

use ryo_ir::lir::abi::{FaultKind, SignalKind};
use ryo_ir::lir::examples::Fails;

use super::{Case, Draft, Kit};

pub fn cases() -> Vec<Case> {
    vec![
        no_handler(),
        catch(),
        catch_faults(),
        cleanup(),
        cleanup_in_catch(),
        catch_in_cleanup(),
        catch_in_catch(),
        handler_fails(),
        cleanup_of_cleanup(),
        faults(),
        looks(),
        nothing(),
        joins(),
    ]
}

/// `boom(how, text)`: fails with a signal if one comes in its one step, with
/// the error `oops(text)` for 0, with the fault `refinement` and the message
/// `text` for 1, and gives `how` back for any other number.
pub(super) const BOOM: &str = "
    fn $boom function @9:0 direct ($int borrow, $str borrow) -> ($int)
      r0: $int
      r1: ref $str
      r2: own $str
      r3: own $oops
    b0:
      signal_check deliver @9:1
      switch r0, [b1, b2], b3
    b1:
      r2 = retain r1
      r3 = new_object $oops, {r2}
      throw r3 @9:2
    b2:
      fault refinement, r1 @9:3
    b3:
      return (r0)";

fn kit(name: &str) -> Kit {
    let mut kit = Kit::new(name);
    kit.object("a", "$oops", "$\"a\"");
    kit.object("b", "$oops", "$\"b\"");
    kit.code(BOOM);
    kit
}

/// The next failure of `boom` in the run is a signal.
trait Signals {
    fn signal(&mut self, step: u64) -> &mut Draft;
}

impl Signals for Draft {
    fn signal(&mut self, step: u64) -> &mut Draft {
        self.given(|s| s.at_steps.push((step, SignalKind::Cancel)))
    }
}

/// A failure that no handler takes gives back what the frame has.
fn no_handler() -> Case {
    let mut kit = kit("no handler");
    kit.code(
        "fn $it function @1:0 direct ($int borrow, $str borrow, $strs move) -> ($int)
          r0: $int
          r1: ref $str
          r2: own $strs
          r3: own $str
          r4: own $strs
          r5: $int
        b0:
          r3 = retain r1
          r4 = new_list (r3)
          r3 = retain r1
          r5 = call $boom, (r0, r1) @2:3
          release r2
          release r3
          release r4
          return (r5)",
    );
    kit.list("ab", "$strs", "$\"a\", $\"b\"");
    kit.run("nothing fails", "$7, $\"a\", $ab => $7");
    kit.run("an error", "$0, $\"a\", $ab => error $a 9:2");
    kit.run("a fault", "$1, $\"a\", $ab => fault refinement 9:3");
    kit.run("a signal", "$0, $\"a\", $ab => signal cancel")
        .signal(0);
    kit.finish()
}

/// A catch without the pattern for faults takes errors only. The register
/// that its arm reads is kept, the other is given back.
fn catch() -> Case {
    let mut kit = kit("catch");
    kit.code(
        "fn $it function @1:0 direct ($int borrow, $str borrow) -> ($str)
          r0: $int
          r1: ref $str
          r2: own $str
          r3: own $strs
          r4: own $str
          r5: $int
          r6: own failure
          r7: ref(r6) $any_error
          r8: ref(r6) $oops
          r9: ref(r6) $str
          r10: own $str
          h0: catch b1 r6
        b0:
          r2 = text_build [r1, $\"!\"] @2:1
          r4 = retain r1
          r3 = new_list (r4)
          r5 = call $boom, (r0, r1) @2:3 h0
          release r3
          r10 = text_build [r2, r5] @2:9
          release r2
          return (r10)
        b1:
          r7 = failure_error r6 @3:1
          r8 = as_type r7, $oops @3:2
          r9 = field_get r8, .0
          r10 = text_build [$\"caught \", r9, $\" \", r2] @3:9
          release r6
          release r2
          return (r10)",
    );
    kit.run("nothing fails", "$7, $\"a\" => $\"a!7\"");
    kit.run("an error", "$0, $\"a\" => $\"caught a a!\"");
    kit.run("a fault", "$1, $\"a\" => fault refinement 9:3");
    kit.run("a signal", "$0, $\"a\" => signal cancel").signal(0);
    kit.finish()
}

/// One with it takes faults too, and nothing takes a signal.
fn catch_faults() -> Case {
    let mut kit = kit("catch faults");
    kit.code(
        "fn $it function @1:0 direct ($int borrow, $str borrow) -> ($str)
          r0: $int
          r1: ref $str
          r2: own $str
          r3: $int
          r4: own failure
          r5: own $str
          r6: own $str
          r7: own $str
          r8: $bool
          r9: $int
          r10: own $any_error
          h0: catch faults b1 r4
        b0:
          r2 = retain r1
          r3 = call $boom, (r0, r1) @2:3 h0
          release r2
          r7 = text_build [r3] @2:9
          return (r7)
        b1:
          r3 = failure_kind r4
          r9 = const $2
          r8 = eq r3, r9
          branch r8, b2, b3
        b2:
          r5 = fault_name r4 @3:1
          r6 = fault_message r4 @3:2
          release r4
          r7 = text_build [r3, $\" \", r5, $\" \", r6] @3:9
          release r5
          release r6
          return (r7)
        b3:
          r10 = failure_error move r4 @4:1
          r5 = error_name r10
          release r10
          r7 = text_build [r3, $\" \", r5] @4:9
          release r5
          return (r7)",
    );
    kit.run("nothing fails", "$7, $\"a\" => $\"7\"");
    kit.run("an error", "$0, $\"a\" => $\"1 oops\"");
    kit.run("a fault", "$1, $\"a\" => $\"2 refinement a\"");
    kit.run("a signal", "$0, $\"a\" => signal cancel").signal(0);
    kit.finish()
}

/// A cleanup runs whatever comes, and what fails in it is logged, unless a
/// signal comes after what is none.
fn cleanup() -> Case {
    let mut kit = kit("cleanup");
    kit.code(
        "fn $it function @1:0 direct ($int borrow, $int borrow) -> ($int)
          r0: $int
          r1: $int
          r2: $int
          r3: ref $str
          r4: ref $str
          r5: $int
          r6: own failure
          r7: own failure
          h0: cleanup b1 r6
          h1: cleanup b3 r7
        b0:
          r3 = const $\"a\"
          r5 = call $boom, (r0, r3) @2:3 h0
          r4 = const $\"b\"
          r2 = call $boom, (r1, r4) @2:9
          return (r5)
        b1:
          r4 = const $\"b\"
          r2 = call $boom, (r1, r4) @3:3 h1
          jump b2
        b2:
          rethrow r6 @2:3
        b3:
          r6 = join_failures r6, r7
          jump b2",
    );
    kit.run("nothing fails", "$7, $7 => $7");
    kit.run("only the cleanup fails", "$7, $0 => error $b 9:2");
    kit.run("an error", "$0, $7 => error $a 9:2");
    kit.run("a fault", "$1, $7 => fault refinement 9:3");
    kit.run("a signal", "$0, $7 => signal cancel").signal(0);
    let logged = [
        (
            "an error, then one",
            "$0, $0 => error $a 9:2",
            "error $b 9:2",
        ),
        (
            "an error, then a fault",
            "$0, $1 => error $a 9:2",
            "fault refinement 9:3",
        ),
        (
            "a fault, then an error",
            "$1, $0 => fault refinement 9:3",
            "error $b 9:2",
        ),
    ];
    for (about, what, log) in logged {
        let log = kit.fails(log).expect("a failure");
        kit.run(about, what).log(log);
    }
    let b = kit.fails("error $b 9:2").expect("a failure");
    kit.run("a signal, then an error", "$0, $0 => signal cancel")
        .signal(0)
        .log(b);
    let a = kit.fails("error $a 9:2").expect("a failure");
    kit.run("an error, then a signal", "$0, $0 => signal cancel")
        .signal(1)
        .log(a);
    kit.finish()
}

/// The cleanup counts in a register that the catch around it reads.
fn cleanup_in_catch() -> Case {
    let mut kit = kit("cleanup in catch");
    kit.code(
        "fn $it function @1:0 direct ($int borrow, $str borrow) -> ($str)
          r0: $int
          r1: ref $str
          r2: own $str
          r3: own $strs
          r4: $int
          r5: $int
          r6: own failure
          r7: own failure
          r8: own $str
          h0: catch faults b2 r6
          h1: cleanup b1 r7 outer h0
        b0:
          r4 = const $0
          r2 = retain r1
          r8 = retain r1
          r3 = new_list (r8)
          r5 = call $boom, (r0, r1) @2:3 h1
          release r3
          release r2
          r8 = text_build [r4, r5] @2:9
          return (r8)
        b1:
          r4 = const $1
          rethrow r7 @2:3 h0
        b2:
          r5 = failure_kind r6
          release r6
          r8 = text_build [r2, r4, r5] @3:9
          release r2
          return (r8)",
    );
    kit.run("nothing fails", "$7, $\"a\" => $\"07\"");
    kit.run("an error", "$0, $\"a\" => $\"a11\"");
    kit.run("a fault", "$1, $\"a\" => $\"a12\"");
    kit.run("a signal", "$0, $\"a\" => signal cancel").signal(0);
    kit.finish()
}

/// What the catch does not take goes on to the cleanup around it, which
/// logs: its own call fails.
fn catch_in_cleanup() -> Case {
    let mut kit = kit("catch in cleanup");
    kit.code(
        "fn $it function @1:0 direct ($int borrow) -> ($int)
          r0: $int
          r1: ref $str
          r2: ref $str
          r3: $int
          r4: own failure
          r5: own failure
          r6: own failure
          r7: $int
          r8: own $str
          h0: cleanup b2 r4
          h1: catch b1 r5 outer h0
          h2: cleanup b3 r6
        b0:
          r1 = const $\"a\"
          r8 = retain r1
          r3 = call $boom, (r0, r1) @2:3 h1
          release r8
          return (r3)
        b1:
          release r5
          release r8
          r3 = const $100
          return (r3)
        b2:
          r2 = const $\"b\"
          r7 = const $0
          r7 = call $boom, (r7, r2) @3:3 h2
          jump b4
        b3:
          r4 = join_failures r4, r6
          jump b4
        b4:
          rethrow r4 @2:3",
    );
    kit.run("nothing fails", "$7 => $7");
    kit.run("an error", "$0 => $100");
    let b = kit.fails("error $b 9:2").expect("a failure");
    kit.run("a fault", "$1 => fault refinement 9:3")
        .log(b.clone());
    kit.run("a signal", "$0 => signal cancel").signal(0).log(b);
    kit.finish()
}

/// The inner one takes errors, and the outer one faults.
fn catch_in_catch() -> Case {
    let mut kit = kit("catch in catch");
    kit.code(
        "fn $it function @1:0 direct ($int borrow) -> ($int)
          r0: $int
          r1: ref $str
          r2: $int
          r3: own failure
          r4: own failure
          h0: catch faults b1 r3
          h1: catch b2 r4 outer h0
        b0:
          r1 = const $\"a\"
          r2 = call $boom, (r0, r1) @2:3 h1
          return (r2)
        b1:
          release r3
          r2 = const $100
          return (r2)
        b2:
          release r4
          r2 = const $200
          return (r2)",
    );
    kit.run("nothing fails", "$7 => $7");
    kit.run("an error", "$0 => $200");
    kit.run("a fault", "$1 => $100");
    kit.run("a signal", "$0 => signal cancel").signal(0);
    kit.finish()
}

/// A failure in the arm of a catch goes to the handler around that catch,
/// and not to it again.
fn handler_fails() -> Case {
    let mut kit = kit("a handler fails");
    kit.code(
        "fn $it function @1:0 direct ($int borrow, $int borrow) -> ($int)
          r0: $int
          r1: $int
          r2: ref $str
          r3: $int
          r4: own failure
          r5: own failure
          r6: own $str
          h0: catch b1 r4
          h1: catch faults b2 r5 outer h0
        b0:
          r2 = const $\"a\"
          r3 = call $boom, (r0, r2) @2:3 h1
          return (r3)
        b1:
          release r4
          r3 = const $100
          return (r3)
        b2:
          r2 = const $\"b\"
          r6 = retain r2
          r3 = call $boom, (r1, r6) @3:3 h0
          release r5
          release r6
          return (r3)",
    );
    kit.run("nothing fails", "$7, $7 => $7");
    kit.run("an error, and the arm goes on", "$0, $7 => $7");
    kit.run("an error in the arm", "$1, $0 => $100");
    kit.run("a fault in the arm", "$0, $1 => fault refinement 9:3");
    kit.run("a signal in the arm", "$0, $0 => signal cancel")
        .signal(1);
    kit.finish()
}

/// Two cleanups, one around the other: the inner one runs first.
fn cleanup_of_cleanup() -> Case {
    let mut kit = kit("cleanup in cleanup");
    kit.code(
        "fn $it function @1:0 direct ($int borrow, $int borrow, $int borrow) -> ()
          r0: $int
          r1: $int
          r2: $int
          r3: ref $str
          r4: $int
          r5: own failure
          r6: own failure
          r7: own failure
          h0: cleanup b3 r5
          h1: cleanup b1 r6 outer h0
          h2: cleanup b2 r7 outer h0
          h3: cleanup b4 r7
        b0:
          r3 = const $\"a\"
          r4 = call $boom, (r0, r3) @2:3 h1
          return ()
        b1:
          r3 = const $\"b\"
          r4 = call $boom, (r1, r3) @3:3 h2
          rethrow r6 @2:3 h0
        b2:
          r6 = join_failures r6, r7
          rethrow r6 @2:3 h0
        b3:
          r3 = const $\"c\"
          r4 = call $boom, (r2, r3) @4:3 h3
          rethrow r5 @2:3
        b4:
          r5 = join_failures r5, r7
          rethrow r5 @2:3",
    );
    kit.object("c", "$oops", "$\"c\"");
    kit.run("nothing fails", "$7, $7, $7 =>");
    kit.run("the first fails", "$0, $7, $7 => error $a 9:2");
    let mut fails = |text| kit.fails(text).expect("a failure");
    let (b, c) = (fails("error $b 9:2"), fails("error $c 9:2"));
    let fault = fails("fault refinement 9:3");
    kit.run("all fail", "$0, $0, $0 => error $a 9:2")
        .log(b.clone())
        .log(c);
    kit.run("with faults", "$1, $0, $1 => fault refinement 9:3")
        .log(b)
        .log(fault);
    kit.finish()
}

/// `fault` with each kind and a message of the program.
fn faults() -> Case {
    let mut kit = Kit::new("fault");
    let n = FaultKind::ALL.len();
    let blocks: Vec<_> = (1..=n).map(|i| format!("b{i}")).collect();
    let mut code = format!(
        "fn $it function @1:0 direct ($int borrow) -> ()
          r0: $int
          r1: ref $str
        b0:
          r1 = const $\"a message\"
          switch r0, [{}], b{}\n",
        blocks.join(", "),
        n + 1
    );
    for (i, kind) in FaultKind::ALL.iter().enumerate() {
        code.push_str(&format!("b{}:\nfault {}, r1 @2:{i}\n", i + 1, kind.name()));
    }
    code.push_str(&format!("b{}:\nreturn ()", n + 1));
    kit.code(&code);
    for (i, kind) in FaultKind::ALL.iter().enumerate() {
        kit.run(kind.name(), &format!("${i} => fault {} 2:{i}", kind.name()));
    }
    kit.finish()
}

/// What looks at a failure of the wrong class ends with `internal`, and so
/// does what takes it.
fn looks() -> Case {
    let mut kit = kit("wrong looks");
    kit.code(
        "fn $it function @1:0 direct ($int borrow, $int borrow) -> ($int)
          r0: $int
          r1: $int
          r2: ref $str
          r3: $int
          r4: own failure
          r5: own $str
          r6: ref(r4) $any_error
          r7: own $any_error
          h0: catch faults b1 r4
        b0:
          r2 = const $\"a\"
          r3 = call $boom, (r0, r2) @2:3 h0
          return (r3)
        b1:
          switch r1, [b2, b3, b4], b5
        b2:
          r5 = fault_name r4 @3:1
          release r5
          jump b6
        b3:
          r5 = fault_message r4 @3:2
          release r5
          jump b6
        b4:
          r6 = failure_error r4 @3:3
          jump b6
        b5:
          r7 = failure_error move r4 @3:4
          release r7
          return (r1)
        b6:
          release r4
          return (r1)",
    );
    kit.run("the name of a fault", "$1, $0 => $0");
    kit.run("the name of an error", "$0, $0 => fault internal 3:1");
    kit.run("the message of a fault", "$1, $1 => $1");
    kit.run("the message of an error", "$0, $1 => fault internal 3:2");
    kit.run("the error of an error", "$0, $2 => $2");
    kit.run("the error of a fault", "$1, $2 => fault internal 3:3");
    kit.run("taking the error of an error", "$0, $3 => $3");
    kit.run(
        "taking the error of a fault",
        "$1, $3 => fault internal 3:4",
    );
    kit.finish()
}

/// `no_failure`: its kind is 0, and to go on failing with it is a fault.
fn nothing() -> Case {
    let mut kit = kit("no_failure");
    kit.code(
        "fn $it function @1:0 direct ($bool borrow) -> ($int)
          r0: $bool
          r1: own failure
          r2: $int
          r3: own $str
        b0:
          r1 = no_failure
          branch r0, b1, b2
        b1:
          rethrow r1 @2:3
        b2:
          r2 = failure_kind r1
          release r1
          return (r2)",
    );
    kit.run("its kind", "$false => $0");
    kit.run("to go on with it", "$true => fault internal 2:3");
    kit.finish()
}

/// `join_failures` where one or both are none.
fn joins() -> Case {
    let mut kit = kit("join_failures");
    kit.code(
        "fn $it function @1:0 direct ($int borrow, $int borrow) -> ($int)
          r0: $int
          r1: $int
          r2: ref $str
          r3: $int
          r4: own failure
          r5: own failure
          h0: catch faults b1 r4
          h1: catch faults b3 r5
        b0:
          r2 = const $\"a\"
          r3 = call $boom, (r0, r2) @2:3 h0
          r4 = no_failure
          jump b2
        b1:
          jump b2
        b2:
          r2 = const $\"b\"
          r3 = call $boom, (r1, r2) @3:3 h1
          r5 = no_failure
          jump b4
        b3:
          jump b4
        b4:
          r4 = join_failures r4, r5
          r3 = failure_kind r4
          switch r3, [b5], b6
        b5:
          release r4
          return (r3)
        b6:
          rethrow r4 @4:3",
    );
    kit.run("both are none", "$7, $7 => $0");
    kit.run("the later is none", "$0, $7 => error $a 9:2");
    kit.run("the earlier is none", "$7, $0 => error $b 9:2");
    let b: Fails = kit.fails("error $b 9:2").expect("a failure");
    kit.run("both are errors", "$0, $0 => error $a 9:2").log(b);
    kit.finish()
}
