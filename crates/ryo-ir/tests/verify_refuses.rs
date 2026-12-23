//! Malformed functions, each refused for its reason.
//!
//! Each is a function that the verifier accepts, changed in one place. Both
//! go by text into an image, through a file and back: so what is refused has
//! passed every other check, and only the verifier says no.

#[path = "text/world.rs"]
mod world;

use ryo_ir::lir::id::{BlockId, FuncId, HandlerId, Reg, TypeId};
use ryo_ir::lir::rules::Broken;
use ryo_ir::lir::table::TypeRule;
use ryo_ir::verify::{Reason, Refusal, verify};

/// A function that is right, and the change that makes it wrong.
struct Case {
    /// What is wrong.
    what: &'static str,
    /// The function `f5`.
    right: &'static str,
    /// What stands once in it, and what comes in its place.
    change: (&'static str, &'static str),
    place: Option<(BlockId, u32)>,
    reason: Expected,
}

/// The reason, but for a rule, whose error cannot be made here: that it is
/// compared field by field.
enum Expected {
    Reason(Reason),
    Rule(&'static str, Broken),
}

use Expected::{Reason as Is, Rule};

const fn at(b: u32, i: u32) -> Option<(BlockId, u32)> {
    Some((BlockId(b), i))
}

/// Gives the refusal of a changed function.
fn refusal(what: &str, right: &str, change: (&str, &str)) -> Refusal {
    verify(&world::image(right)).unwrap_or_else(|r| panic!("{what}: {r}\n{right}"));
    assert_eq!(right.matches(change.0).count(), 1, "{what}: {}", change.0);
    let wrong = right.replacen(change.0, change.1, 1);
    let image = world::image(&wrong);
    let refusal = verify(&image).expect_err(what);
    // The same image always gives the same refusal, and so does its text.
    assert_eq!(verify(&image), Err(refusal.clone()), "{what}");
    world::there_and_back(&image);
    refusal
}

fn check(cases: &[Case]) -> Vec<Reason> {
    let mut reasons = Vec::new();
    for c in cases {
        let r = refusal(c.what, c.right, c.change);
        assert_eq!((r.func, &*r.name), (FuncId(5), "it"), "{}", c.what);
        assert_eq!(r.place, c.place, "{}: {r}", c.what);
        match (&r.reason, &c.reason) {
            (Reason::Rule(e), Rule(operand, broken)) => {
                assert_eq!((e.operand, e.broken), (*operand, *broken), "{}", c.what);
            }
            (given, Is(expected)) => assert_eq!(given, expected, "{}", c.what),
            (given, Rule(..)) => panic!("{}: {given:?}", c.what),
        }
        // What is said names the function and the place.
        let said = r.to_string();
        assert!(said.starts_with("function f5 `it`"), "{said}");
        assert_eq!(said.contains("instruction"), c.place.is_some(), "{said}");
        reasons.push(r.reason);
    }
    reasons
}

const R0: Reg = Reg(0);
const R1: Reg = Reg(1);
const R2: Reg = Reg(2);
const R3: Reg = Reg(3);
const R4: Reg = Reg(4);
const H0: HandlerId = HandlerId(0);
const H1: HandlerId = HandlerId(1);

/// It makes a text and measures it.
const PLAIN: &str = r#"
fn f5 "it" function src0:9:0 direct (t4 borrow) -> (t1)
  r0: ref t4
  r1: own t4
  r2: ref(r1) t4
  r3: t1
b0:
  r1 = retain r0
  r2 = copy r1
  r3 = len r1
  release r1
  return (r3)
"#;

/// It owns two pairs and reads a field of one.
const FIELD: &str = r#"
fn f5 "it" function src0:9:0 direct (t14 move, t14 move) -> (t1)
  r0: own t14
  r1: own t14
  r2: ref(r1) t4
  r3: t1
  r4: own t4
  r5: t0
b0:
  r5 = field_present r1, .2
  r2 = field_get r1, .0
  r3 = len r2
  r4 = retain r2
  release r1
  release r0
  release r4
  return (r3)
"#;

/// It gives a text away, waits, and gives two at once.
const GIVEN: &str = r#"
fn f5 "it" function src0:9:0 suspending (t4 borrow) -> ()
  r0: ref t4
  r1: own t4
  r2: own t4
  r3: own t4
  r4: ref(r1) t4
b0:
  r1 = retain r0
  call f1, (move r1) @ src0:9:1
  call_wait f3, () @ src0:9:2 live (r0)
  r1 = retain r0
  r2 = retain r0
  call f4, (move r1, move r2) @ src0:9:3
  r1 = retain r0
  r4 = const k0
  r3 = concat move r1, r0 @ src0:9:4
  release r3
  return ()
"#;

/// A moved parameter, and a borrowed one.
const PASSED: &str = r#"
fn f5 "it" function src0:9:0 direct (t4 move, t4 borrow) -> (t1)
  r0: own t4
  r1: ref t4
  r2: t1
b0:
  release r0
  r2 = len r1
  return (r2)
"#;

/// A call that fails into a cleanup.
const CLEANUP: &str = r#"
fn f5 "it" function src0:9:0 direct (t4 borrow) -> (t1)
  r0: ref t4
  r1: own t4
  r2: t1
  r3: own failure
  h0: cleanup b1 r3 keeps (r1)
b0:
  r1 = retain r0
  r2 = call f0, (r1) @ src0:9:1 h0 owned (r1)
  release r1
  return (r2)
b1:
  release r1
  rethrow r3 @ src0:9:2
"#;

/// One handler in the other: the inner one fails into the outer one.
const NESTED: &str = r#"
fn f5 "it" function src0:9:0 direct (t4 borrow) -> (t1)
  r0: ref t4
  r1: t1
  r2: own failure
  r3: own failure
  h0: cleanup b1 r2
  h1: catch b2 r3 outer h0
b0:
  r1 = call f0, (r0) @ src0:9:1 h1
  return (r1)
b1:
  rethrow r2 @ src0:9:2
b2:
  release r3
  r1 = call f0, (r0) @ src0:9:3 h0
  return (r1)
"#;

/// A loop: through its body as long as the number is less than another.
const LOOP: &str = r#"
fn f5 "it" function src0:9:0 direct (t1 borrow) -> (t1)
  r0: t1
  r1: t1
  r2: t0
b0:
  r1 = const k1
  jump b1
b1:
  r2 = lt r1, r0
  branch r2, b2, b3
b2:
  signal_check deliver @ src0:9:1
  r1 = int_add r1, r0 @ src0:9:2
  jump b1
b3:
  return (r1)
"#;

/// A call is tried again when it fails.
const RETRY: &str = r#"
fn f5 "it" function src0:9:0 direct (t4 borrow) -> (t1)
  r0: ref t4
  r1: t1
  r2: own failure
  h0: catch b2 r2
b0:
  jump b1
b1:
  signal_check deliver @ src0:9:1
  r1 = call f0, (r0) @ src0:9:2 h0
  return (r1)
b2:
  release r2
  jump b1
"#;

/// A choice of three.
const SWITCH: &str = r#"
fn f5 "it" function src0:9:0 direct (t1 borrow, t4 borrow) -> (t1)
  r0: t1
  r1: ref t4
  r2: own failure
  r3: t1
  h0: catch b1 r2
b0:
  switch r0, [b2, b3], b3
b1:
  release r2
  return (r0)
b2:
  r3 = call f0, (r1) @ src0:9:1 h0
  return (r3)
b3:
  return (r0)
"#;

/// Work that is taken back when it fails.
const SAVEPOINT: &str = r#"
fn f5 "it" function src0:9:0 suspending (t4 borrow) -> (t1)
  r0: ref t4
  r1: t1
  r2: mark
  r3: own failure
  r4: own failure
  h0: catch b1 r3
  h1: cleanup b2 r4
b0:
  r2 = savepoint @ src0:9:1 live (r0)
  r1 = call f0, (r0) @ src0:9:2 h0
  release_savepoint r2 @ src0:9:3 live (r1)
  return (r1)
b1:
  rollback r2, r3 @ src0:9:4 owned (r3) live (r0, r3)
  release r3
  r1 = call f0, (r0) @ src0:9:5 h1
  return (r1)
b2:
  rethrow r4 @ src0:9:6
"#;

/// A way over one of two blocks.
const DIAMOND: &str = r#"
fn f5 "it" function src0:9:0 direct (t0 borrow, t4 borrow) -> (t1)
  r0: t0
  r1: ref t4
  r2: own t4
  r3: t1
b0:
  r2 = retain r1
  branch r0, b1, b2
b1:
  r3 = len r2
  release r2
  jump b3
b2:
  r3 = const k1
  release r2
  jump b3
b3:
  return (r3)
"#;

/// A walk through a list and one through a map, each with something that is
/// moved and made again.
const WALK: &str = r#"
fn f5 "it" function src0:9:0 direct (t13 borrow, t15 borrow) -> (t1)
  r0: ref t13
  r1: ref t15
  r2: t1
  r3: ref t4
  r4: ref t4
  r5: ref t4
  r6: cursor
  r7: t1
  r8: own t4
  r9: ref t4
b0:
  r2 = const k1
  r7 = const k1
  r9 = const k0
  r8 = retain r9
  jump b1
b1:
  r3 = list_next r0, r2, b2, b3
b2:
  signal_check deliver @ src0:9:1 owned (r8)
  r7 = len r3
  call f1, (move r8) @ src0:9:2
  r8 = retain r3
  jump b1
b3:
  release r8
  r6 = map_start r1
  jump b4
b4:
  r4, r5 = map_next r1, r6, b5, b6
b5:
  signal_check deliver @ src0:9:3
  r7 = len r5
  jump b4
b6:
  return (r7)
"#;

/// A list that grows, of which an element is read before.
const GROWS: &str = r#"
fn f5 "it" function src0:9:0 direct (t13 move, t1 borrow) -> (t1)
  r0: own t13
  r1: t1
  r2: ref(r0) t4
  r3: own t4
  r4: t1
  r5: ref t4
b0:
  r5 = const k0
  r3 = retain r5
  r2 = list_get r0, r1, proved=false @ src0:9:1 owned (r0, r3)
  r4 = len r2
  list_append r0, r3 @ src0:9:2 owned (r0)
  release r0
  return (r4)
"#;

/// A failure after which a text is gone, and is made anew.
const ANEW: &str = r#"
fn f5 "it" function src0:9:0 direct (t4 borrow) -> (t1)
  r0: ref t4
  r1: own t4
  r2: ref(r1) t4
  r3: t1
  r4: own failure
  h0: catch faults b1 r4
b0:
  r1 = retain r0
  r2 = copy r1
  r3 = const k1
  r3 = call f0, (r2) @ src0:9:1 h0 owned (r1)
  release r1
  return (r3)
b1:
  release r4
  r3 = len r0
  r1 = retain r0
  r3 = len r1
  release r1
  return (r3)
"#;

/// Two waits with a handler each, and registers that are read on one way.
const WAITS: &str = r#"
fn f5 "it" function src0:9:0 suspending (t4 borrow) -> (t1)
  r0: ref t4
  r1: t1
  r2: t1
  r3: t1
  r4: t1
  r5: own failure
  r6: own failure
  h0: catch faults b1 r5
  h1: catch faults b2 r6
b0:
  r1 = const k1
  r2 = const k1
  r3 = const k1
  r4 = const k1
  call_wait f3, () @ src0:9:1 h0 live (r0, r1, r2, r3)
  r4 = call f0, (r0) @ src0:9:2 h1
  return (r1)
b1:
  release r5
  return (r2)
b2:
  release r6
  return (r3)
"#;

/// It holds a text while it calls, and gives another away.
const HOLDS: &str = r#"
fn f5 "it" function src0:9:0 direct (t4 borrow) -> (t1)
  r0: ref t4
  r1: own t4
  r2: own t4
  r3: t1
  r4: own failure
  h0: cleanup b1 r4 keeps (r1)
b0:
  r3 = call f0, (r0) @ src0:9:1
  r1 = retain r0
  r2 = retain r0
  call f1, (move r2) @ src0:9:2 h0 owned (r1)
  release r1
  return (r3)
b1:
  rethrow r4 @ src0:9:3 owned (r1)
"#;

/// A text with 70 registers that borrow from it.
fn lent() -> &'static str {
    let mut text = String::from("fn f5 \"it\" function src0:9:0 direct (t4 move) -> (t1)\n");
    text += "  r0: own t4\n  r1: t1\n";
    for r in 2..72 {
        text += &format!("  r{r}: ref(r0) t4\n");
    }
    text += "b0:\n";
    for r in 2..72 {
        text += &format!("  r{r} = copy r0\n");
    }
    text += "  r1 = len r69\n  release r0\n  return (r1)\n";
    Box::leak(text.into())
}

