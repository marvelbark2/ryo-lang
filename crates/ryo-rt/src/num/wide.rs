//! Wide unsigned arithmetic for `decimal` multiplication and division.
//!
//! Numbers wider than 128 bits are arrays of 64-bit limbs, least
//! significant first. Division works one 64-bit quotient digit at a time
//! with the divisor's reciprocal, after Möller and Granlund, "Improved
//! division by invariant integers" (IEEE Trans. Computers 60(2), 2011):
//!
//! - by a one-limb divisor, [`div_2by1`] (their algorithm 4). The scale
//!   10¹⁸ is such a divisor and its reciprocal is a constant, so dividing
//!   by it takes two multiplications per digit and no division;
//! - by a two-limb divisor, [`div_3by2`] (their algorithm 5): three
//!   multiplications per digit.
//!
//! Forming the reciprocal of any other divisor ([`reciprocal`],
//! [`reciprocal_3by2`]) takes one division of a 128-bit number by a 64-bit
//! one, the only slow step of a `decimal` division. The compiler emits a
//! call to a library routine for it. On x86-64 that routine uses the
//! processor's own 128-by-64-bit divide; aarch64 has no such instruction,
//! and there the routine works it out in software, which is most of what a
//! division costs. Hence one reciprocal for both quotient digits rather
//! than one such division for each.
//!
//! Everything here is allocation-free and branch-light; nothing here knows
//! about signs or rounding, which [`super::decimal`] adds.

/// The scale of a `decimal`: one is `10¹⁸` units (§6.5(1)).
pub(crate) const SCALE: u64 = 1_000_000_000_000_000_000;

/// How far [`SCALE`] is shifted left to set its top bit.
const SCALE_SHIFT: u32 = SCALE.leading_zeros();

/// [`SCALE`] with its top bit set.
const SCALE_NORM: u64 = SCALE << SCALE_SHIFT;

/// The reciprocal of [`SCALE_NORM`] for [`div_2by1`].
const SCALE_RECIP: u64 = reciprocal(SCALE_NORM);

// The division by the scale below assumes a shift strictly between 0 and 64.
const _: () = assert!(SCALE_SHIFT > 0 && SCALE_SHIFT < 64);

/// `10ᵏ` for `k` in `0..=18`.
pub(crate) const POW10: [u64; 19] = {
    let mut t = [1u64; 19];
    let mut k = 1;
    while k < 19 {
        t[k] = t[k - 1] * 10;
        k += 1;
    }
    t
};

/// The reciprocal of a normalized divisor `d` (top bit set):
/// `⌊(2¹²⁸ − 1) / d⌋ − 2⁶⁴`.
///
/// Computed as `⌊((2⁶⁴ − 1 − d)·2⁶⁴ + 2⁶⁴ − 1) / d⌋`, whose quotient is
/// below `2⁶⁴` because `2⁶⁴ − 1 − d < d`.
#[inline]
pub(crate) const fn reciprocal(d: u64) -> u64 {
    debug_assert!(d >> 63 == 1, "the divisor must be normalized");
    let num = ((!d as u128) << 64) | (u64::MAX as u128);
    (num / d as u128) as u64
}

/// `(u1·2⁶⁴ + u0) / d` and its remainder, for a normalized `d` with
/// reciprocal `v` and `u1 < d` (so the quotient fits one limb).
#[inline(always)]
pub(crate) const fn div_2by1(u1: u64, u0: u64, d: u64, v: u64) -> (u64, u64) {
    debug_assert!(d >> 63 == 1 && u1 < d);
    // No overflow: u1·(v + 2⁶⁴) + u0 < 2¹²⁸ because u1 < d (see the paper).
    let p = (v as u128) * (u1 as u128) + (((u1 as u128) << 64) | u0 as u128);
    let mut q1 = ((p >> 64) as u64).wrapping_add(1);
    let q0 = p as u64;
    let mut r = u0.wrapping_sub(q1.wrapping_mul(d));
    if r > q0 {
        q1 = q1.wrapping_sub(1);
        r = r.wrapping_add(d);
    }
    if r >= d {
        q1 += 1;
        r -= d;
    }
    (q1, r)
}

