//! Numbers: exact `int` and `decimal` arithmetic, IEEE `float`, and the
//! conversions between them (§6.4, §6.5, §6.6, §6.10; task T-RT-04).
//!
//! - [`int`]: checked 64-bit integer operations (§6.4). Dividing two
//!   `int`s with `/` gives a `decimal` ([`int::div_to_decimal`]).
//! - [`decimal`]: the operators on [`Decimal`], the signed 128-bit count
//!   of 10⁻¹⁸ fixed by the T-RT-01 contract (§6.5). [`Decimal::round`]
//!   rounds with any [`Rounding`] mode; [`Decimal::floor`],
//!   [`Decimal::ceil`] and [`Decimal::trunc`] round to a whole number
//!   (§26.3).
//! - [`float`]: the IEEE 754 operations and the value each yields (§6.6).
//! - The text form of a `decimal` (module `text`): its
//!   [`Display`](core::fmt::Display) and [`FromStr`](core::str::FromStr),
//!   [`decimal::parse`] and [`Decimal::fixed`].
//! - Conversions: [`int::to_decimal`] (exact), [`int::to_float`] and
//!   [`Decimal::to_f64`] (the nearest binary64, ties to even).
//! - The numeric rows of §6.10: [`result_type`] says which operand types
//!   combine and what they yield; [`binary`] and [`negate`] evaluate on a
//!   [`Num`], converting an `int` beside a `decimal` (§6.5(5)).
//!
//! # Faults
//!
//! An operation that can fault returns `Result<_, NumFault>`.
//! [`NumFault`] has exactly the two faults of §6.4 and §6.5, `overflow` and
//! `division_by_zero`; [`NumFault::fault`] turns one into the
//! [`Fault`] a native reports. `float` operations never fault.
//!
//! # Invariants
//!
//! - Every `i128` is a valid `decimal` (T-RT-01), so the range is
//!   `Decimal::MIN..=Decimal::MAX`, `±(2¹²⁷ units)`, about `±1.7 × 10²⁰`.
//!   No operation here wraps, saturates or panics: a result outside the
//!   range is `overflow`.
//! - Multiplication and division are correctly rounded: the result is the
//!   exact product or quotient rounded once, half to even, to 18 places.
//!   No intermediate step rounds. `tests/num_property.rs` checks this
//!   against arbitrary-precision arithmetic.
//! - Nothing here allocates. Multiplication and division use fixed-size
//!   limb arrays on the stack; printing and the slow path of
//!   [`Decimal::to_f64`] use a 48-byte stack buffer.
//!
//! # Design note
//!
//! `decimal` multiplication forms the exact 256-bit product and divides it
//! by 10¹⁸ with the scale's precomputed reciprocal (Möller and Granlund's
//! division by an invariant integer): two multiplications per 64-bit
//! quotient limb and no hardware division. Division forms the 188-bit
//! dividend `|a|·10¹⁸` and divides it by `|b|` one limb at a time. The
//! remainder of either division decides the rounding, so the last digit is
//! exact by construction. The details are in `wide.rs` and [`decimal`].
//!
//! ## Alternatives rejected
//!
//! - **`std::ops` traits on [`Decimal`]**: an operator that can fault would
//!   have to panic or wrap, and every caller (the interpreter, the native
//!   tier, the standard library) must turn the fault into a Ryo fault
//!   instead. The operations return `Result`.
//! - **Returning [`Fault`] from each operation**: a `Fault` carries a
//!   `Cow` message and is several words; [`NumFault`] is one byte and is
//!   turned into a `Fault` only on the failing path.
//! - **Dividing the product by 10¹⁸ with `u128` division, limb by limb**:
//!   the compiler turns each 128-bit division by the constant into a
//!   multiply-high sequence of four 64-bit multiplications, because it
//!   cannot know that the running remainder is below the divisor. The
//!   reciprocal step relies on that bound and takes two.
//! - **Bit-by-bit long division**: up to 188 iterations per division,
//!   several times the time budget of Annex C (C7).
//! - **Estimating the quotient in `f64` and correcting**: the correction
//!   step is where the last digit goes wrong, which is the risk the plan
//!   names; integer division with an exact remainder has no such step.
//! - **A variable-scale decimal (as in `rust_decimal`) or a big-integer
//!   crate**: a different value model (§6.5(1) fixes 18 places and 128
//!   bits), and an allocation or a wider value per operation.
//! - **Taking the `/` result in the remainder**: see [`decimal`], "The
//!   remainder's quotient".
//! - **Printing all 18 places by default**: `2.5` would print as
//!   `2.500000000000000000`. The shortest exact form reads back as the
//!   same value; [`Decimal::fixed`] prints a fixed number of places.
//! - **A lenient parser** (`+`, `_`, exponents, surrounding spaces, more
//!   than 18 places rounded): the runtime text form promises the least;
//!   codecs that accept more (§24) normalise before calling [`decimal::parse`].