const fn case(
    what: &'static str,
    right: &'static str,
    change: (&'static str, &'static str),
    place: Option<(BlockId, u32)>,
    reason: Expected,
) -> Case {
    Case {
        what,
        right,
        change,
        place,
        reason,
    }
}

fn declarations() -> Vec<Case> {
    vec![
        case(
            "a counted value in a plain register",
            PLAIN,
            ("r1: own t4", "r1: t4"),
            None,
            Is(Reason::Register(R1, Broken::NotOwned(R1))),
        ),
        case(
            "a plain value in an owned register",
            PLAIN,
            ("r3: t1", "r3: own t1"),
            None,
            Is(Reason::Register(R3, Broken::NoCount(R3))),
        ),
        case(
            "an owner that does not own",
            PLAIN,
            ("ref(r1)", "ref(r0)"),
            None,
            Is(Reason::Register(R2, Broken::Owner { reg: R2, from: R0 })),
        ),
        case(
            "a moved parameter in a borrowed register",
            PASSED,
            ("r0: own t4", "r0: ref t4"),
            None,
            Is(Reason::Param(R0)),
        ),
        case(
            "a borrowed parameter in an owned register",
            PASSED,
            ("r1: ref t4", "r1: own t4"),
            None,
            Is(Reason::Param(R1)),
        ),
    ]
}

