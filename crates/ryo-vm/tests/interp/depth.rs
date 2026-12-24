//! The limit of frames (§1.4, §9.3(2)): frame 2,000 is there and the next is
//! a fault in its caller. All of it on a thread with a small stack, for no
//! call, no failure and no end of a chain takes stack for a frame.

use ryo_ir::lir::id::FuncId;
use ryo_rt::signal::MAX_DEPTH;
use ryo_vm::interp::testing::GiveUp;

use crate::harness::{Seen, Way, load};
use crate::interp_cases::{Case, Kit};

/// More than one call into the interpreter takes in a debug build, and much
/// less than 2,000 of anything.
const STACK: usize = 256 << 10;

/// The frames that other chains of the task have in every run: none, but for
/// Miri, which cannot make 2,000 in the time that it has.
const OTHERS: u64 = if cfg!(miri) { MAX_DEPTH - 25 } else { 0 };

/// The most frames that a run can have.
const MOST: u64 = MAX_DEPTH - OTHERS;

/// The frames that each run has, and those of a run that is compared with it.
const FRAMES: [u64; 2] = [10, MOST];

/// `down(n, how, held)` makes `n` more frames, each of which holds a list and
/// a text, and has a cleanup. The last one returns, throws, faults or waits.
/// `it` calls it and catches; `bare` does not.
fn kit(n: i64, how: i64) -> Case {
    let mut kit = Kit::new("depth");
    kit.code(
        "fn $down function @2:0 suspending ($int borrow, $int borrow, $strs move) -> ($int)
          r0: $int
          r1: $int
          r2: own $strs
          r3: own $strs
          r4: own $str
          r5: $int
          r6: $int
          r7: $bool
          r8: own failure
          r9: ref $str
          r10: own $oops
          h0: cleanup b7 r8
        b0:
          r3 = retain r2
          r5 = const $1
          r6 = const $0
          r7 = lt r6, r0
          branch r7, b1, b2
        b1:
          r4 = text_build [r0] @2:1
          r6 = int_sub r0, r5 @2:2
          r6 = call_wait $down, (r6, r1, move r3) @2:3 h0
          r6 = int_add r6, r5 @2:4
          release r2
          release r4
          return (r6)
        b2:
          release r3
          switch r1, [b3, b4, b5], b6
        b3:
          release r2
          return (r6)
        b4:
          r4 = text_build [r0] @2:5
          release r2
          r10 = new_object $oops, {r4}
          throw r10 @2:6
        b5:
          r9 = const $\"done\"
          fault index, r9 @2:7
        b6:
          signal_check deliver @2:8
          release r2
          return (r6)
        b7:
          release r2
          release r4
          rethrow r8 @2:3
        fn $it function @1:0 suspending ($int borrow, $int borrow, $strs move) -> ($int)
          r0: $int
          r1: $int
          r2: own $strs
          r3: $int
          r4: own failure
          h0: catch faults b1 r4
        b0:
          r3 = call_wait $down, (r0, r1, move r2) @1:1 h0
          return (r3)
        b1:
          release r4
          r3 = const $-1
          return (r3)
        fn $bare function @3:0 suspending ($int borrow, $int borrow, $strs move) -> ($int)
          r0: $int
          r1: $int
          r2: own $strs
          r3: $int
        b0:
          r3 = call_wait $down, (r0, r1, move r2) @3:1
          return (r3)",
    );
    kit.list("ab", "$strs", "$\"a\", $\"b\"");
    kit.run("this", &format!("${n}, ${how}, $ab => $0"));
    kit.finish()
}

const IT: FuncId = FuncId(1);
const BARE: FuncId = FuncId(2);

/// Runs `func` on a small stack so that there will be so many frames.
fn play(func: FuncId, frames: u64, how: i64, mut way: Way) -> Seen {
    if way.frames == 0 {
        way.frames = OTHERS;
    }
    let run = move || {
        let case = kit(frames as i64 - 2, how);
        load(&case, |l| l.play(func, &case.runs[0], &way))
    };
    let thread = std::thread::Builder::new().stack_size(STACK);
    thread
        .spawn(run)
        .expect("a thread")
        .join()
        .expect("no panic")
}

#[test]
fn the_last_frame_works() {
    for frames in FRAMES {
        let seen = play(IT, frames, 0, Way::PLAIN);
        assert_eq!(seen.end, format!("done Int({})", frames - 2));
        assert_eq!(seen.deepest, frames);
    }
}

#[test]
fn the_next_one_is_a_fault_in_its_caller() {
    let seen = play(BARE, MOST + 1, 0, Way::PLAIN);
    assert_eq!(seen.end, "failed stack_overflow at 2:3");
    assert_eq!(seen.deepest, MOST);
    // All that called the function in which it began: it has a frame itself.
    assert_eq!(seen.calls.len() as u64, MOST - 1);

    let seen = play(IT, MOST + 1, 0, Way::PLAIN);
    assert_eq!(seen.end, "done Int(-1)", "a catch goes on");
}

/// The frames of other chains count too.
#[test]
fn chains_share_the_limit() {
    let way = Way {
        frames: MAX_DEPTH - 10,
        ..Way::PLAIN
    };
    assert_eq!(play(BARE, 10, 0, way.clone()).end, "done Int(8)");
    let seen = play(BARE, 11, 0, way);
    assert_eq!(seen.end, "failed stack_overflow at 2:3");
}

/// A failure goes through all frames, each of which has a cleanup.
#[test]
fn a_failure_goes_through_all_frames() {
    for frames in FRAMES {
        for (how, end) in [(1, "oops(what: \"0\") at 2:6"), (2, "index at 2:7")] {
            let seen = play(BARE, frames, how, Way::PLAIN);
            assert_eq!(seen.end, format!("failed {end}"));
            assert_eq!(seen.calls.len() as u64, frames - 1);
            assert_eq!(play(IT, frames, how, Way::PLAIN).end, "done Int(-1)");
        }
    }
}

/// So does the end of a chain that waits in the last one, and a signal.
#[test]
fn a_chain_is_given_up_with_all_frames() {
    let waits = Way {
        budget: Some(1),
        ..Way::PLAIN
    };
    for frames in FRAMES {
        let seen = play(IT, frames, 3, waits.clone());
        assert_eq!(seen.end, format!("done Int({})", frames - 2));
        assert_eq!(seen.waits, ["2:8 after 1"]);
        for give_up in [GiveUp::Waiting(0), GiveUp::Ended(0)] {
            let way = Way {
                give_up,
                ..waits.clone()
            };
            let seen = play(IT, frames, 3, way);
            assert_eq!(seen.end, "given up");
            assert_eq!(seen.deepest, frames);
        }
        let way = Way {
            at_wait: Some((0, ryo_rt::abi::SignalKind::Cancel)),
            ..waits.clone()
        };
        assert_eq!(play(IT, frames, 3, way).end, "failed Cancel");
    }
}