#![warn(missing_docs)]

pub mod decimal;
pub mod float;
pub mod int;
mod text;
mod wide;

pub use text::{Fixed, ParseDecimalError};

use core::fmt;

use crate::abi::{Fault, FaultKind};
use crate::layout::{Decimal, Scalar};

/// A fault of numeric arithmetic (§6.4, §6.5).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum NumFault {
    /// `overflow`: the result lies outside the range of its type.
    Overflow,
    /// `division_by_zero`: the divisor is zero.
    DivisionByZero,
}

impl NumFault {
    /// The fault's kind, which gives its `name` (§9.3).
    #[inline]
    pub const fn kind(self) -> FaultKind {
        match self {
            NumFault::Overflow => FaultKind::Overflow,
            NumFault::DivisionByZero => FaultKind::DivisionByZero,
        }
    }

    /// The fault's `message`.
    #[inline]
    pub const fn message(self) -> &'static str {
        match self {
            NumFault::Overflow => "the result is outside the range of its type",
            NumFault::DivisionByZero => "division by zero",
        }
    }

    /// The [`Fault`] a native reports. Allocation-free: the message is
    /// static.
    #[inline]
    pub fn fault(self) -> Fault {
        Fault::new(self.kind(), self.message())
    }
}

impl From<NumFault> for Fault {
    #[inline]
    fn from(f: NumFault) -> Fault {
        f.fault()
    }
}

impl fmt::Display for NumFault {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind().name(), self.message())
    }
}

/// A rounding mode of `round` (§26.3). The default is
/// [`Rounding::HalfEven`] (§6.5(7)).
///
/// "Up" and "down" are away from and toward zero; "ceiling" and "floor"
/// are toward positive and negative infinity; the `Half*` modes round to
/// the nearer neighbour and differ only on an exact tie. These are the
/// meanings the names have in IEEE 754-2008 and in Java's `RoundingMode`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Rounding {
    /// `half_even`: a tie goes to the even neighbour.
    #[default]
    HalfEven,
    /// `half_up`: a tie goes away from zero.
    HalfUp,
    /// `half_down`: a tie goes toward zero.
    HalfDown,
    /// `up`: away from zero.
    Up,
    /// `down`: toward zero (truncation).
    Down,
    /// `ceiling`: toward positive infinity.
    Ceiling,
    /// `floor`: toward negative infinity.
    Floor,
}

impl Rounding {
    /// Every mode, in the order §26.3 lists them: a plain enum value's
    /// index (T-RT-01) if the standard library declares `Rounding` in that
    /// order.
    pub const ALL: [Rounding; 7] = [
        Rounding::HalfEven,
        Rounding::HalfUp,
        Rounding::HalfDown,
        Rounding::Up,
        Rounding::Down,
        Rounding::Ceiling,
        Rounding::Floor,
    ];

    /// The case's name in Ryo.
    pub const fn name(self) -> &'static str {
        match self {
            Rounding::HalfEven => "half_even",
            Rounding::HalfUp => "half_up",
            Rounding::HalfDown => "half_down",
            Rounding::Up => "up",
            Rounding::Down => "down",
            Rounding::Ceiling => "ceiling",
            Rounding::Floor => "floor",
        }
    }

    /// The mode at `index` in [`Rounding::ALL`].
    pub const fn from_index(index: u32) -> Option<Rounding> {
        if (index as usize) < Rounding::ALL.len() {
            Some(Rounding::ALL[index as usize])
        } else {
            None
        }
    }

    /// The mode's index in [`Rounding::ALL`].
    pub const fn index(self) -> u32 {
        self as u32
    }
}

/// A numeric type of §6.10.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum NumType {
    /// `int`.
    Int,
    /// `decimal`.
    Decimal,
    /// `float`.
    Float,
}

/// A value of a numeric type.
///
/// The derived `PartialEq` compares a `float` by IEEE equality; §6.3's
/// equality is T-RT-03's.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Num {
    /// An `int`.
    Int(i64),
    /// A `decimal`.
    Decimal(Decimal),
    /// A `float`.
    Float(f64),
}

impl Num {
    /// The value's type.
    #[inline]
    pub const fn ty(self) -> NumType {
        match self {
            Num::Int(_) => NumType::Int,
            Num::Decimal(_) => NumType::Decimal,
            Num::Float(_) => NumType::Float,
        }
    }

    /// The number held by a scalar, if it is one.
    #[inline]
    pub const fn from_scalar(s: Scalar) -> Option<Num> {
        match s {
            Scalar::Int(v) => Some(Num::Int(v)),
            Scalar::Decimal(v) => Some(Num::Decimal(v)),
            Scalar::Float(v) => Some(Num::Float(v)),
            _ => None,
        }
    }
}