fn blocks_and_handlers() -> Vec<Case> {
    vec![
        case(
            "a failure in a register for a text",
            CLEANUP,
            ("cleanup b1 r3", "cleanup b1 r1"),
            None,
            Is(Reason::FailureRegister(H0)),
        ),
        case(
            "a handler that begins at the first block",
            NESTED,
            ("cleanup b1 r2", "cleanup b0 r2"),
            None,
            Is(Reason::SharedEntry(H0)),
        ),
        case(
            "two handlers that begin at one block",
            NESTED,
            ("catch b2 r3", "catch b1 r3"),
            None,
            Is(Reason::SharedEntry(H1)),
        ),
        case(
            "a jump to the first block",
            RETRY,
            ("jump b1\nb1:", "jump b0\nb1:"),
            at(0, 0),
            Is(Reason::ToStart),
        ),
        case(
            "a jump to the entry of a handler",
            RETRY,
            ("jump b1\nb1:", "jump b2\nb1:"),
            at(0, 0),
            Is(Reason::IntoHandler(BlockId(2))),
        ),
        case(
            "one target of a switch",
            SWITCH,
            ("[b2, b3]", "[b2, b1]"),
            at(0, 0),
            Is(Reason::IntoHandler(BlockId(1))),
        ),
        case(
            "two blocks that go only to each other",
            LOOP,
            (
                "  return (r1)\n",
                "  return (r1)\nb4:\n  signal_check hold @ src0:9:7\n  jump b5\nb5:\n  jump b4\n",
            ),
            None,
            Is(Reason::Unreached(BlockId(4))),
        ),
        case(
            "a handler into which nothing fails",
            CLEANUP,
            (" h0 owned", " owned"),
            None,
            Is(Reason::Unreached(BlockId(1))),
        ),
        case(
            "a loop without a check",
            LOOP,
            ("  signal_check deliver @ src0:9:1\n", ""),
            None,
            Is(Reason::NoCheck(BlockId(1))),
        ),
        case(
            "a loop through a handler without a check",
            RETRY,
            ("  signal_check deliver @ src0:9:1\n", ""),
            None,
            Is(Reason::NoCheck(BlockId(1))),
        ),
        case(
            "a check behind the site that fails back",
            RETRY,
            (
                "signal_check deliver @ src0:9:1\n  r1 = call f0, (r0) @ src0:9:2 h0\n",
                "r1 = call f0, (r0) @ src0:9:2 h0\n  signal_check deliver @ src0:9:1\n",
            ),
            None,
            Is(Reason::NoCheck(BlockId(1))),
        ),
    ]
}

