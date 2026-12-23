//! Calls, and what the runtime does: checks and yields, contexts, plans,
//! readers, `parallel` and savepoints.

use ryo_ir::image::ConstValue;
use ryo_ir::lir::abi::{FaultKind, SignalKind};
use ryo_ir::lir::id::TypeId;
use ryo_ir::lir::ty::{Kind, Ret, TyRef};

use super::{Answer, Case, Kit, Mark, Reply};

pub fn cases() -> Vec<Case> {
    let mut all = vec![
        counting(),
        holding(),
        direct_loop(),
        two_results(),
        moved_arguments(),
        calls_that_wait(),
        too_deep("call", "direct"),
        too_deep("call_wait", "suspending"),
    ];
    all.extend(contexts());
    all.push(context_again());
    all.extend(plans());
    all.push(readers());
    all.push(null_items());
    all.push(parallel());
    all.extend(savepoints());
    all
}

/// Counts to `n` with a check in each iteration.
const COUNT: &str = "
    fn $count function @9:0 suspending ($int borrow) -> ($int)
      r0: $int
      r1: $int
      r2: $int
      r3: $bool
    b0:
      r1 = const $0
      r2 = const $1
      jump b1
    b1:
      r3 = lt r1, r0
      branch r3, b2, b3
    b2:
      signal_check deliver @9:3
      r1 = int_add r1, r2 @9:5
      jump b1
    b3:
      return (r1)";

/// A suspending loop yields whenever its steps are used up.
fn counting() -> Case {
    let mut kit = Kit::new("signal_check");
    kit.code(&COUNT.replace("$count", "$it"));
    kit.run("without a yield", "$5 => $5");
    kit.run("with three steps a turn", "$7 => $7")
        .given(|s| s.budget = 3)
        .wait("9:3", 3)
        .wait("9:3", 6);
    kit.run("a signal at a step", "$7 => signal deadline")
        .given(|s| s.at_steps.push((4, SignalKind::Deadline)));
    kit.run("a signal in a yield", "$7 => signal retry")
        .given(|s| s.budget = 3)
        .wait("9:3", 3)
        .wait_for("9:3", 6, SignalKind::Retry);
    kit.finish()
}

/// A check that holds signals back yields, and the next that does not
/// delivers.
fn holding() -> Case {
    let mut kit = Kit::new("signal_check hold");
    kit.code(
        "fn $it function @1:0 suspending ($int borrow) -> ($int)
          r0: $int
          r1: $int
          r2: $int
          r3: $bool
        b0:
          r1 = const $0
          r2 = const $1
          jump b1
        b1:
          r3 = lt r1, r0
          branch r3, b2, b3
        b2:
          signal_check hold @2:3
          r1 = int_add r1, r2 @2:5
          jump b1
        b3:
          signal_check deliver @3:3
          return (r1)",
    );
    kit.run("without a signal", "$3 => $3");
    // Each check after the signal is slow, and yields.
    kit.run("a signal at the second step", "$3 => signal cancel")
        .given(|s| s.at_steps.push((1, SignalKind::Cancel)))
        .wait("2:3", 2)
        .wait("2:3", 3);
    kit.finish()
}

/// A loop in a direct function cannot yield. It owes the yield, and the next
/// check in a suspending one pays it.
fn direct_loop() -> Case {
    let mut kit = Kit::new("owed yield");
    let direct = COUNT.replace("suspending", "direct");
    kit.code(&direct);
    kit.code(
        "fn $it function @1:0 suspending ($int borrow) -> ($int)
          r0: $int
          r1: $int
        b0:
          signal_check deliver @1:1
          r1 = call $count, (r0) @2:3
          signal_check deliver @3:1
          signal_check deliver @4:1
          return (r1)",
    );
    kit.run("without a yield", "$5 => $5");
    kit.run("with four steps a turn", "$5 => $5")
        .given(|s| s.budget = 4)
        .wait("3:1", 7);
    kit.run("a signal in the direct one", "$5 => signal cancel")
        .given(|s| s.at_steps.push((2, SignalKind::Cancel)));
    kit.finish()
}

