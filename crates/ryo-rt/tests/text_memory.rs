//! What a search with a pattern may hold (§6.7(4), §1.4; T-RT-05): the
//! limits on patterns bound it, however many groups a pattern has. Measured
//! by a counting allocator, for the thread of the test alone.

// Miri takes seconds to compile one pattern, and these are large.
#![cfg(not(miri))]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;

use ryo_rt::text::Pattern;
use ryo_rt::text::literal::Patterns;
use ryo_rt::text::re2;

/// `System`, with what each thread takes and gives back noted.
struct Counting;

thread_local! {
    /// The bytes this thread took, less those it gave back.
    static HELD: Cell<isize> = const { Cell::new(0) };
    /// The most it held at once since the last [`peak`] began.
    static PEAK: Cell<isize> = const { Cell::new(0) };
}

fn note(bytes: isize) {
    let held = HELD.get() + bytes;
    HELD.set(held);
    PEAK.set(PEAK.get().max(held));
}

// SAFETY: every call goes to `System` unchanged. The notes are plain cells
// of the thread, set up at compile time and without a destructor, so taking
// them allocates nothing and is allowed at any time.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        note(layout.size() as isize);
        // SAFETY: the caller's promise is the one `System` asks for.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, block: *mut u8, layout: Layout) {
        note(-(layout.size() as isize));
        // SAFETY: as above, and `block` came from `System`.
        unsafe { System.dealloc(block, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The most `run` held at once, beside what was held before.
fn peak<T>(run: impl FnOnce() -> T) -> (T, usize) {
    let before = HELD.get();
    PEAK.set(before);
    let result = run();
    (result, (PEAK.get() - before) as usize)
}

/// What a search of the patterns below may hold beside the text and its
/// result. They need 6 MiB at most.
const MOST: usize = 16 << 20;

/// Runs each function that takes a pattern on `text`, and asserts that none
/// holds more than [`MOST`] while it runs.
fn bounded(pattern: &str, text: &str) {
    let p = Pattern::new(pattern).unwrap();
    let within = |what: &str, held: usize| {
        let mib = held as f64 / f64::from(1 << 20);
        assert!(held <= MOST, "{pattern:.20}…, {what}: {mib:.1} MiB");
    };
    // What a search leaves for the next one counts for the first, so the
    // ones that ask for no group come first: they must not need more.
    within("matches", peak(|| p.matches(text)).1);
    let (replaced, held) = peak(|| p.replace_all(text, "-").is_ok());
    assert!(replaced);
    within("replace_all", held);
    let (found, held) = peak(|| p.find(text).is_some());
    assert!(found);
    within("find", held);
    let (found, held) = peak(|| p.find_all(text).count());
    assert!(found > 0);
    within("find_all", held);
    let (replaced, held) = peak(|| p.replace_all(text, "$1").is_ok());
    assert!(replaced);
    within("replace_all with a group", held);
}

/// Two workers write to nothing in common when they search with one pattern:
/// what the first set aside for its searches is not there for the second.
#[test]
fn each_worker_has_scratch_memory_of_its_own_6_7_4() {
    let image = [Pattern::new(r"\pL+@\pL+").unwrap()];
    let [one, other] = [(); 2].map(|()| Patterns::new(&image));
    let search = |p: &Patterns| peak(|| assert!(p.get(0).unwrap().matches("a@b"))).1;
    for worker in [&one, &other] {
        assert!(search(worker) > 0);
        assert_eq!(search(worker), 0, "it is kept for the next search");
        assert_eq!(search(&worker.clone()), 0, "and for every turn");
    }
}

#[test]
fn memory_does_not_grow_with_groups_times_size_1_4() {
    // One engine of the `regex` crate notes every group at each step of the
    // pattern: a table of 45 to 100 MiB for each of these. On a much
    // shorter text the crate would use another engine.
    let text = "a".repeat(3000);
    for (unit, groups) in [("(a?)", 900), ("(.)?", 500), (r"(\pL)?", 70)] {
        let units = unit.repeat(groups);
        // One match after another, and one of the whole text.
        for pattern in [units.clone(), format!("(?:{units})*")] {
            assert_eq!(re2::check(&pattern).unwrap().groups, groups as u32);
            bounded(&pattern, &text);
        }
    }
    // As many groups as the crate is still asked for.
    bounded(&format!("(?:{})*", "(.)?".repeat(120)), &text);
}