impl From<Num> for Scalar {
    #[inline]
    fn from(n: Num) -> Scalar {
        match n {
            Num::Int(v) => Scalar::Int(v),
            Num::Decimal(v) => Scalar::Decimal(v),
            Num::Float(v) => Scalar::Float(v),
        }
    }
}

/// A binary arithmetic operator of §6.10.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum BinOp {
    /// `+`.
    Add,
    /// `-`.
    Sub,
    /// `*`.
    Mul,
    /// `/`.
    Div,
    /// `%`.
    Rem,
}

impl BinOp {
    /// Every operator.
    pub const ALL: [BinOp; 5] = [BinOp::Add, BinOp::Sub, BinOp::Mul, BinOp::Div, BinOp::Rem];

    /// The operator as written.
    pub const fn symbol(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Rem => "%",
        }
    }
}

/// The type `left op right` yields under §6.10, or `None` where the
/// checker refuses the combination.
///
/// - `int` with `int`: `int`, except `/`, which yields `decimal` (§6.4(3)).
/// - `decimal` with `decimal`, or with an `int` on either side (the `int`
///   converts, §6.5(5)): `decimal`.
/// - `float` with `float`: `float`.
/// - `float` with `int` or `decimal`: `None` (§6.5(5)).
pub const fn result_type(op: BinOp, left: NumType, right: NumType) -> Option<NumType> {
    match (left, right) {
        (NumType::Int, NumType::Int) => Some(match op {
            BinOp::Div => NumType::Decimal,
            BinOp::Add | BinOp::Sub | BinOp::Mul | BinOp::Rem => NumType::Int,
        }),
        (NumType::Int | NumType::Decimal, NumType::Int | NumType::Decimal) => {
            Some(NumType::Decimal)
        }
        (NumType::Float, NumType::Float) => Some(NumType::Float),
        (NumType::Float, _) | (_, NumType::Float) => None,
    }
}

/// The `decimal` an `int` or `decimal` operand stands for (§6.5(5)).
#[inline]
const fn as_decimal(n: Num) -> Option<Decimal> {
    match n {
        Num::Int(v) => Some(int::to_decimal(v)),
        Num::Decimal(v) => Some(v),
        Num::Float(_) => None,
    }
}

/// Evaluates `left op right` under §6.10 (§6.4 to §6.6 give each row).
///
/// Returns `None` exactly where [`result_type`] does (a combination the
/// checker refuses; no compiled program evaluates one), otherwise the
/// value, of type [`result_type`], or its fault.
pub fn binary(op: BinOp, left: Num, right: Num) -> Option<Result<Num, NumFault>> {
    Some(match (left, right) {
        (Num::Int(a), Num::Int(b)) => match op {
            BinOp::Add => int::add(a, b).map(Num::Int),
            BinOp::Sub => int::sub(a, b).map(Num::Int),
            BinOp::Mul => int::mul(a, b).map(Num::Int),
            BinOp::Div => int::div_to_decimal(a, b).map(Num::Decimal),
            BinOp::Rem => int::rem(a, b).map(Num::Int),
        },
        (Num::Float(a), Num::Float(b)) => Ok(Num::Float(match op {
            BinOp::Add => float::add(a, b),
            BinOp::Sub => float::sub(a, b),
            BinOp::Mul => float::mul(a, b),
            BinOp::Div => float::div(a, b),
            BinOp::Rem => float::rem(a, b),
        })),
        _ => {
            let (a, b) = (as_decimal(left)?, as_decimal(right)?);
            match op {
                BinOp::Add => decimal::add(a, b),
                BinOp::Sub => decimal::sub(a, b),
                BinOp::Mul => decimal::mul(a, b),
                BinOp::Div => decimal::div(a, b),
                BinOp::Rem => decimal::rem(a, b),
            }
            .map(Num::Decimal)
        }
    })
}

/// Evaluates prefix `-x` (§6.10): the same type. `overflow` for the
/// smallest `int` and the smallest `decimal`; never a fault for `float`.
#[inline]
pub fn negate(x: Num) -> Result<Num, NumFault> {
    match x {
        Num::Int(v) => int::neg(v).map(Num::Int),
        Num::Decimal(v) => decimal::neg(v).map(Num::Decimal),
        Num::Float(v) => Ok(Num::Float(float::neg(v))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rounding_indices_round_trip() {
        for (i, m) in Rounding::ALL.into_iter().enumerate() {
            assert_eq!(m.index() as usize, i);
            assert_eq!(Rounding::from_index(i as u32), Some(m));
        }
        assert_eq!(Rounding::from_index(7), None);
        assert_eq!(Rounding::default(), Rounding::HalfEven);
    }

    #[test]
    fn faults_have_their_names() {
        assert_eq!(NumFault::Overflow.fault().kind.name(), "overflow");
        assert_eq!(
            Fault::from(NumFault::DivisionByZero).kind.name(),
            "division_by_zero"
        );
    }
}
