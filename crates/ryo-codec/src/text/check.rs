//! The refinements of a value (§5.5): the checks of a codec program that need
//! no Ryo code.
//!
//! A decoder that has read a value hands it to [`check`] as a [`Subject`],
//! with the node that it was read by. Every check of the node is tried, and
//! each that fails is told: a text can be too long and of the wrong form at
//! once. A `null` has nothing to check, so nobody asks.
//!
//! | Check | Code | Of |
//! |---|---|---|
//! | [`Limit::Range`] | `range` | the number, or the duration |
//! | [`Limit::Scale`] | `range` | the value of the `decimal`: `1.50` has one decimal place, *interim* |
//! | [`Limit::Count`] | `length` | the characters of a text, the bytes of a `bytes`, the elements of a list, the entries of a map |
//! | A pattern | `pattern` | the whole text |
//!
//! A NaN lies in no range, *interim*, not even in one without bounds. A check
//! that does not go with its value, or a pattern that the image does not
//! have, is the fault `internal`.
//!
//! # Alternatives rejected
//!
//! - **Stopping at the first that fails**: whoever filled in a form would be
//!   told of the second only after mending the first.
//! - **Checking the finished object**: the text or the number is at hand
//!   while it is read, and an object that is thrown away again would have
//!   been made for nothing.
//! - **Compiling the checks**: a match on three cases costs less than what
//!   surrounds it.

use std::cmp::Ordering;
use std::fmt;

use ryo_plan::codec::{Limit, Number};
use ryo_rt::abi::{Fault, FaultKind, NativeCx};
use ryo_rt::layout::Scalar;
use ryo_rt::text;
use ryo_rt::text::literal::Patterns;

use super::problems::{Code, Detail, Unit};
use super::program::{Condition, Node};

/// What of a value its checks look at.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Subject<'v> {
    /// A scalar.
    Scalar(Scalar),
    /// The text of a `str`, a `secret`, or of an `id` whose key is one.
    Text(&'v str),
    /// So many bytes, elements or entries.
    Count(usize, Unit),
}

/// Without the text: it can be a password.
impl fmt::Debug for Subject<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Subject::Scalar(s) => write!(f, "Scalar({s:?})"),
            Subject::Text(s) => write!(f, "Text({} bytes)", s.len()),
            Subject::Count(n, unit) => write!(f, "Count({n}, {unit:?})"),
        }
    }
}

/// A check that failed: its code, its place among the checks of the node, and
/// what a message is made of.
pub type Failed<'n> = (Code, u32, Detail<'n>);

/// Tries every check of `node` on `subject`, and tells `failed` of each that
/// does not hold (this module's notes).
pub fn check<'n>(
    cx: &NativeCx<'_, '_>,
    node: &'n Node,
    subject: Subject<'_>,
    mut failed: impl FnMut(Failed<'n>),
) -> Result<(), Fault> {
    for limited in &node.limits {
        let (code, unit, holds) = match &limited.condition {
            Condition::Limit(limit) => {
                let (code, unit, holds) = keeps(limit, subject)
                    .ok_or_else(|| internal("a limit does not go with its value"))?;
                (code, Detail::Limit(limit, unit), holds)
            }
            Condition::Pattern(id) => {
                let Subject::Text(text) = subject else {
                    return Err(internal("a pattern does not go with its value"));
                };
                let pattern = cx
                    .service::<Patterns>()
                    .ok_or_else(|| internal("the turn carries no patterns"))?
                    .get(id.0)
                    .ok_or_else(|| internal("the image has no such pattern"))?;
                (Code::Pattern, Detail::None, pattern.matches(text))
            }
        };
        if !holds {
            failed((code, limited.check, unit));
        }
    }
    Ok(())
}

fn internal(message: &'static str) -> Fault {
    Fault::new(FaultKind::Internal, message)
}

/// Whether `subject` keeps `limit`; `None` if it has nothing to compare.
fn keeps(limit: &Limit, subject: Subject<'_>) -> Option<(Code, Unit, bool)> {
    let range = |holds| Some((Code::Range, Unit::Characters, holds));
    match (*limit, subject) {
        (Limit::Range { low, high, below }, Subject::Scalar(value)) => {
            // A NaN is in no order, so it lies in no range, also in one
            // without bounds.
            let nan = matches!(value, Scalar::Float(x) if x.is_nan());
            let above = match low {
                None => true,
                Some(low) => order(low, value)?.is_some_and(Ordering::is_le),
            };
            let within = match high {
                None => true,
                Some(high) if below => order(high, value)? == Some(Ordering::Greater),
                Some(high) => order(high, value)?.is_some_and(Ordering::is_ge),
            };
            range(!nan && above && within)
        }
        (Limit::Scale(digits), Subject::Scalar(Scalar::Decimal(d))) => {
            // 18 digits stand after the point (§6.5).
            let unit = 10i64.pow(18u32.checked_sub(digits.into())?);
            range(match i64::try_from(d.0) {
                Ok(d) => d % unit == 0,
                Err(_) => d.0 % i128::from(unit) == 0,
            })
        }
        (Limit::Count { low, high }, _) => {
            let (count, unit) = match subject {
                Subject::Text(s) => (text::len(s) as u64, Unit::Characters),
                Subject::Count(n, unit) => (n as u64, unit),
                Subject::Scalar(_) => return None,
            };
            let holds = low <= count && high.is_none_or(|high| count <= high);
            Some((Code::Length, unit, holds))
        }
        _ => None,
    }
}

/// The order of a bound and a value, as [`f64::partial_cmp`] gives it; `None`
/// if they are not of one type.
fn order(bound: Number, value: Scalar) -> Option<Option<Ordering>> {
    Some(match (bound, value) {
        (Number::Int(a), Scalar::Int(b)) => Some(a.cmp(&b)),
        (Number::Decimal(a), Scalar::Decimal(b)) => Some(a.cmp(&b.0)),
        (Number::Duration(a), Scalar::Duration(b)) => Some(a.cmp(&b.0)),
        (Number::Float(a), Scalar::Float(b)) => f64::from_bits(a).partial_cmp(&b),
        _ => return None,
    })
}
