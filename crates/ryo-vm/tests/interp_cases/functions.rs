//! Function values: what they capture, and calls of them.

use ryo_ir::image::ConstValue;
use ryo_ir::lir::abi::SignalKind;
use ryo_ir::lir::id::TypeId;
use ryo_ir::lir::ty::{Kind, Ret, TyRef};

use super::{Case, Kit};

pub fn cases() -> Vec<Case> {
    vec![captures(), calls(), waits(), too_deep()]
}

/// One word, two words, words that can be null, objects and no object.
fn captures() -> Case {
    let mut kit = Kit::new("new_closure");
    kit.function("gives_str", Ret::Value(TyRef::of(TypeId::STR)));
    let captured = [
        ("flag", "$bool"),
        ("price", "$decimal"),
        ("limit", "$decimal?"),
        ("name", "$str"),
        ("note", "$str?"),
        ("all", "$strs"),
    ];
    kit.env("tells.env", "$gives_str", &captured);
    kit.code(
        "fn $tells lambda @3:0 direct ($tells.env borrow) -> ($str)
          r0: ref $tells.env
          r1: $bool
          r2: $decimal
          r3: $decimal?
          r4: ref $str
          r5: ref $str?
          r6: ref $strs
          r7: $int
          r8: $bool
          r9: $bool
          r10: own $str
        b0:
          r1 = field_get r0, .0
          r2 = field_get r0, .1
          r3 = field_get r0, .2
          r4 = field_get r0, .3
          r5 = field_get r0, .4
          r6 = field_get r0, .5
          r7 = len r6
          r8 = is_null r3
          r9 = is_null r5
          r10 = text_build [r1, $\" \", r2, $\" \", r8, $\" \", r4, $\" \", r9, $\" \", r7] @3:1
          return (r10)
        fn $it function @1:0 suspending ($bool borrow, $decimal borrow, \
            $decimal? borrow, $str borrow, $str? borrow, $strs borrow) -> ($str)
          r0: $bool
          r1: $decimal
          r2: $decimal?
          r3: ref $str
          r4: ref $str?
          r5: ref $strs
          r6: own $str
          r7: own $str?
          r8: own $strs
          r9: own $tells.env
          r10: own $str
          r11: own $str
          r12: own $str
        b0:
          r6 = retain r3
          r7 = retain r4
          r8 = retain r5
          r9 = new_closure $tells, $tells.env, (r0, r1, r2, r6, r7, r8)
          r10 = call_value r9, () @1:1
          r11 = call_value r9, () @1:2
          release r9
          r12 = text_build [r10, $\" / \", r11] @1:3
          release r10
          release r11
          return (r12)",
    );
    kit.list("two", "$strs", "$\"a\", $\"b\"");
    let (decimal, str) = (kit.ty_ref("$decimal?"), kit.ty_ref("$str?"));
    kit.constant("no_limit", decimal, ConstValue::Null);
    kit.constant("no_note", str, ConstValue::Null);
    let limit = ConstValue::Decimal(5 * 10_i128.pow(18));
    kit.constant("limit", decimal, limit);
    kit.constant("note", str, ConstValue::Str("n".into()));
    kit.run(
        "all is there",
        "$true, $1.5, $limit, $\"x\", $note, $two \
         => $\"true 1.5 false x false 2 / true 1.5 false x false 2\"",
    );
    kit.run(
        "two are null",
        "$false, $0.5, $no_limit, $\"x\", $no_note, $two \
         => $\"false 0.5 true x true 2 / false 0.5 true x true 2\"",
    );
    kit.finish()
}

/// A function value that is a constant, one that was made, and one that
/// fails. All three come as values of the function type.
fn calls() -> Case {
    let mut kit = Kit::new("call_value");
    let (int, str) = (TyRef::of(TypeId::INT), TyRef::of(TypeId::STR));
    let kind = Kind::Function {
        params: [int, str].into(),
        result: Ret::Value(str),
    };
    kit.ty("writes", kind);
    kit.env("plain", "$writes", &[]);
    kit.env("prefix", "$writes", &[("with", "$str")]);
    kit.object("bad", "$oops", "$\"bad\"");
    kit.code(
        "fn $repeat function @3:0 direct ($plain borrow, $int borrow, $str borrow) -> ($str)
          r0: ref $plain
          r1: $int
          r2: ref $str
          r3: own $str
        b0:
          r3 = text_build [r2, $\" \", r1] @3:1
          return (r3)
        fn $prefixed lambda @4:0 direct ($prefix borrow, $int borrow, $str borrow) -> ($str)
          r0: ref $prefix
          r1: $int
          r2: ref $str
          r3: ref $str
          r4: own $str
        b0:
          r3 = field_get r0, .0
          r4 = text_build [r3, r2, r1] @4:1
          return (r4)
        fn $refuses lambda @5:0 direct ($prefix borrow, $int borrow, $str borrow) -> ($str)
          r0: ref $prefix
          r1: $int
          r2: ref $str
          r3: ref $str
          r4: own $str
          r5: own $oops
        b0:
          r3 = field_get r0, .0
          r4 = retain r3
          r5 = new_object $oops, {r4}
          throw r5 @5:1
        fn $calls function @2:0 suspending ($writes borrow, $str borrow) -> ($str)
          r0: ref $writes
          r1: ref $str
          r2: $int
          r3: own $str
          r4: own $str
        b0:
          r2 = const $7
          r3 = call_value r0, (r2, r1) @2:1
          r4 = call_value r0, (r2, r3) @2:2
          release r3
          return (r4)",
    );
    kit.value_of("repeat", "$plain");
    kit.code(
        "fn $it function @1:0 suspending ($int borrow, $str borrow) -> ($str)
          r0: $int
          r1: ref $str
          r2: ref $writes
          r3: own $str
          r4: own $prefix
          r5: own $str
          r6: own failure
          h0: catch b4 r6
        b0:
          switch r0, [b1, b2], b3
        b1:
          r2 = const $repeat_value
          r3 = call_wait $calls, (r2, r1) @1:1
          return (r3)
        b2:
          r5 = retain r1
          r4 = new_closure $prefixed, $prefix, (r5)
          r3 = call_wait $calls, (r4, r1) @1:2
          release r4
          return (r3)
        b3:
          r5 = retain r1
          r4 = new_closure $refuses, $prefix, (r5)
          r3 = call_wait $calls, (r4, r1) @1:3 h0
          release r4
          return (r3)
        b4:
          release r4
          rethrow r6 @1:4",
    );
    kit.run("a constant", "$0, $\"x\" => $\"x 7 7\"");
    kit.run("one with a capture", "$1, $\"x\" => $\"xxx77\"");
    kit.run(
        "one that throws what it captured",
        "$2, $\"bad\" => error $bad 5:1",
    );
    kit.finish()
}

/// The function that is called waits, and reads its environment afterwards.
fn waits() -> Case {
    let mut kit = Kit::new("call_value waits");
    kit.function("gives_int", Ret::Value(TyRef::of(TypeId::INT)));
    kit.env("rounds", "$gives_int", &[("to", "$int"), ("all", "$strs")]);
    kit.code(
        "fn $count lambda @2:0 suspending ($rounds borrow) -> ($int)
          r0: ref $rounds
          r1: $int
          r2: $int
          r3: $int
          r4: $bool
          r5: ref $strs
        b0:
          r1 = const $0
          r2 = const $1
          jump b1
        b1:
          r3 = field_get r0, .0
          r4 = lt r1, r3
          branch r4, b2, b3
        b2:
          signal_check deliver @2:1
          r1 = int_add r1, r2 @2:2
          jump b1
        b3:
          r5 = field_get r0, .1
          r3 = len r5
          r1 = int_add r1, r3 @2:3
          return (r1)
        fn $it function @1:0 suspending ($int borrow, $strs borrow) -> ($int)
          r0: $int
          r1: ref $strs
          r2: own $strs
          r3: own $rounds
          r4: $int
        b0:
          r2 = retain r1
          r3 = new_closure $count, $rounds, (r0, r2)
          r4 = call_value r3, () @1:1
          release r3
          return (r4)",
    );
    kit.list("two", "$strs", "$\"a\", $\"b\"");
    kit.run("without a yield", "$3, $two => $5");
    kit.run("with a yield in each round", "$2, $two => $4")
        .given(|s| s.budget = 1)
        .wait("2:1", 1)
        .wait("2:1", 2);
    kit.run("a signal in the second", "$2, $two => signal cancel")
        .given(|s| s.budget = 1)
        .wait("2:1", 1)
        .wait_for("2:1", 2, SignalKind::Cancel);
    kit.finish()
}

/// A function value that calls itself until there is no frame left.
fn too_deep() -> Case {
    let mut kit = Kit::new("call_value too deep");
    kit.function("gives_none", Ret::Void);
    kit.env("level", "$gives_none", &[("all", "$strs")]);
    kit.code(
        "fn $down lambda @2:0 suspending ($level borrow) -> ()
          r0: ref $level
        b0:
          call_value r0, () @2:1
          return ()
        fn $it function @1:0 suspending ($strs move) -> ($str)
          r0: own $strs
          r1: own $level
          r2: own failure
          r3: own $str
          h0: catch faults b1 r2
        b0:
          r1 = new_closure $down, $level, (r0)
          call_value r1, () @1:1 h0
          jump b2
        b1:
          r3 = fault_name r2 @1:2
          release r2
          release r1
          return (r3)
        b2:
          release r1
          r3 = text_build [] @1:3
          return (r3)",
    );
    kit.list("ab", "$strs", "$\"a\", $\"b\"");
    kit.run("caught by the first", "$ab => $\"stack_overflow\"");
    kit.finish()
}