/// The 256-bit product of two 128-bit numbers.
#[inline]
pub(crate) const fn mul_128x128(a: u128, b: u128) -> [u64; 4] {
    let (a0, a1) = (a as u64 as u128, a >> 64);
    let (b0, b1) = (b as u64 as u128, b >> 64);
    let p00 = a0 * b0;
    let p01 = a0 * b1;
    let p10 = a1 * b0;
    let p11 = a1 * b1;
    let mid = (p00 >> 64) + (p01 as u64 as u128) + (p10 as u64 as u128);
    let hi = (mid >> 64) + (p01 >> 64) + (p10 >> 64) + (p11 as u64 as u128);
    [
        p00 as u64,
        mid as u64,
        hi as u64,
        ((hi >> 64) + (p11 >> 64)) as u64,
    ]
}

/// The 192-bit product of a 128-bit number and a 64-bit one.
#[inline]
pub(crate) const fn mul_128x64(a: u128, b: u64) -> [u64; 3] {
    let lo = (a as u64 as u128) * (b as u128);
    let hi = (a >> 64) * (b as u128) + (lo >> 64);
    [lo as u64, hi as u64, (hi >> 64) as u64]
}

/// `⌊p / 10¹⁸⌋` and `p mod 10¹⁸` for a 256-bit `p`, or `None` if the
/// quotient does not fit 128 bits.
#[inline]
pub(crate) const fn div_by_scale(p: [u64; 4]) -> Option<(u128, u64)> {
    // The quotient is below 2¹²⁸ exactly when ⌊p / 2¹²⁸⌋ < 10¹⁸.
    if p[3] != 0 || p[2] >= SCALE {
        return None;
    }
    // Shift p and the divisor left by SCALE_SHIFT; the quotient is
    // unchanged and the remainder is shifted. The top limb of the shifted
    // number is below SCALE_NORM because p[2] < SCALE.
    let s = SCALE_SHIFT;
    let u2 = (p[2] << s) | (p[1] >> (64 - s));
    let u1 = (p[1] << s) | (p[0] >> (64 - s));
    let u0 = p[0] << s;
    let (q1, r) = div_2by1(u2, u1, SCALE_NORM, SCALE_RECIP);
    let (q0, r) = div_2by1(r, u0, SCALE_NORM, SCALE_RECIP);
    Some((((q1 as u128) << 64) | q0 as u128, r >> s))
}

/// `⌊m / 10¹⁸⌋` and `m mod 10¹⁸` for a 128-bit `m`.
#[inline]
pub(crate) const fn split_scale(m: u128) -> (u128, u64) {
    match div_by_scale([m as u64, (m >> 64) as u64, 0, 0]) {
        Some(qr) => qr,
        None => panic!("a 128-bit dividend has a 128-bit quotient"),
    }
}

/// The three limbs of `n` shifted left by `s` bits (`s < 64`), with the
/// bits shifted out of the top limb returned as a fourth.
#[inline]
const fn shl_192(n: [u64; 3], s: u32) -> [u64; 4] {
    if s == 0 {
        [n[0], n[1], n[2], 0]
    } else {
        [
            n[0] << s,
            (n[1] << s) | (n[0] >> (64 - s)),
            (n[2] << s) | (n[1] >> (64 - s)),
            n[2] >> (64 - s),
        ]
    }
}

/// The reciprocal of a normalized two-limb divisor `d` (top bit set):
/// `⌊(2¹⁹² − 1) / d⌋ − 2⁶⁴` (algorithm 6 of the paper).
///
/// It starts from the reciprocal of the top limb, which is never too
/// small, and takes off at most four as the low limb is accounted for:
/// `p` follows what the products with `d` leave below `2¹⁹²`.
#[inline]
pub(crate) const fn reciprocal_3by2(d: u128) -> u64 {
    let d1 = (d >> 64) as u64;
    let d0 = d as u64;
    let mut v = reciprocal(d1);
    let mut p = d1.wrapping_mul(v).wrapping_add(d0);
    if p < d0 {
        v -= 1;
        if p >= d1 {
            v -= 1;
            p -= d1;
        }
        p = p.wrapping_sub(d1);
    }
    let t = v as u128 * d0 as u128;
    let t1 = (t >> 64) as u64;
    p = p.wrapping_add(t1);
    if p < t1 {
        v -= 1;
        if ((p as u128) << 64) | (t as u64 as u128) >= d {
            v -= 1;
        }
    }
    v
}

