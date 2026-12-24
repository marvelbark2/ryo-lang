//! The counts of single objects before, in and after a call of a function
//! value. The program reads them by a native, `t_holders`. All other tests look
//! at the number of objects that a turn leaves.

use crate::on_task::{World, begin, kit, waits};

/// How a function value is called: by the program or by a native, in either form
/// of the call.
const CALLS: [(&str, bool, u32); 4] = [
    ("call_value r4, ()", false, 0),
    ("call_value r4, ()", true, 1),
    ("call_native_wait $call, <-> $int>, (r4)", false, 0),
    ("call_native_wait $call, <-> $int>, (r4)", true, 2),
];

/// A text that the program has and that a function value has captured, and the
/// function value. Its call ends well or with an error, after a wait or
/// without one; what each of the two is held by is the same afterwards.
#[test]
fn a_call_gives_back_what_it_takes() {
    for (call, sleeps, made) in CALLS {
        for fails in [false, true] {
            let what = format!("{call}, sleeps: {sleeps}, fails: {fails}");
            let mut k = kit("counts");
            k.env("holds", "$gives_int", &[("s", "$str")]);
            let sleep = match sleeps {
                true => "call_native_wait $sleep, <>, (r1) @3:1",
                false => "",
            };
            let end = match fails {
                true => "r4 = new_object $other, {}\n throw r4 @3:3",
                false => "return (r3)",
            };
            k.code(&format!(
                "fn $reads lambda @3:0 suspending ($holds borrow) -> ($int)
                   r0: ref $holds
                   r1: $duration
                   r2: ref $str
                   r3: $int
                   r4: own $other
                 b0:
                   r1 = const $ms1
                   {sleep}
                   r2 = field_get r0, .0
                   r3 = len r2
                   call_native $holders, <>, (r2, r0) @3:2
                   {end}"
            ));
            begin(
                &mut k,
                "",
                "r1: ref $str
                 r2: own $str
                 r3: own $str
                 r4: own $holds
                 r5: $int
                 r6: own failure
                 h0: catch b1 r6",
                &format!(
                    "b0:
                       r1 = const $\"a\"
                       r2 = text_build [r1, r1] @2:1
                       r3 = retain r2
                       r4 = new_closure $reads, $holds, (r3)
                       call_native $holders, <>, (r2, r4) @2:2
                       r5 = {call} @2:3 h0
                       jump b2
                     b1:
                       release r6
                       jump b2
                     b2:
                       call_native $holders, <>, (r2, r4) @2:4
                       release r4
                       call_native $holders, <>, (r2, r2) @2:5
                       release r2
                       return ()"
                ),
            );
            let w = World::new(k);
            let out = w.undisturbed();
            assert_eq!(out.end, "nothing", "{what}");
            // While it is called from outside, one more holds the function
            // value: the native, or, once that waits, the chain.
            let inside = if call.contains("native") {
                "2 2"
            } else {
                "2 1"
            };
            assert_eq!(out.said, ["2 1", inside, "2 1", "1 1"], "{what}");
            assert_eq!((w.waits(), w.left.get()), (waits(made, 0), (0, 0)));
        }
    }
}