/// A function with two results, one of two words and one that is counted.
fn two_results() -> Case {
    let mut kit = Kit::new("call with two results");
    kit.code(
        "fn $both function @2:0 direct ($int borrow) -> ($decimal, $str)
          r0: $int
          r1: $decimal
          r2: own $str
        b0:
          r1 = int_to_dec r0
          r2 = text_build [$\"n\", r0] @2:1
          return (r1, r2)
        fn $it function @1:0 direct ($int borrow) -> ($str)
          r0: $int
          r1: $decimal
          r2: own $str
          r3: own $str
        b0:
          r1, r2 = call $both, (r0) @1:3
          r3 = text_build [r2, $\" \", r1] @1:4
          release r2
          return (r3)",
    );
    kit.run("both arrive", "$7 => $\"n7 7\"");
    kit.finish()
}

/// Moved arguments are the callee's, also when it fails.
fn moved_arguments() -> Case {
    let mut kit = Kit::new("call with moved arguments");
    kit.code(
        "fn $first function @2:0 direct ($strs move, $strs borrow, $int borrow) -> ($str)
          r0: own $strs
          r1: ref $strs
          r2: $int
          r3: ref(r0) $str
          r4: own $str
        b0:
          r3 = list_get r0, r2, proved=false @2:1
          r4 = retain r3
          release r0
          return (r4)
        fn $it function @1:0 direct ($strs move, $int borrow) -> ($str)
          r0: own $strs
          r1: $int
          r2: own $strs
          r3: own $str
        b0:
          r2 = retain r0
          r3 = call $first, (move r0, r2, r1) @1:3
          release r2
          return (r3)",
    );
    kit.list("ab", "$strs", "$\"a\", $\"b\"");
    kit.run("returns", "$ab, $1 => $\"b\"");
    kit.run("fails", "$ab, $2 => fault index 2:1");
    kit.finish()
}

/// `call_wait` of a function that waits in turn: the whole chain waits.
fn calls_that_wait() -> Case {
    let mut kit = Kit::new("call_wait");
    kit.code(COUNT);
    kit.code(
        "fn $twice function @2:0 suspending ($int borrow, $str move) -> ($str)
          r0: $int
          r1: own $str
          r2: $int
          r3: $int
          r4: own $str
        b0:
          r2 = call_wait $count, (r0) @2:1
          r3 = call_wait $count, (r0) @2:2
          r2 = int_add r2, r3 @2:3
          r4 = text_build [r1, r2] @2:4
          release r1
          return (r4)
        fn $it function @1:0 suspending ($int borrow) -> ($str)
          r0: $int
          r1: ref $str
          r2: own $str
          r3: own $str
        b0:
          r1 = const $\"is \"
          r2 = retain r1
          r3 = call_wait $twice, (r0, move r2) @1:1
          return (r3)",
    );
    kit.run("without a yield", "$2 => $\"is 4\"");
    kit.run("with a yield in each", "$2 => $\"is 4\"")
        .given(|s| s.budget = 2)
        .wait("9:3", 2)
        .wait("9:3", 4);
    kit.run("a signal in the second", "$2 => signal cancel")
        .given(|s| s.budget = 2)
        .wait("9:3", 2)
        .wait_for("9:3", 4, SignalKind::Cancel);
    kit.finish()
}

/// A function that calls itself until the stack is full, and catches that.
fn too_deep(call: &str, form: &str) -> Case {
    let mut kit = Kit::new(&format!("{call} too deep"));
    kit.code(&format!(
        "fn $down function @2:0 {form} ($strs move) -> ()
          r0: own $strs
        b0:
          {call} $down, (move r0) @2:1
          return ()
        fn $it function @1:0 {form} ($strs move, $bool borrow) -> ($str)
          r0: own $strs
          r1: $bool
          r2: own failure
          r3: own $str
          h0: catch faults b2 r2
        b0:
          branch r1, b1, b3
        b1:
          {call} $down, (move r0) @1:1 h0
          jump b4
        b2:
          r3 = fault_name r2 @1:2
          release r2
          return (r3)
        b3:
          {call} $down, (move r0) @1:3
          jump b4
        b4:
          r3 = text_build [] @1:4
          return (r3)"
    ));
    kit.list("ab", "$strs", "$\"a\", $\"b\"");
    kit.run("caught", "$ab, $true => $\"stack_overflow\"");
    kit.run("not caught", "$ab, $false => fault stack_overflow 2:1");
    kit.finish()
}

/// `context_get` and `context_get_wait`: there, computed, being computed by
/// somebody else, failed.
fn contexts() -> Vec<Case> {
    let case = |get: &str, form: &str, waits: bool| {
        let mut kit = Kit::new(get);
        let body = match waits {
            true => "signal_check deliver @2:0",
            false => "",
        };
        kit.code(&format!(
            "fn $user context @2:0 {form} () -> ($pair)
              r0: $int
              r1: ref $str
              r2: own $str
              r3: own $pair
            b0:
              {body}
              r1 = const $\"ann\"
              r2 = retain r1
              r0 = const $1
              r3 = new_object $pair, {{r2, r0}}
              return (r3)
            fn $broken context @3:0 {form} () -> ($int)
              r0: own $oops
              r1: own $str
              r2: ref $str
            b0:
              r2 = const $\"no\"
              r1 = retain r2
              r0 = new_object $oops, {{r1}}
              throw r0 @3:1"
        ));
        let user = kit.context("ctx_user", "$pair", Some("user"));
        kit.context("ctx_broken", "$int", Some("broken"));
        let given = kit.context("ctx_given", "$str", None);
        kit.code(&format!(
            "fn $outer context @4:0 {form} () -> ($str)
              r0: own $pair
              r1: ref(r0) $str
              r2: own $str
            b0:
              r0 = {get} $ctx_user @4:1
              r1 = field_get r0, .0
              r2 = retain r1
              release r0
              return (r2)"
        ));
        kit.context("ctx_outer", "$str", Some("outer"));
        kit.code(&format!(
            "fn $it function @1:0 {form} ($int borrow) -> ($str)
              r0: $int
              r1: own $pair
              r2: own $pair
              r3: own $str
              r4: ref(r2) $str
              r5: $int
              r6: $bool
            b0:
              switch r0, [b1, b2, b3], b4
            b1:
              r1 = {get} $ctx_user @1:1
              r2 = {get} $ctx_user @1:2
              r6 = eq r1, r2
              release r1
              r4 = field_get r2, .0
              r3 = text_build [r4, $\" \", r6] @1:3
              release r2
              return (r3)
            b2:
              r5 = {get} $ctx_broken @1:4
              r3 = text_build [r5] @1:5
              return (r3)
            b3:
              r3 = {get} $ctx_given @1:6
              return (r3)
            b4:
              r3 = {get} $ctx_outer @1:7
              return (r3)"
        ));
        kit.object("ann", "$pair", "$\"ann\", $1");
        kit.object("bob", "$pair", "$\"bob\", $1");
        kit.object("no", "$oops", "$\"no\"");
        kit.run("computed once", "$0 => $\"ann true\"");
        let bob = kit.answer("$bob");
        kit.run("there already", "$0 => $\"bob true\"")
            .given(|s| s.contexts.push((user, bob)));
        let error = kit.answer("error $no");
        kit.run("the same error again", "$0 => error $no 1:1")
            .given(|s| s.contexts.push((user, error)));
        kit.run("its body fails", "$1 => error $no 3:1");
        kit.run("without a body", "$2 => fault internal 1:6");
        let x = kit.answer("$\"x\"");
        kit.run("given by the turn", "$2 => $\"x\"")
            .given(|s| s.contexts.push((given, x)));
        let deep = kit.answer("fault stack_overflow");
        kit.run("too deep there", "$2 => fault stack_overflow 1:6")
            .given(|s| s.contexts.push((given, deep)));
        let ann = kit.answer("$ann");
        kit.run("given one of another type", "$2 => fault internal 1:6")
            .given(|s| s.contexts.push((given, ann)));
        let ann = kit.answer("error $ann");
        kit.run("given what is no error", "$2 => fault internal 1:6")
            .given(|s| s.contexts.push((given, ann)));
        kit.run("its body reads another", "$3 => $\"ann\"");
        if waits {
            let bob = kit.answer("after 2: $bob");
            kit.run("computed by somebody else", "$0 => $\"bob true\"")
                .given(|s| s.contexts.push((user, bob)))
                .wait("1:1", 0)
                .wait("1:1", 0);
            kit.run("its body waits", "$0 => $\"ann true\"")
                .given(|s| s.budget = 1)
                .wait("2:0", 1);
            kit.run("the body that its body reads waits", "$3 => $\"ann\"")
                .given(|s| s.budget = 1)
                .wait("2:0", 1);
        }
        kit.finish()
    };
    vec![
        case("context_get", "direct", false),
        case("context_get_wait", "suspending", true),
    ]
}

/// A context whose body has thrown throws the same error at the next read, and
/// the body does not run again.
fn context_again() -> Case {
    let mut kit = Kit::new("context_get again");
    kit.code(
        "fn $broken context @3:0 direct () -> ($int)
          r0: own $oops
          r1: own $str
          r2: ref $str
        b0:
          r2 = const $\"no\"
          r1 = retain r2
          r0 = new_object $oops, {r1}
          throw r0 @3:1",
    );
    kit.context("ctx_broken", "$int", Some("broken"));
    kit.code(
        "fn $it function @1:0 direct () -> ($int)
          r0: $int
          r1: own failure
          h0: catch b1 r1
        b0:
          r0 = context_get $ctx_broken @1:1 h0
          return (r0)
        b1:
          release r1
          r0 = context_get $ctx_broken @1:2
          return (r0)",
    );
    kit.object("no", "$oops", "$\"no\"");
    kit.run("two reads", "=> error $no 1:2");
    kit.finish()
}

/// `run_plan` and `run_plan_wait`: no result, one and two, errors, faults and
/// waits.
fn plans() -> Vec<Case> {
    let case = |run: &str, form: &str, waits: bool| {
        let mut kit = Kit::new(run);
        kit.plan("send", 4, "$str, $int?", "", waits);
        kit.plan("find", 9, "", "$pair?, $decimal", waits);
        kit.plan("odd", 3, "", "$int", waits);
        kit.code(&format!(
            "fn $it function @1:0 {form} ($int borrow, $str borrow) -> ($str)
              r0: $int
              r1: ref $str
              r2: $int?
              r3: own $pair?
              r4: $decimal
              r5: $bool
              r6: own $str
              r7: $int
            b0:
              r2 = to_nullable r0
              switch r0, [b1], b2
            b1:
              r7 = {run} $odd, () @1:1
              r6 = text_build [r7] @1:2
              return (r6)
            b2:
              {run} $send, (r1, r2) @1:3
              r3, r4 = {run} $find, () @1:4
              r5 = is_null r3
              release r3
              r6 = text_build [r5, $\" \", r4] @1:5
              return (r6)"
        ));
        let pair = kit.ty_ref("$pair?");
        kit.constant("null", pair, ConstValue::Null);
        kit.object("ann", "$pair?", "$\"ann\", $1");
        kit.object("bad", "$oops", "$\"bad\"");
        let answers = |kit: &mut Kit, all: &[&str]| -> Vec<Answer> {
            all.iter().map(|a| kit.answer(a)).collect()
        };
        let mut runs = vec![
            (
                "both",
                "$1, $\"x\" => $\"false 1.5\"",
                vec!["", "$ann, $1.5"],
                vec![],
            ),
            (
                "a null",
                "$1, $\"x\" => $\"true 1.5\"",
                vec!["", "$null, $1.5"],
                vec![],
            ),
            (
                "an error",
                "$1, $\"x\" => error $bad 1:3",
                vec!["error $bad"],
                vec![],
            ),
            (
                "a fault",
                "$1, $\"x\" => fault not_unique 1:4",
                vec!["", "fault not_unique"],
                vec![],
            ),
            (
                "too deep there",
                "$1, $\"x\" => fault stack_overflow 1:3",
                vec!["fault stack_overflow"],
                vec![],
            ),
            (
                "too few results",
                "$1, $\"x\" => fault internal 1:4",
                vec!["", "$ann"],
                vec![],
            ),
            (
                "one that is not run",
                "$0, $\"x\" => fault internal 1:1",
                vec!["$1"],
                vec![],
            ),
        ];
        if waits {
            runs.push((
                "waits for both",
                "$1, $\"x\" => $\"false 1.5\"",
                vec!["after 1:", "after 2: $ann, $1.5"],
                vec!["1:3", "1:4", "1:4"],
            ));
            runs.push((
                "fails after a wait",
                "$1, $\"x\" => error $bad 1:4",
                vec!["", "after 1: error $bad"],
                vec!["1:4"],
            ));
        } else {
            runs.push((
                "one that waits all the same",
                "$1, $\"x\" => fault internal 1:3",
                vec!["after 1:"],
                vec![],
            ));
        }
        for (about, what, plans, waits) in runs {
            let plans = answers(&mut kit, &plans);
            let run = kit.run(about, what).given(|s| s.plans = plans);
            for at in waits {
                run.wait(at, 0);
            }
        }
        kit.finish()
    };
    vec![
        case("run_plan", "direct", false),
        case("run_plan_wait", "suspending", true),
    ]
}

/// `reader_open` and `reader_next` over a query that a plan gives.
fn readers() -> Case {
    let mut kit = Kit::new("reader");
    let row = kit.ty_ref("$pair");
    kit.ty("query", Kind::Query { row });
    kit.plan("all", 4, "", "$query", false);
    kit.code(
        "fn $it function @1:0 suspending ($str borrow) -> ($str)
          r0: ref $str
          r1: own $query
          r2: own reader($query)
          r3: $bool
          r4: own $pair?
          r5: ref(r4) $pair
          r6: ref(r4) $str
          r7: own $str
          r8: own $str
        b0:
          r1 = run_plan $all, () @1:1
          r2 = reader_open r1
          release r1
          r7 = retain r0
          jump b1
        b1:
          r3, r4 = reader_next r2 @1:2
          branch r3, b2, b3
        b2:
          signal_check deliver @1:3
          r5 = from_nullable r4 @1:4
          r6 = field_get r5, .0
          r8 = text_build [r7, r6] @1:5
          release r4
          release r7
          r7 = move r8
          jump b1
        b3:
          release r4
          release r2
          return (r7)",
    );
    kit.object("ann", "$pair?", "$\"ann\", $1");
    kit.object("bob", "$pair?", "$\"bob\", $1");
    kit.object("bad", "$oops", "$\"bad\"");
    for (about, what, items, waits) in [
        ("nothing", "$\"<\" => $\"<\"", &[][..], &[][..]),
        (
            "two at once",
            "$\"<\" => $\"<annbob\"",
            &["$ann", "$bob"],
            &[],
        ),
        (
            "two after waits",
            "$\"<\" => $\"<annbob\"",
            &["after 1: $ann", "after 2: $bob", "after 1:"],
            &[("1:2", 0), ("1:2", 1), ("1:2", 1), ("1:2", 2)],
        ),
        (
            "an error for the second",
            "$\"<\" => error $bad 1:2",
            &["$ann", "after 1: error $bad"],
            &[("1:2", 1)],
        ),
        (
            "a fault at once",
            "$\"<\" => fault stored_data 1:2",
            &["fault stored_data"],
            &[],
        ),
    ] {
        let query = kit.answer("query $query");
        let items = items.iter().map(|a| kit.answer(a)).collect();
        let run = kit.run(about, what).given(|s| {
            s.plans.push(query);
            s.readers.push(items);
        });
        for (at, steps) in waits {
            run.wait(at, *steps);
        }
    }
    kit.finish()
}

/// An item that is null is one more item, and not the end.
fn null_items() -> Case {
    let mut kit = Kit::new("reader of nulls");
    let row = kit.ty_ref("$int?");
    kit.ty("query", Kind::Query { row });
    kit.plan("all", 4, "", "$query", false);
    kit.code(
        "fn $it function @1:0 suspending () -> ($int)
          r0: own $query
          r1: own reader($query)
          r2: $bool
          r3: $int?
          r4: $int
          r5: $int
        b0:
          r0 = run_plan $all, () @1:1
          r1 = reader_open r0
          release r0
          r4 = const $0
          r5 = const $1
          jump b1
        b1:
          r2, r3 = reader_next r1 @1:2
          branch r2, b2, b3
        b2:
          signal_check deliver @1:3
          r4 = int_add r4, r5 @1:4
          jump b1
        b3:
          release r1
          return (r4)",
    );
    let null = kit.ty_ref("$int?");
    kit.constant("null", null, ConstValue::Null);
    let query = kit.answer("query $query");
    let items = ["$1", "$null", "after 1: $null"].map(|a| kit.answer(a));
    kit.run("three", "=> $3")
        .given(|s| {
            s.plans.push(query);
            s.readers.push(items.into());
        })
        .wait("1:2", 2);
    kit.finish()
}

/// `parallel` with branches of three types.
fn parallel() -> Case {
    let mut kit = Kit::new("parallel");
    let [int, str] = [TypeId::INT, TypeId::STR].map(TyRef::of);
    kit.function("gives_int", Ret::Value(int));
    kit.function("gives_str", Ret::Value(str));
    kit.function("gives_none", Ret::Void);
    kit.code(
        "fn $one lambda @3:0 suspending ($gives_int.env borrow) -> ($int)
          r0: ref $gives_int.env
          r1: $int
        b0:
          r1 = const $1
          return (r1)
        fn $two lambda @4:0 suspending ($gives_str.env borrow) -> ($str)
          r0: ref $gives_str.env
          r1: ref $str
          r2: own $str
        b0:
          r1 = const $\"two\"
          r2 = retain r1
          return (r2)
        fn $none lambda @5:0 suspending ($gives_none.env borrow) -> ()
          r0: ref $gives_none.env
        b0:
          return ()",
    );
    for (f, of) in [
        ("one", "gives_int"),
        ("two", "gives_str"),
        ("none", "gives_none"),
    ] {
        let (id, env) = (kit.func(f), kit.ty_ref(&format!("${of}.env")));
        kit.constant(&format!("{f}_value"), env, ConstValue::Function(id));
    }
    kit.code(
        "fn $it function @1:0 suspending () -> ($str)
          r0: ref $gives_int
          r1: ref $gives_str
          r2: ref $gives_none
          r3: $int
          r4: own $str
          r5: own $str
        b0:
          r0 = const $one_value
          r1 = const $two_value
          r2 = const $none_value
          parallel [r4 = r1, r2, r3 = r0] @1:1
          r5 = text_build [r3, r4] @1:2
          release r4
          return (r5)",
    );
    kit.object("bad", "$oops", "$\"bad\"");
    for (about, what, answer, waits) in [
        ("at once", "=> $\"7x\"", "$\"x\", $7", 0),
        ("after three waits", "=> $\"7x\"", "after 3: $\"x\", $7", 3),
        ("an error", "=> error $bad 1:1", "after 1: error $bad", 1),
        (
            "too deep there",
            "=> fault stack_overflow 1:1",
            "fault stack_overflow",
            0,
        ),
        ("a result is missing", "=> fault internal 1:1", "$\"x\"", 0),
    ] {
        let answer = kit.answer(answer);
        let run = kit.run(about, what).given(|s| s.parallel.push(answer));
        for _ in 0..waits {
            run.wait("1:1", 0);
        }
    }
    kit.finish()
}

/// `savepoint`, `release_savepoint` and `rollback`, one inside the other,
/// each done, failing and waiting.
fn savepoints() -> Vec<Case> {
    let mut kit = Kit::new("savepoint");
    kit.code(
        "fn $boom function @9:0 direct ($int borrow) -> ()
          r0: $int
          r1: ref $str
          r2: own $str
          r3: own $oops
        b0:
          switch r0, [b1, b2], b3
        b1:
          r1 = const $\"bad\"
          r2 = retain r1
          r3 = new_object $oops, {r2}
          throw r3 @9:2
        b2:
          r1 = const $\"bad\"
          fault index, r1 @9:3
        b3:
          return ()
        fn $it function @1:0 suspending ($int borrow) -> ($int)
          r0: $int
          r1: mark
          r2: mark
          r3: own failure
          r4: own failure
          r5: $int
          h0: catch faults b1 r3
          h1: catch b2 r4 outer h0
        b0:
          r1 = savepoint @1:1
          r2 = savepoint @1:2 h0
          call $boom, (r0) @1:3 h1
          release_savepoint r2 @1:4 h0
          release_savepoint r1 @1:5
          r5 = const $0
          return (r5)
        b1:
          rollback r1, r3 @1:6
          release r3
          r5 = const $1
          return (r5)
        b2:
          rollback r2, r4 @1:7 h0
          release r4
          release_savepoint r1 @1:8
          r5 = const $2
          return (r5)",
    );
    kit.object("bad", "$oops", "$\"bad\"");
    let done = |waits| Answer {
        waits,
        reply: Reply::Values(Vec::new()),
    };
    let fault = |waits| Answer {
        waits,
        reply: Reply::Fault(FaultKind::StoredData),
    };
    kit.run("nothing fails", "$2 => $0");
    kit.run("an error", "$0 => $2");
    kit.run("a fault passes the inner mark", "$1 => $1");
    kit.run("each waits", "$2 => $0")
        .given(|s| {
            s.savepoints = vec![
                (Mark::Take, done(1)),
                (Mark::Take, done(1)),
                (Mark::Release, done(1)),
                (Mark::Release, done(1)),
            ]
        })
        .wait("1:1", 0)
        .wait("1:2", 0)
        .wait("1:4", 0)
        .wait("1:5", 0);
    kit.run("the rollbacks wait", "$0 => $2")
        .given(|s| s.savepoints = vec![(Mark::RollBack, done(1)), (Mark::Release, done(1))])
        .wait("1:7", 0)
        .wait("1:8", 0);
    kit.run("no mark can be taken", "$2 => fault stored_data 1:1")
        .given(|s| s.savepoints.push((Mark::Take, fault(0))));
    kit.run("no second mark after a wait", "$2 => $1")
        .given(|s| {
            s.savepoints = vec![(Mark::Take, done(0)), (Mark::Take, fault(1))];
        })
        .wait("1:2", 0);
    kit.run("a mark cannot be released", "$2 => fault stored_data 1:5")
        .given(|s| {
            s.savepoints = vec![(Mark::Release, done(0)), (Mark::Release, fault(0))];
        });
    let bad = kit.fails("error $bad 9:2").expect("a failure");
    kit.run("the inner rollback fails", "$0 => $1")
        .given(|s| s.savepoints.push((Mark::RollBack, fault(0))))
        .log(bad.clone());
    let index = kit.fails("fault index 9:3").expect("a failure");
    kit.run("the outer rollback fails", "$1 => fault stored_data 1:6")
        .given(|s| s.savepoints.push((Mark::RollBack, fault(1))))
        .wait("1:6", 0)
        .log(index);
    let first = kit.fails("fault stored_data 1:7").expect("a failure");
    kit.run("both fail", "$0 => fault stored_data 1:6")
        .given(|s| {
            s.savepoints = vec![(Mark::RollBack, fault(0)), (Mark::RollBack, fault(0))];
        })
        .log(bad)
        .log(first);
    vec![kit.finish()]
}