fn instructions() -> Vec<Case> {
    vec![
        case(
            "a field that is not there",
            FIELD,
            ("field_present r1, .2", "field_present r1, .3"),
            at(0, 0),
            Rule("field", Broken::Missing),
        ),
        case(
            "the length of a number",
            PLAIN,
            ("len r1", "len r3"),
            at(0, 2),
            Rule("value", Broken::Type(TypeRule::Sized)),
        ),
        case(
            "a direct call of a function that waits",
            GIVEN,
            (
                "call_wait f3, () @ src0:9:2 live (r0)",
                "call f3, () @ src0:9:2",
            ),
            at(0, 2),
            Rule("func", Broken::Type(TypeRule::DirectFunction)),
        ),
        case(
            "a way that hangs on a number",
            LOOP,
            ("branch r2", "branch r1"),
            at(1, 1),
            Rule("cond", Broken::Type(TypeRule::Is(TypeId::BOOL))),
        ),
        case(
            "a call with too few arguments",
            CLEANUP,
            ("call f0, (r1)", "call f0, ()"),
            at(0, 1),
            Rule(
                "args",
                Broken::Count {
                    expected: 1,
                    given: 0,
                },
            ),
        ),
        case(
            "a count for a register that borrows",
            PLAIN,
            ("r1 = retain r0", "r2 = retain r0"),
            at(0, 0),
            Rule("dst", Broken::NotOwned(R2)),
        ),
        case(
            "a borrowed reference for a register that owns",
            FIELD,
            ("r2 = field_get", "r4 = field_get"),
            at(0, 1),
            Rule("dst", Broken::NotBorrowed(R4)),
        ),
        case(
            "a part of another value than the owner's",
            FIELD,
            ("field_get r1", "field_get r0"),
            at(0, 1),
            Rule("dst", Broken::Owner { reg: R2, from: R0 }),
        ),
        case(
            "a move out of a register that borrows",
            GIVEN,
            ("f1, (move r1)", "f1, (move r0)"),
            at(0, 1),
            Rule("args", Broken::NoCount(R0)),
        ),
        case(
            "an argument that is read where the function takes it",
            GIVEN,
            ("f1, (move r1)", "f1, (r1)"),
            at(0, 1),
            Rule("args", Broken::Pass(R1)),
        ),
        case(
            "a call that waits in a direct function",
            GIVEN,
            ("suspending", "direct"),
            at(0, 2),
            Is(Reason::WaitInDirect),
        ),
        case(
            "a wait that calls nothing in a direct function",
            SAVEPOINT,
            ("suspending", "direct"),
            at(0, 0),
            Is(Reason::WaitInDirect),
        ),
        case(
            "a rollback after another instruction",
            SAVEPOINT,
            ("  rollback", "  r1 = const k1\n  rollback"),
            at(1, 1),
            Is(Reason::Rollback),
        ),
        case(
            "a rollback in a cleanup",
            SAVEPOINT,
            ("catch b1", "cleanup b1"),
            at(1, 0),
            Is(Reason::Rollback),
        ),
        case(
            "a rollback for another failure",
            SAVEPOINT,
            ("rollback r2, r3", "rollback r2, r4"),
            at(1, 0),
            Is(Reason::Rollback),
        ),
    ]
}

