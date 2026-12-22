prelude test

# What a test says of its results, and the test's clock (§29.6(3), §29.6(4)).
# T-TL-03 binds them.

# It has no mark: §29.6(5) lets any code call it.
/// States what must hold here. If it does not, the test fails and shows
/// `message`. In a program that is no test, that is the fault `expectation`.
fn expect(cond: bool, message: str = "") -> void
    effects none
    errors none
    native std_test_expect

# SFI-73: `T` comes from `actual`, and `expected` has to fit it.
/// As `expect`, for two values that must be the same. A failure shows both, so
/// it tells more than `expect(a == b)`.
fn expect_eq<T: data>(actual: T, expected: T) -> void
    effects none
    errors none
    marks test
    native std_test_expect_eq

# §29.6(4) calls the first parameter `E`, and writes the block without a name;
# `body` is the manifest's.
/// Runs the block, which has to throw an `E`, and yields what it threw for a
/// closer look. The test fails if the block ends well or throws something else.
fn expect_throws<E: error>(e: type<E>, body: () -> void) -> E
    effects none
    errors none
    marks test
    native std_test_expect_throws

/// Stops the test's clock at `t`. From then on only `advance_time` moves it.
fn freeze_time(t: time) -> void
    effects none
    errors none
    marks test
    native std_test_freeze_time

# SF-12: a clock that would leave the range of `time`; the runtime has the fault
# `overflow` (§6.8).
# SFI-184: a negative `d`. §29.6(3) says nothing of the direction; the clock
# then moves back.
# SFI-130: a clock that was never frozen goes on running from its new time.
/// Moves the test's clock by `d`, for what is due later. Nothing runs by
/// itself: follow it with `jobs.run_all()`.
fn advance_time(d: duration) -> void
    effects none
    errors none
    marks test
    native std_test_advance_time
