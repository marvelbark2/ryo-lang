//! `float`: IEEE 754 binary64 arithmetic (§6.6).
//!
//! None of these operations faults; each yields an IEEE value, possibly an
//! infinity or NaN.
//!
//! | Operation | Special values |
//! |---|---|
//! | [`add`], [`sub`], [`mul`], [`div`] | As IEEE 754, rounding to nearest, ties to even. `x / 0` is `±∞` for nonzero `x` (the sign is the XOR of the operands' signs, zeros included) and NaN for `x` zero or NaN |
//! | [`rem`] | The truncating remainder, exact. NaN if either operand is NaN, the dividend is infinite or the divisor is zero; the dividend itself if it is finite and the divisor infinite. The result has the dividend's sign (`-0.0 % 1.0` is `-0.0`) |
//! | [`neg`] | Flips the sign, also of zero and NaN |
//!
//! Equality and order, including how NaN compares (§6.6(2)), are §6.3's
//! and belong to T-RT-03's comparison routines.

/// `a + b` (§6.6(1)).
#[inline]
pub fn add(a: f64, b: f64) -> f64 {
    a + b
}

/// `a - b` (§6.6(1)).
#[inline]
pub fn sub(a: f64, b: f64) -> f64 {
    a - b
}

/// `a * b` (§6.6(1)).
#[inline]
pub fn mul(a: f64, b: f64) -> f64 {
    a * b
}

/// `a / b` (§6.6(1)). A zero divisor gives `±∞` or NaN, never a fault.
#[inline]
pub fn div(a: f64, b: f64) -> f64 {
    a / b
}

/// `a % b` (§6.6(1)): the dividend less the divisor times the truncated
/// exact quotient. The result is always representable, so it is exact.
/// This is C's `fmod`; IEEE 754's `remainder` differs by rounding the
/// quotient to nearest. See the module table for infinities, zeros and
/// NaN.
#[inline]
pub fn rem(a: f64, b: f64) -> f64 {
    // Rust's `%` on f64 is LLVM's `frem`, which is `fmod`.
    a % b
}

/// Prefix `-a` (§6.10).
#[inline]
pub fn neg(a: f64) -> f64 {
    -a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rem_is_exact_where_naive_formula_rounds() {
        // a − b·trunc(a/b) evaluated in floats loses the answer here; the
        // exact remainder of 1e300 by 3 is a small integer-valued float.
        let r = rem(1e300, 3.0);
        assert!((0.0..3.0).contains(&r));
        assert_eq!(r.fract(), 0.0);
        // 0.1 is slightly above 1/10; 1.0 holds 9 of it with a remainder
        // just below 0.1 (not ~0, which IEEE remainder would give).
        let r = rem(1.0, 0.1);
        assert!(r > 0.09 && r < 0.1, "{r}");
    }
}