fn flow() -> Vec<Case> {
    let borrowed = |owner, by| Is(Reason::Borrowed { owner, by });
    vec![
        case(
            "a register that is written on no way",
            FIELD,
            ("  r2 = field_get r1, .0\n", ""),
            at(0, 1),
            Is(Reason::Empty(R2)),
        ),
        case(
            "a register that is written on one of two ways",
            DIAMOND,
            ("  r3 = const k1\n", ""),
            at(3, 0),
            Is(Reason::Empty(R3)),
        ),
        case(
            "the element of a list, after the loop",
            WALK,
            (
                "  r6 = map_start r1\n",
                "  r7 = len r3\n  r6 = map_start r1\n",
            ),
            at(3, 1),
            Is(Reason::Empty(R3)),
        ),
        case(
            "the result of the call that failed",
            RETRY,
            ("  release r2\n  jump b1\n", "  release r2\n  return (r1)\n"),
            at(2, 1),
            Is(Reason::Empty(R1)),
        ),
        case(
            "an owned register that the handler does not keep",
            CLEANUP,
            (" keeps (r1)", ""),
            at(1, 0),
            Is(Reason::Empty(R1)),
        ),
        case(
            "a full register that is written again",
            PLAIN,
            ("  r3 = len r1\n", "  r3 = len r1\n  r1 = retain r0\n"),
            at(0, 3),
            Is(Reason::Full(R1)),
        ),
        case(
            "a moved parameter that is written",
            PASSED,
            ("b0:\n", "b0:\n  r0 = retain r1\n"),
            at(0, 0),
            Is(Reason::Full(R0)),
        ),
        case(
            "one register for the key and the value",
            WALK,
            ("r4, r5 = map_next", "r5, r5 = map_next"),
            at(4, 0),
            Is(Reason::Twice(Reg(5))),
        ),
        case(
            "a text that is moved and read at once",
            GIVEN,
            ("concat move r1, r0", "concat move r1, r1"),
            at(0, 8),
            Is(Reason::MovedAndRead(R1)),
        ),
        case(
            "a text that is moved twice",
            GIVEN,
            ("(move r1, move r2)", "(move r1, move r1)"),
            at(0, 5),
            Is(Reason::MovedAndRead(R1)),
        ),
        case(
            "a register that borrows before its owner is full",
            GIVEN,
            (
                "r1 = retain r0\n  r4 = const k0\n",
                "r4 = const k0\n  r1 = retain r0\n",
            ),
            at(0, 6),
            Is(Reason::NoOwner { owner: R1, by: R4 }),
        ),
        case(
            "a field after its object was released",
            FIELD,
            (
                "r4 = retain r2\n  release r1\n",
                "release r1\n  r4 = retain r2\n",
            ),
            at(0, 4),
            borrowed(R1, R2),
        ),
        case(
            "an element after its list has grown",
            GROWS,
            (
                "r4 = len r2\n  list_append r0, r3 @ src0:9:2 owned (r0)\n",
                "list_append r0, r3 @ src0:9:2 owned (r0)\n  r4 = len r2\n",
            ),
            at(0, 4),
            borrowed(R0, R2),
        ),
        case(
            "what the unwinding has released",
            ANEW,
            ("  r3 = len r0\n", "  r3 = len r2\n"),
            at(1, 1),
            borrowed(R1, R2),
        ),
        case(
            "what the unwinding has released, after its owner is full again",
            ANEW,
            ("  r3 = len r1\n", "  r3 = len r2\n"),
            at(1, 3),
            borrowed(R1, R2),
        ),
        case(
            "a part of what the same instruction moves",
            GIVEN,
            ("concat move r1, r0", "concat move r1, r4"),
            at(0, 8),
            borrowed(R1, R4),
        ),
        case(
            "one of many that borrow from what is released",
            lent(),
            (
                "r1 = len r69\n  release r0\n",
                "release r0\n  r1 = len r69\n",
            ),
            at(0, 71),
            borrowed(R0, Reg(69)),
        ),
        case(
            "a text that nobody releases",
            PLAIN,
            ("  release r1\n", ""),
            at(0, 3),
            Is(Reason::LostCount(R1)),
        ),
        case(
            "a text that is released on one of two ways",
            DIAMOND,
            ("  r3 = const k1\n  release r2\n", "  r3 = const k1\n"),
            at(1, 2),
            Is(Reason::EdgesDisagree {
                block: BlockId(3),
                reg: R2,
            }),
        ),
        case(
            "a text that the next round does not find",
            WALK,
            ("  r8 = retain r3\n", ""),
            at(2, 3),
            Is(Reason::EdgesDisagree {
                block: BlockId(1),
                reg: Reg(8),
            }),
        ),
    ]
}

fn maps() -> Vec<Case> {
    let owned = |reg, missing| Is(Reason::OwnedMap { reg, missing });
    let live = |reg, missing| Is(Reason::LiveMap { reg, missing });
    let read_later = "live (r0, r1, r2, r3)";
    vec![
        case(
            "a handler that keeps what is not there yet",
            HOLDS,
            ("@ src0:9:1\n", "@ src0:9:1 h0\n"),
            at(0, 0),
            Is(Reason::EmptyInHandler {
                handler: H0,
                reg: R1,
            }),
        ),
        case(
            "a handler that keeps its own failure",
            CLEANUP,
            ("keeps (r1)", "keeps (r1, r3)"),
            None,
            Is(Reason::FailureKept(H0)),
        ),
        case(
            "a map without what is full",
            CLEANUP,
            (" h0 owned (r1)", " h0"),
            at(0, 1),
            owned(R1, true),
        ),
        case(
            "a map with what is empty",
            HOLDS,
            ("@ src0:9:1\n", "@ src0:9:1 owned (r1)\n"),
            at(0, 0),
            owned(R1, false),
        ),
        case(
            "a map with what the call takes",
            HOLDS,
            ("h0 owned (r1)", "h0 owned (r1, r2)"),
            at(0, 3),
            owned(R2, false),
        ),
        case(
            "a map without what is read next",
            WAITS,
            (read_later, "live (r0, r2, r3)"),
            at(0, 4),
            live(R1, true),
        ),
        case(
            "a map without what the handler of the site reads",
            WAITS,
            (read_later, "live (r0, r1, r3)"),
            at(0, 4),
            live(R2, true),
        ),
        case(
            "a map without what the handler of a later site reads",
            WAITS,
            (read_later, "live (r0, r1, r2)"),
            at(0, 4),
            live(R3, true),
        ),
        case(
            "a map with what nothing reads",
            WAITS,
            (read_later, "live (r0, r1, r2, r3, r4)"),
            at(0, 4),
            live(R4, false),
        ),
    ]
}

#[test]
fn each_malformed_function_is_refused_for_its_reason() {
    let mut reasons = Vec::new();
    for cases in [
        declarations(),
        blocks_and_handlers(),
        instructions(),
        flow(),
        maps(),
    ] {
        reasons.extend(check(&cases));
    }
    assert_eq!(reasons.len(), 60);

    // How many there are of each. A new reason does not compile here.
    let mut counts = [0; 24];
    for r in &reasons {
        let i = match r {
            Reason::Register(..) => 0,
            Reason::Param(_) => 1,
            Reason::FailureRegister(_) => 2,
            Reason::SharedEntry(_) => 3,
            Reason::ToStart => 4,
            Reason::IntoHandler(_) => 5,
            Reason::Unreached(_) => 6,
            Reason::NoCheck(_) => 7,
            Reason::Rule(_) => 8,
            Reason::WaitInDirect => 9,
            Reason::Rollback => 10,
            Reason::Empty(_) => 11,
            Reason::Full(_) => 12,
            Reason::Twice(_) => 13,
            Reason::MovedAndRead(_) => 14,
            Reason::NoOwner { .. } => 15,
            Reason::Borrowed { .. } => 16,
            Reason::LostCount(_) => 17,
            Reason::EdgesDisagree { .. } => 18,
            Reason::EmptyInHandler { .. } => 19,
            Reason::FailureKept(_) => 20,
            Reason::OwnedMap { .. } => 21,
            Reason::LiveMap { .. } => 22,
        };
        counts[i] += 1;
    }
    let expected = [
        3, 2, 1, 2, 1, 2, 2, 3, 10, 2, 3, 5, 2, 1, 2, 1, 6, 1, 2, 1, 1, 3, 4, 0,
    ];
    assert_eq!(counts, expected);
}

