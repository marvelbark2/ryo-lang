prelude num

# The functions of numbers that need no module (§26.3). T-SL-03 binds them.
# Each is native: the runtime has the arithmetic, and a body in Ryo would add
# a call to it.

# SFI-83: the result has the base type of the argument, which the checker
# gives by the entry's name.
/// The number without its sign. That of the least `int` or `decimal` is out
/// of range: the fault `overflow`.
fn abs<T: number>(x: T) -> T
    effects none
    errors none
    native std_num_abs

/// The smaller of two numbers, in the order of §6.3.
fn min<T: number>(a: T, b: T) -> T
    effects none
    errors none
    native std_num_min

/// The larger of two numbers, in the order of §6.3.
fn max<T: number>(a: T, b: T) -> T
    effects none
    errors none
    native std_num_max

# SF-12: a `lo` greater than `hi`.
/// The number, or the nearer end if it lies outside `lo` to `hi`.
fn clamp<T: number>(x: T, lo: T, hi: T) -> T
    effects none
    errors none
    native std_num_clamp

/// Whole division that drops the remainder, toward zero. A `b` of zero is the
/// fault `division_by_zero`, and the least `int` by -1 is `overflow`.
fn div(a: int, b: int) -> int
    effects none
    errors none
    native std_num_div

# SF-12: a negative `n`.
/// `a` to the power `n`. A result that does not fit is the fault `overflow`.
/// For `float` there is `math.pow`.
fn pow(a: int, n: int) -> int
    effects none
    errors none
    native std_num_pow

# SFI-173: whether this and `fixed` take a `float` too. §26.3 does not name the
# receiver's type. §6.5(7) has `round` under `decimal`, so that is what both
# take here.
# SF-12: a negative `places` (SFI-90); a result outside the range, the fault
# `overflow`.
/// The number with at most `places` digits after the point; `mode` decides
/// where the rest goes. At the ends of the range, rounding away from zero is
/// the fault `overflow`. For a `float`, write `decimal(x).round(2)`.
fn round(x: decimal, places: int = 0, mode: Rounding = .half_even) -> decimal
    effects none
    errors none
    native std_num_round

# SF-12: a result outside the range, the fault `overflow`; so too for `ceil`.
/// The greatest whole number that is not above `x`. Below the least whole
/// `decimal` it is the fault `overflow`.
fn floor(x: decimal) -> decimal
    effects none
    errors none
    native std_num_floor_decimal

/// The greatest whole number that is not above `x`. NaN and the infinities
/// stay as they are.
fn floor(x: float) -> float
    effects none
    errors none
    native std_num_floor_float

# SF-12: as for `floor`.
/// The least whole number that is not below `x`. Above the greatest whole
/// `decimal` it is the fault `overflow`.
fn ceil(x: decimal) -> decimal
    effects none
    errors none
    native std_num_ceil_decimal

/// The least whole number that is not below `x`. NaN and the infinities stay
/// as they are.
fn ceil(x: float) -> float
    effects none
    errors none
    native std_num_ceil_float

/// The number without its fraction.
fn trunc(x: decimal) -> decimal
    effects none
    errors none
    native std_num_trunc_decimal

/// The number without its fraction. NaN and the infinities stay as they are.
fn trunc(x: float) -> float
    effects none
    errors none
    native std_num_trunc_float

# SF-12: a negative `places`, or one whose text passes the size limit (SFI-90,
# SFI-142).
/// The number as text with `places` digits after the point, zeros included.
/// An exact half goes to the even digit, and zero has no sign. For a `float`,
/// write `decimal(x).fixed(2)`.
fn fixed(x: decimal, places: int) -> str
    effects none
    errors none
    native std_num_fixed

/// Whether the value is NaN.
fn is_nan(x: float) -> bool
    effects none
    errors none
    native std_num_is_nan

/// Whether the value is a number, neither NaN nor an infinity.
fn is_finite(x: float) -> bool
    effects none
    errors none
    native std_num_is_finite

/// The square root; NaN for a number below zero.
fn sqrt(x: float) -> float
    effects none
    errors none
    native std_num_sqrt
