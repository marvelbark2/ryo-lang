//! The memory of a chain: segments that grow, frames that never move, and
//! what a chain gives back.

use std::ptr::NonNull;
use std::rc::Rc;

use ryo_rt::layout::Word;
use ryo_rt::signal::MAX_DEPTH;
use ryo_vm::frame::{Chain, FIRST_WORDS};
use ryo_vm::interp::Runtime;
use ryo_vm::interp::testing::ScriptedRuntime;

const WORD: usize = size_of::<Word>();

fn chain<'r>(runtime: &ScriptedRuntime<'r>) -> Chain<'r> {
    Chain::new(Rc::new(runtime.clone()))
}

/// Takes the frame away that was made last.
fn pop(chain: &mut Chain<'_>, frame: NonNull<Word>) {
    // SAFETY: each caller gives back its frames in the reverse order.
    unsafe { chain.pop(frame) }
}

/// Writes `n` and the numbers after it to all words of a frame.
fn fill(frame: NonNull<Word>, words: u32, n: u64) {
    for i in 0..words {
        // SAFETY: the frame has so many words.
        unsafe {
            frame
                .add(i as usize)
                .write(Word::from_bits(n + u64::from(i)))
        };
    }
}

fn holds(frame: NonNull<Word>, words: u32, n: u64) -> bool {
    (0..words).all(|i| {
        // SAFETY: the frame has so many words, and `fill` wrote them.
        let w = unsafe { frame.add(i as usize).read() };
        w.bits() == n + u64::from(i)
    })
}

#[test]
fn segments_grow_and_frames_stay() {
    let runtime = ScriptedRuntime::new(1);
    let mut chain = chain(&runtime);
    assert_eq!(chain.bytes(), 1024, "the first segment");
    // Six of these fit in the first segment, and twelve in the next.
    let words = 20;
    let mut frames = Vec::new();
    let mut bytes = Vec::new();
    for n in 0..60 {
        let frame = chain.push(words).expect("room");
        fill(frame, words, n * 1_000);
        frames.push(frame);
        if bytes.last() != Some(&chain.bytes()) {
            bytes.push(chain.bytes());
        }
    }
    assert_eq!(bytes, [1024, 3 * 1024, 7 * 1024, 15 * 1024]);
    assert_eq!((chain.frames(), runtime.depth()), (60, 60));
    for (n, frame) in frames.iter().enumerate() {
        assert!(
            holds(*frame, words, n as u64 * 1_000),
            "frame {n} has moved"
        );
    }
    while let Some(frame) = frames.pop() {
        pop(&mut chain, frame);
    }
    assert_eq!((chain.frames(), runtime.depth()), (0, 0));
    assert_eq!(chain.bytes(), 15 * 1024, "nothing goes before it waits");
    chain.give_back();
    assert_eq!(chain.bytes(), 1024);
}

/// What was made is used again, also after a part was given back.
#[test]
fn segments_are_used_again() {
    let runtime = ScriptedRuntime::new(1);
    let mut chain = chain(&runtime);
    let words = FIRST_WORDS as u32;
    let first = chain.push(words).expect("room");
    fill(first, words, 7);
    for _ in 0..3 {
        let second = chain.push(words).expect("room");
        fill(second, words, 1);
        assert_eq!(chain.bytes(), 3 * 1024);
        pop(&mut chain, second);
    }
    chain.give_back();
    assert_eq!(chain.bytes(), 1024, "the frame that is there keeps its own");
    let second = chain.push(words).expect("room");
    fill(second, words, 1);
    assert_eq!(chain.bytes(), 3 * 1024, "the next is again twice the first");
    pop(&mut chain, second);
    assert!(holds(first, words, 7));
    pop(&mut chain, first);
}

/// A frame that is larger than the next segment gets one of its size, and
/// the size of the next stays.
#[test]
fn a_large_frame_has_a_segment_of_its_own() {
    let runtime = ScriptedRuntime::new(1);
    let mut chain = chain(&runtime);
    let words = 1_000;
    let large = chain.push(words).expect("room");
    fill(large, words, 0);
    assert_eq!(chain.bytes(), 1024 + 1_000 * WORD);
    let small = chain.push(4).expect("room");
    fill(small, 4, 0);
    assert_eq!(chain.bytes(), 3 * 1024 + 1_000 * WORD);
    chain.give_back();
    assert_eq!(chain.bytes(), 3 * 1024 + 1_000 * WORD, "both have frames");
    pop(&mut chain, small);
    pop(&mut chain, large);
}

#[test]
fn no_frame_is_made_past_the_limit() {
    let runtime = ScriptedRuntime::new(1);
    runtime.words().depth.set(MAX_DEPTH - 1);
    let mut chain = chain(&runtime);
    let last = chain.push(3).expect("frame 2,000");
    // The fault is that of whoever counts frames in these words.
    let too_deep = runtime.words().enter().expect_err("no room");
    assert_eq!(chain.push(3), Err(too_deep));
    assert_eq!((chain.frames(), runtime.depth()), (1, MAX_DEPTH));
    pop(&mut chain, last);
    assert_eq!(runtime.depth(), MAX_DEPTH - 1);
    drop(chain);
    assert_eq!(runtime.depth(), MAX_DEPTH - 1);
}

/// A chain that goes with frames takes them off the depth, and leaves its
/// first segment to the next one.
#[test]
fn a_chain_that_goes_gives_back_its_depth() {
    let runtime = ScriptedRuntime::new(1);
    let mut one = chain(&runtime);
    let first = one.push(5).expect("room");
    for _ in 0..40 {
        one.push(50).expect("room");
    }
    assert_eq!(runtime.depth(), 41);
    drop(one);
    assert_eq!(runtime.depth(), 0);
    let mut two = chain(&runtime);
    assert_eq!(two.bytes(), 1024);
    let again = two.push(5).expect("room");
    assert_eq!(again, first, "the first segment is used again");
    let mut three = chain(&runtime);
    let other = three.push(5).expect("room");
    assert_ne!(other, again, "two chains have two");
    assert_eq!(runtime.depth(), 2);
}