/// Each case of [`Broken`] that a rule can give is among them.
#[test]
fn each_way_to_break_a_rule_is_shown() {
    let broken = instructions().into_iter().filter_map(|c| match c.reason {
        Rule(_, broken) => Some(std::mem::discriminant(&broken)),
        Is(_) => None,
    });
    let broken: std::collections::HashSet<_> = broken.collect();
    assert_eq!(broken.len(), 8);
}

/// A site that writes a register which was full, with a handler for its
/// errors inside one for all that fails.
const INSIDE: &str = r#"
fn f5 "it" function src0:9:0 direct (t4 borrow, t1 borrow) -> (t1)
  r0: ref t4
  r1: t1
  r2: t1
  r3: t1
  r4: own t4
  r5: own failure
  r6: own failure
  h0: cleanup b2 r5 keeps (r4)
  h1: catch b1 r6 outer h0
b0:
  r2 = const k1
  r3 = const k1
  r4 = retain r0
  r3 = call f0, (r4) @ src0:9:1 h1 owned (r4)
  release r4
  return (r3)
b1:
  release r6
  return (r2)
b2:
  release r4
  r1 = copy r2
  rethrow r5 @ src0:9:2
"#;

/// It goes round through the cleanup of its own check.
const ROUND: &str = r#"
fn f5 "it" function src0:9:0 direct (t4 borrow) -> (t1)
  r0: ref t4
  r1: t1
  r2: own failure
  h0: cleanup b2 r2
b0:
  jump b1
b1:
  signal_check hold @ src0:9:1 h0
  r1 = call f0, (r0) @ src0:9:2
  return (r1)
b2:
  release r2
  jump b1
"#;

/// Both ways of a list's end go to one block.
const EITHER: &str = r#"
fn f5 "it" function src0:9:0 direct (t13 borrow) -> (t1)
  r0: ref t13
  r1: t1
  r2: t1
  r3: ref t4
b0:
  r2 = const k1
  r1 = const k1
  r3 = list_next r0, r1, b1, b2
b1:
  r2 = len r3
  jump b2
b2:
  return (r2)
"#;

/// What it borrows is lost on one of two ways and borrowed again behind them.
const LOST: &str = r#"
fn f5 "it" function src0:9:0 direct (t13 move, t1 borrow, t4 borrow) -> (t1)
  r0: own t13
  r1: t1
  r2: ref t4
  r3: ref(r0) t4
  r4: own t4
  r5: t0
b0:
  r3 = list_get r0, r1, proved=false @ src0:9:1 owned (r0)
  r5 = le r1, r1
  branch r5, b1, b2
b1:
  r4 = retain r2
  list_append r0, r4 @ src0:9:2 owned (r0)
  jump b2
b2:
  r3 = list_get r0, r1, proved=false @ src0:9:3 owned (r0)
  r1 = len r3
  release r0
  return (r1)
"#;

/// Two calls fail into one handler, which reads what is borrowed anew
/// between them.
const TWICE: &str = r#"
fn f5 "it" function src0:9:0 direct (t13 move, t1 borrow, t4 borrow) -> (t1)
  r0: own t13
  r1: t1
  r2: ref t4
  r3: ref(r0) t4
  r4: own t4
  r5: t1
  r6: own failure
  h0: catch faults b1 r6 keeps (r0)
b0:
  r3 = list_get r0, r1, proved=false @ src0:9:1 owned (r0)
  r5 = call f0, (r2) @ src0:9:2 h0 owned (r0)
  r4 = retain r2
  list_append r0, r4 @ src0:9:3 owned (r0)
  r3 = list_get r0, r1, proved=false @ src0:9:4 owned (r0)
  r5 = call f0, (r2) @ src0:9:5 h0 owned (r0)
  release r0
  return (r5)
b1:
  release r6
  r5 = len r3
  release r0
  return (r5)
"#;

/// Two handlers that keep one text and read what is borrowed from it.
const TWO: &str = r#"
fn f5 "it" function src0:9:0 direct (t4 borrow) -> (t1)
  r0: ref t4
  r1: own t4
  r2: ref(r1) t4
  r3: t1
  r4: own failure
  r5: own failure
  h0: catch faults b1 r4 keeps (r1)
  h1: catch faults b2 r5 keeps (r1)
b0:
  r1 = retain r0
  r2 = copy r1
  r3 = call f0, (r0) @ src0:9:1 h0 owned (r1)
  r3 = call f0, (r0) @ src0:9:2 h1 owned (r1)
  release r1
  return (r3)
b1:
  release r4
  r3 = len r2
  release r1
  return (r3)
b2:
  release r5
  r3 = len r2
  release r1
  return (r3)
"#;

/// It has a moved parameter and does nothing with it.
const DROPS: &str = r#"
fn f5 "it" function src0:9:0 direct (t4 move) -> ()
  r0: own t4