/// `(u2·2¹²⁸ + u1·2⁶⁴ + u0) / d` and its remainder, for a normalized
/// 128-bit `d` (top bit set) with reciprocal `v` ([`reciprocal_3by2`]) and
/// `u2·2⁶⁴ + u1 < d`, so the quotient fits one limb.
#[inline(always)]
const fn div_3by2(u2: u64, u1: u64, u0: u64, d: u128, v: u64) -> (u64, u128) {
    let d1 = (d >> 64) as u64;
    let d0 = d as u64;
    let top = ((u2 as u128) << 64) | u1 as u128;
    debug_assert!(d >> 127 == 1 && top < d);
    // No overflow: (v + 2⁶⁴)·u2 + u1 < 2¹²⁸ because top < d (see the
    // paper).
    let q = v as u128 * u2 as u128 + top;
    let (mut q1, q0) = ((q >> 64) as u64, q as u64);
    // The remainder for the quotient q1 + 1, modulo 2¹²⁸.
    let r1 = u1.wrapping_sub(q1.wrapping_mul(d1));
    let mut r = (((r1 as u128) << 64) | u0 as u128)
        .wrapping_sub(d0 as u128 * q1 as u128)
        .wrapping_sub(d);
    q1 = q1.wrapping_add(1);
    // The candidate is often one too large and very rarely one too small;
    // the paper proves that it is never further off.
    if (r >> 64) as u64 >= q0 {
        q1 = q1.wrapping_sub(1);
        r = r.wrapping_add(d);
    }
    if r >= d {
        q1 += 1;
        r -= d;
    }
    (q1, r)
}