b0:
  release r0
  return ()
"#;

/// Its wait holds a text, what is borrowed from it, and a number.
const OF_TWO: &str = r#"
fn f5 "it" function src0:9:0 suspending (t4 borrow) -> (t1)
  r0: ref t4
  r1: own t4
  r2: ref(r1) t4
  r3: t1
  r4: t1
b0:
  r1 = retain r0
  r2 = copy r1
  r3 = const k1
  signal_check hold @ src0:9:1 owned (r1) live (r1, r2, r3)
  r4 = len r2
  release r1
  return (r3)
"#;

/// Its waits write what was full, and release or leave what they hold.
const LATER: &str = r#"
fn f5 "it" function src0:9:0 suspending (t4 borrow, t1 borrow) -> (t1)
  r0: ref t4
  r1: t1
  r2: own t4
  r3: own t4
  r4: t1
  r5: own failure
  h0: catch faults b1 r5
b0:
  r4 = const k1
  r2 = retain r0
  r3 = retain r0
  signal_check deliver @ src0:9:1 owned (r2, r3) live (r0, r1, r2)
  r4 = call f0, (r0) @ src0:9:2 h0 owned (r2, r3)
  signal_check deliver @ src0:9:3 owned (r2, r3) live (r0, r2)
  release r2
  fault internal, r0 @ src0:9:4 owned (r3)
b1:
  release r5
  return (r1)
"#;

/// Beside the 60: what else is said of the flow and of the maps, each
/// sentence by a function that breaks it alone.
fn more() -> Vec<Case> {
    let empty = |r| Is(Reason::Empty(r));
    let not_there = |h, r| Is(Reason::EmptyInHandler { handler: h, reg: r });
    let live = |reg, missing| Is(Reason::LiveMap { reg, missing });
    vec![
        case(
            "what the failed site writes is empty, though it was full before",
            INSIDE,
            ("  return (r2)", "  return (r3)"),
            at(1, 1),
            empty(R3),
        ),
        case(
            "and it is in the handler further out",
            INSIDE,
            ("r1 = copy r2", "r1 = copy r3"),
            at(2, 1),
            empty(R3),
        ),
        case(
            "what the handler further out keeps is not full yet",
            INSIDE,
            (
                "  r4 = retain r0\n",
                "  r3 = call f0, (r0) @ src0:9:1 h1\n  r4 = retain r0\n",
            ),
            at(0, 2),
            not_there(H0, R4),
        ),
        case(
            "nothing that it takes fails into it",
            INSIDE,
            ("r3 = call f0, (r4) @", "r3 = int_add r1, r1 @"),
            None,
            Is(Reason::Unreached(BlockId(1))),
        ),
        case(
            "a handler of errors takes no signal",
            ROUND,
            ("h0: cleanup b2", "h0: catch faults b2"),
            None,
            Is(Reason::Unreached(BlockId(2))),
        ),
        case(
            "a check behind the way back is none",
            ROUND,
            (
                "  signal_check hold @ src0:9:1 h0\n  r1 = call f0, (r0) @ src0:9:2\n",
                "  r1 = call f0, (r0) @ src0:9:2 h0\n  signal_check hold @ src0:9:1\n",
            ),
            None,
            Is(Reason::NoCheck(BlockId(1))),
        ),
        case(
            "one block on both ways has the element on one of them",
            EITHER,
            ("r1, b1, b2", "r1, b1, b1"),
            at(1, 0),
            empty(R3),
        ),
        case(
            "what is gone on one way is gone",
            LOST,
            (
                "  r3 = list_get r0, r1, proved=false @ src0:9:3 owned (r0)\n",
                "",
            ),
            at(2, 0),
            Is(Reason::Borrowed { owner: R0, by: R3 }),
        ),
        case(
            "what is gone where one of two sites fails is gone",
            TWICE,
            (
                "  r3 = list_get r0, r1, proved=false @ src0:9:4 owned (r0)\n",
                "",
            ),
            at(1, 1),
            Is(Reason::Borrowed { owner: R0, by: R3 }),
        ),
        case(
            "a handler does not keep what the one before it keeps",
            TWO,
            ("b2 r5 keeps (r1)", "b2 r5"),
            at(2, 1),
            Is(Reason::Borrowed { owner: R1, by: R2 }),
        ),
        case(
            "a return that is all there is",
            DROPS,
            ("  release r0\n", ""),
            at(0, 0),
            Is(Reason::LostCount(R0)),
        ),
        case(
            "of two that a map lacks it is the first, whatever they hold",
            OF_TWO,
            ("live (r1, r2, r3)", "live (r1)"),
            at(0, 3),
            live(R2, true),
        ),
        case(
            "a wait does not keep what it finds in its own handler",
            LATER,
            ("live (r0, r1, r2)", "live (r0, r2)"),
            at(0, 3),
            live(R1, true),
        ),
        case(
            "nor what is written before it is read",
            LATER,
            ("live (r0, r1, r2)", "live (r0, r1, r2, r4)"),
            at(0, 3),
            live(R4, false),
        ),
        case(
            "a release reads",
            LATER,
            ("live (r0, r2)", "live (r0)"),
            at(0, 5),
            live(R2, true),
        ),
        case(
            "what the handler of a site before it reads is not read later",
            LATER,
            ("live (r0, r2)", "live (r0, r1, r2)"),
            at(0, 5),
            live(R1, false),
        ),
    ]
}

#[test]
fn each_sentence_has_a_function_that_breaks_it() {
    assert_eq!(check(&more()).len(), 16);
}

/// Of several faults the first is given, in the order that the notes state:
/// what is asked of an instruction alone, then what flows, by the order of a
/// search from the first block, then the maps, by the order of the sites.
#[test]
fn the_first_of_several_is_given() {
    // The search has b2 before b1 in its order. The handler keeps what no
    // site has.
    let text = r#"
fn f5 "it" function src0:9:0 direct (t4 borrow, t0 borrow) -> (t1)
  r0: ref t4
  r1: t0
  r2: own t4
  r3: t1
  r4: own failure
  r5: ref t4
  h0: cleanup b3 r4 keeps (r2)
b0:
  r3 = call f0, (r0) @ src0:8:1
  branch r1, b1, b2
b1:
  r3 = call f0, (r0) @ src0:9:1 h0
  return (r3)
b2:
  r3 = call f0, (r0) @ src0:9:2 h0
  r3 = call f0, (r0) @ src0:9:3 h0
  return (r3)
b3:
  release r2
  rethrow r4 @ src0:9:4
"#;
    let given = |text: &str| {
        let r = verify(&world::image(text)).expect_err("it is wrong");
        (r.place, r.reason)
    };
    let with = |text: &str, one: &str, other: &str| {
        assert_eq!(text.matches(one).count(), 1, "{one}");
        text.replace(one, other)
    };
    let not_kept = Reason::EmptyInHandler {
        handler: H0,
        reg: R2,
    };
    let wrong_map = Reason::OwnedMap {
        reg: R2,
        missing: false,
    };
    assert_eq!(given(text), (at(1, 0), not_kept.clone()));
    // A wrong map at the same site, at a later one, and at one before it.
    for site in ["9:1 h0", "9:3 h0"] {
        let text = with(text, site, &format!("{site} owned (r2)"));
        assert_eq!(given(&text), (at(1, 0), not_kept.clone()));
    }
    let text = with(text, "8:1", "8:1 owned (r2)");
    assert_eq!(given(&text), (at(0, 0), wrong_map));
    // What flows is said before them, wherever it stands.
    let read = "  r3 = len r5\n";
    let text = with(&text, "9:1 h0\n", &format!("9:1 h0\n{read}"));
    assert_eq!(given(&text), (at(1, 1), Reason::Empty(Reg(5))));
    let text = with(&text, "9:3 h0\n", &format!("9:3 h0\n{read}"));
    assert_eq!(given(&text), (at(2, 2), Reason::Empty(Reg(5))));
    // Before that, what is asked of an instruction alone, and before all,
    // what is asked of the declarations.
    let text = with(&text, "rethrow r4 @ src0:9:4", "jump b0");
    assert_eq!(given(&text), (at(3, 1), Reason::ToStart));
    let text = with(&text, "r5: ref t4", "r5: ref t1");
    let first = given(&text);
    assert!(
        matches!(first, (None, Reason::Register(Reg(5), _))),
        "{first:?}"
    );
}

/// On the second way a register is what it was: one that was full before is
/// full there too.
#[test]
fn the_end_of_a_list_leaves_the_last_element() {
    let right = EITHER.replace("  r1 = const k1\n", "  r1 = const k1\n  r3 = const k0\n");
    let either = right
        .replace("r1, b1, b2", "r1, b1, b1")
        .replace("  jump b2\nb2:\n  return (r2)\n", "  return (r2)\n");
    for text in [right, either] {
        verify(&world::image(&text)).unwrap_or_else(|r| panic!("{r}\n{text}"));
        world::assembled(&text);
    }
}

/// The unwinding is no use: what it alone releases need not be in a live map,
/// and may be.
#[test]
fn a_live_map_may_have_what_is_owned() {
    let more = [
        ("live (r0, r1, r2)", "live (r0, r1, r2, r3)"),
        ("live (r0, r2)", "live (r0, r2, r3)"),
    ];
    for (one, other) in more {
        assert_eq!(LATER.matches(one).count(), 1);
        let image = world::image(&LATER.replacen(one, other, 1));
        verify(&image).unwrap_or_else(|r| panic!("{r}"));
    }
}

/// Beside the 60: what is written twice because it is updated, and what was
/// borrowed from the failure that the handler found before.
#[test]
fn an_updated_register_is_not_written() {
    let numbers = WALK
        .replace("(t13 borrow", "(t18 borrow")
        .replace("r0: ref t13", "r0: ref t18")
        .replace("r3: ref t4", "r3: t1")
        .replace("r7 = len r3", "r7 = copy r3")
        .replace("r8 = retain r3", "r8 = retain r9");
    let r = refusal("item", &numbers, ("r3 = list_next", "r2 = list_next"));
    assert_eq!((r.place, r.reason), (at(1, 0), Reason::Twice(R2)));
}

#[test]
fn what_the_earlier_failure_held_is_gone() {
    let text = r#"
fn f5 "it" function src0:9:0 direct (t4 borrow) -> (t1)
  r0: ref t4
  r1: t1
  r2: own failure
  r3: ref(r2) t12
  h0: catch faults b1 r2
b0:
  r2 = no_failure
  r3 = failure_error r2 @ src0:9:1 owned (r2)
  r1 = call f0, (r0) @ src0:9:2 h0 owned (r2)
  release r2
  return (r1)
b1:
  r1 = failure_kind r2
  release r2
  return (r1)
"#;
    let change = ("failure_kind r2", "error_status r3");
    let r = refusal("the earlier failure", text, change);
    let gone = Reason::Borrowed { owner: R2, by: R3 };
    assert_eq!((r.place, r.reason), (at(1, 0), gone));
}