/// `⌊n / d⌋` and `n mod d` for a 192-bit `n` and a nonzero 128-bit `d`,
/// or `None` if the quotient does not fit 128 bits.
#[inline]
pub(crate) const fn div_192_by_128(n: [u64; 3], d: u128) -> Option<(u128, u128)> {
    debug_assert!(d != 0);
    if d >> 64 == 0 {
        let d = d as u64;
        // The quotient is below 2¹²⁸ exactly when ⌊n / 2¹²⁸⌋ < d.
        if n[2] >= d {
            return None;
        }
        let s = d.leading_zeros();
        let dn = d << s;
        let v = reciprocal(dn);
        // n[2] < d, so no bit leaves the shifted number and its top limb is
        // below dn.
        let u = shl_192(n, s);
        let (q1, r) = div_2by1(u[2], u[1], dn, v);
        let (q0, r) = div_2by1(r, u[0], dn, v);
        Some((((q1 as u128) << 64) | q0 as u128, (r >> s) as u128))
    } else {
        let s = d.leading_zeros();
        let dn = d << s;
        let v = reciprocal_3by2(dn);
        // s < 64, so u[3] < 2ˢ ≤ 2⁶³ ≤ the top limb of dn: the first step's
        // top two limbs are below dn, and the second's are a remainder.
        let u = shl_192(n, s);
        let (q1, r) = div_3by2(u[3], u[2], u[1], dn, v);
        let (q0, r) = div_3by2((r >> 64) as u64, r as u64, u[0], dn, v);
        Some((((q1 as u128) << 64) | q0 as u128, r >> s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `n` generated cases, or a few hundred under Miri, which runs this
    /// module some thousand times slower and has no `unsafe` code to check
    /// in it.
    const fn cases(n: u64) -> u64 {
        if cfg!(miri) { n / 1000 } else { n }
    }

    /// A small deterministic generator (SplitMix64).
    struct Rng(u64);

    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = self.0;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^ (z >> 31)
        }

        /// A number of a random bit length, so small and large values are
        /// both common.
        fn bits128(&mut self) -> u128 {
            let v = (u128::from(self.next()) << 64) | u128::from(self.next());
            let len = self.next() % 129;
            if len == 0 { 0 } else { v >> (128 - len) }
        }
    }

    #[test]
    fn scale_constants() {
        assert_eq!(SCALE, 10u64.pow(18));
        assert_eq!(SCALE_SHIFT, 4);
        assert_eq!(SCALE_NORM >> 63, 1);
        assert_eq!(POW10[18], SCALE);
        assert_eq!(POW10[0], 1);
        // The defining property of the reciprocal.
        let v = u128::from(SCALE_RECIP) + (1 << 64);
        assert_eq!(v, u128::MAX / u128::from(SCALE_NORM));
    }

    #[test]
    fn div_2by1_matches_u128_division() {
        let mut rng = Rng(1);
        for _ in 0..cases(200_000) {
            let d = rng.next() | (1 << 63);
            let v = reciprocal(d);
            let u1 = rng.next() % d;
            let u0 = rng.next();
            let n = (u128::from(u1) << 64) | u128::from(u0);
            let (q, r) = div_2by1(u1, u0, d, v);
            assert_eq!(u128::from(q), n / u128::from(d), "{n} / {d}");
            assert_eq!(u128::from(r), n % u128::from(d), "{n} % {d}");
        }
        // The edges: the largest dividend for a divisor, the smallest
        // and largest normalized divisors.
        for d in [
            1u64 << 63,
            (1 << 63) + 1,
            u64::MAX - 1,
            u64::MAX,
            SCALE_NORM,
        ] {
            let v = reciprocal(d);
            for (u1, u0) in [(d - 1, u64::MAX), (0, 0), (0, d - 1), (0, d), (d - 1, 0)] {
                let n = (u128::from(u1) << 64) | u128::from(u0);
                let (q, r) = div_2by1(u1, u0, d, v);
                assert_eq!(u128::from(q), n / u128::from(d));
                assert_eq!(u128::from(r), n % u128::from(d));
            }
        }
    }

    fn to_u256_parts(p: [u64; 4]) -> (u128, u128) {
        (
            (u128::from(p[1]) << 64) | u128::from(p[0]),
            (u128::from(p[3]) << 64) | u128::from(p[2]),
        )
    }

    #[test]
    fn mul_128x128_against_schoolbook_halves() {
        let mut rng = Rng(2);
        for _ in 0..cases(100_000) {
            let (a, b) = (rng.bits128(), rng.bits128());
            let p = mul_128x128(a, b);
            let (lo, hi) = to_u256_parts(p);
            assert_eq!(lo, a.wrapping_mul(b));
            // The high half, from 64-bit halves and u128 arithmetic only.
            let (a0, a1) = (a & u128::from(u64::MAX), a >> 64);
            let (b0, b1) = (b & u128::from(u64::MAX), b >> 64);
            let cross = ((a0 * b0) >> 64)
                + ((a0 * b1) & u128::from(u64::MAX))
                + ((a1 * b0) & u128::from(u64::MAX));
            let want_hi = a1 * b1 + ((a0 * b1) >> 64) + ((a1 * b0) >> 64) + (cross >> 64);
            assert_eq!(hi, want_hi);
        }
        let p = mul_128x128(u128::MAX, u128::MAX);
        assert_eq!(to_u256_parts(p), (1, u128::MAX - 1));
    }

    #[test]
    fn mul_128x64_is_the_low_three_limbs() {
        let mut rng = Rng(3);
        for _ in 0..cases(100_000) {
            let (a, b) = (rng.bits128(), rng.next());
            let w = mul_128x128(a, u128::from(b));
            assert_eq!(w[3], 0);
            assert_eq!(mul_128x64(a, b), [w[0], w[1], w[2]]);
        }
    }

    #[test]
    fn div_by_scale_on_128_bit_dividends() {
        let mut rng = Rng(4);
        let s = u128::from(SCALE);
        for _ in 0..cases(200_000) {
            let m = rng.bits128();
            assert_eq!(split_scale(m), (m / s, (m % s) as u64));
        }
        for m in [0, 1, s - 1, s, s + 1, u128::MAX, u128::MAX - 1, 1 << 127] {
            assert_eq!(split_scale(m), (m / s, (m % s) as u64));
        }
    }

    #[test]
    fn div_by_scale_reconstructs_wide_dividends() {
        let mut rng = Rng(5);
        for _ in 0..cases(200_000) {
            let (a, b) = (rng.bits128(), rng.bits128());
            let p = mul_128x128(a, b);
            match div_by_scale(p) {
                Some((q, r)) => {
                    assert!(r < SCALE);
                    // q·10¹⁸ + r == p
                    let back = mul_128x64(q, SCALE);
                    let (lo, carry) = ((u128::from(back[1]) << 64) | u128::from(back[0]))
                        .overflowing_add(u128::from(r));
                    let hi = u128::from(back[2]) + u128::from(carry);
                    assert_eq!(to_u256_parts(p), (lo, hi));
                }
                None => {
                    // The quotient is at least 2¹²⁸: p ≥ 2¹²⁸·10¹⁸.
                    let (_, hi) = to_u256_parts(p);
                    assert!(hi >= u128::from(SCALE));
                }
            }
        }
    }

    #[test]
    fn div_192_by_128_reconstructs() {
        let mut rng = Rng(6);
        for i in 0..cases(300_000) {
            let n = [rng.next(), rng.next(), rng.next() >> (rng.next() % 64)];
            let mut d = rng.bits128();
            if i % 3 == 0 {
                d >>= 64;
            }
            if d == 0 {
                d = 1 + u128::from(rng.next() % 1000);
            }
            check_div(n, d);
        }
        // Divisors at the limb boundary and extreme dividends.
        let ds = [
            1,
            2,
            3,
            u128::from(u64::MAX),
            1 << 64,
            (1 << 64) + 1,
            u128::MAX,
            1 << 127,
            (1 << 127) - 1,
            u128::from(SCALE),
        ];
        let ns = [
            [0, 0, 0],
            [u64::MAX, u64::MAX, u64::MAX],
            [0, 0, 1],
            [u64::MAX, u64::MAX, 0],
            [1, 0, u64::MAX >> 1],
        ];
        for d in ds {
            for n in ns {
                check_div(n, d);
            }
        }
    }

    /// `a·b + c` as 256 bits, high half first.
    fn mul_add(a: u128, b: u128, c: u128) -> (u128, u128) {
        let (lo, hi) = to_u256_parts(mul_128x128(a, b));
        let (lo, carry) = lo.overflowing_add(c);
        (hi + u128::from(carry), lo)
    }

    /// Two-limb divisors where the reciprocal needs its corrections: the
    /// smallest and largest top limbs with the smallest and largest low
    /// ones.
    fn edge_divisors() -> Vec<u128> {
        let limbs = |top: &[u64], low: &[u64]| -> Vec<u128> {
            top.iter()
                .flat_map(|&d1| {
                    low.iter()
                        .map(move |&d0| (u128::from(d1) << 64) | u128::from(d0))
                })
                .collect()
        };
        let low = [
            0,
            1,
            2,
            1 << 63,
            (1 << 63) + 1,
            u64::MAX - (1 << 10),
            u64::MAX - 2,
            u64::MAX - 1,
            u64::MAX,
        ];
        let top = [
            1 << 63,
            (1 << 63) + 1,
            (1 << 63) + (1 << 62),
            u64::MAX - 1,
            u64::MAX,
        ];
        limbs(&top, &low)
    }

    #[test]
    fn reciprocal_3by2_is_the_defined_quotient() {
        // (v + 2⁶⁴)·d ≤ 2¹⁹² − 1 < (v + 2⁶⁴ + 1)·d, and how many units the
        // corrections took off the top limb's reciprocal.
        let mut taken = [0u32; 5];
        let mut check = |d: u128| {
            let v = reciprocal_3by2(d);
            let w = u128::from(v) + (1 << 64);
            let limit = u128::from(u64::MAX);
            assert!(mul_add(w, d, 0).0 <= limit, "{d:#x}: {v:#x} is too large");
            assert!(
                mul_add(w + 1, d, 0).0 > limit,
                "{d:#x}: {v:#x} is too small"
            );
            taken[(reciprocal((d >> 64) as u64) - v) as usize] += 1;
        };
        for d in edge_divisors() {
            check(d);
        }
        let mut rng = Rng(7);
        for _ in 0..cases(200_000) {
            let d = (u128::from(rng.next()) << 64) | u128::from(rng.next());
            check(d | 1 << 127);
        }
        // Divisors just past a power of two take the most off.
        for i in 0..cases(20_000) {
            let d0 = u64::MAX - rng.next() % (i + 1);
            check((1 << 127) | u128::from(rng.next() % (i + 1)) << 64 | u128::from(d0));
        }
        assert!(taken.iter().all(|&n| n > 0), "{taken:?}");
    }

    /// The candidate digit of a step is adjusted down, up or not at all:
    /// every way is reached, and the digit and remainder are exact.
    #[test]
    fn div_3by2_adjusts_both_ways() {
        let (mut down, mut up, mut exact) = (0, 0, 0);
        let mut check = |u2: u64, u1: u64, u0: u64, d: u128| {
            let top = (u128::from(u2) << 64) | u128::from(u1);
            if top >= d {
                return;
            }
            let v = reciprocal_3by2(d);
            let (q, r) = div_3by2(u2, u1, u0, d, v);
            assert!(r < d);
            // q·d + r is the dividend.
            assert_eq!(
                mul_add(u128::from(q), d, r),
                (u128::from(u2), (u128::from(u1) << 64) | u128::from(u0)),
                "{u2} {u1} {u0} / {d}"
            );
            let candidate = ((u128::from(v) * u128::from(u2) + top) >> 64) + 1;
            match i128::from(q) - candidate as i128 {
                -1 => down += 1,
                0 => exact += 1,
                1 => up += 1,
                n => panic!("the candidate was off by {n}"),
            }
        };
        for d in edge_divisors() {
            let (d1, d0) = ((d >> 64) as u64, d as u64);
            for u2 in [0, 1, d1 / 2, d1 - 2, d1 - 1, d1] {
                for u1 in [
                    0,
                    1,
                    1 << 63,
                    d0.wrapping_sub(2),
                    d0.wrapping_sub(1),
                    u64::MAX - 1,
                    u64::MAX,
                ] {
                    for u0 in [0, 1, d0, u64::MAX] {
                        check(u2, u1, u0, d);
                    }
                }
            }
        }
        let mut rng = Rng(8);
        for _ in 0..cases(200_000) {
            let d = (u128::from(rng.next()) << 64 | u128::from(rng.next())) | 1 << 127;
            let top = (u128::from(rng.next()) << 64 | u128::from(rng.next())) % d;
            check((top >> 64) as u64, top as u64, rng.next(), d);
        }
        assert!(down > 0 && up > 0 && exact > 0, "{down} {up} {exact}");
    }

    fn check_div(n: [u64; 3], d: u128) {
        match div_192_by_128(n, d) {
            Some((q, r)) => {
                assert!(r < d, "{n:?} / {d}: remainder {r}");
                // q·d + r == n, as 256-bit numbers.
                let w = mul_128x128(q, d);
                let (lo, carry) = ((u128::from(w[1]) << 64) | u128::from(w[0])).overflowing_add(r);
                let hi = ((u128::from(w[3]) << 64) | u128::from(w[2])) + u128::from(carry);
                assert_eq!(hi, u128::from(n[2]), "{n:?} / {d}");
                assert_eq!(
                    lo,
                    (u128::from(n[1]) << 64) | u128::from(n[0]),
                    "{n:?} / {d}"
                );
            }
            None => {
                // The quotient does not fit: n ≥ d·2¹²⁸, so d is one limb
                // and n[2] ≥ d.
                assert!(d >> 64 == 0 && u128::from(n[2]) >= d, "{n:?} / {d}");
            }
        }
    }
}
