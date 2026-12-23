//! The conditions of a refinement (§5.5).

use super::look::{Base, Refined};
use super::number::{self, OutOfRange, int_as_decimal, int_as_float};
use super::read::{Meaning, Meanings};
use super::report;
use super::tree::{At, Tree};
use crate::ty::{Condition, FloatBits, Number, Types};
use ryo_base::{Code, Diagnostic, codes};
use ryo_syntax::kinds::SyntaxKind;

/// What the ranges of a type leave of its values: from `low` to `high`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Limits {
    low: Option<Number>,
    high: Option<Number>,
    inclusive: bool,
}

impl Limits {
    /// Those of a type without conditions. No count lies below 0.
    pub(super) const fn none(base: Base) -> Limits {
        let low = match base {
            Base::Str | Base::Bytes | Base::List | Base::Map => Some(Number::Int(0)),
            _ => None,
        };
        Limits {
            low,
            high: None,
            inclusive: true,
        }
    }

    /// What a condition leaves of them. Only ranges and counts take
    /// something away here.
    pub(super) fn with(self, condition: &Condition) -> Limits {
        let (low, high, inclusive) = match *condition {
            Condition::Range {
                low,
                high,
                inclusive,
            } => (low, high, inclusive),
            Condition::Count {
                low,
                high,
                inclusive,
            } => (low.map(Number::Int), high.map(Number::Int), inclusive),
            _ => return self,
        };
        let low = self.low.max(low);
        let (high, inclusive) = match (self.high, high) {
            (None, _) => (high, inclusive),
            (own, None) => (own, self.inclusive),
            (Some(own), Some(new)) => match own.cmp(&new) {
                std::cmp::Ordering::Less => (self.high, self.inclusive),
                std::cmp::Ordering::Equal => (high, self.inclusive && inclusive),
                std::cmp::Ordering::Greater => (high, inclusive),
            },
        };
        Limits {
            low,
            high,
            inclusive,
        }
    }

    fn is_empty(self) -> bool {
        match (self.low, self.high) {
            (Some(low), Some(high)) => low > high || low == high && !self.inclusive,
            _ => false,
        }
    }
}

/// The code of the rule about ranges of a type, if it can have one.
const fn range_code(base: Base) -> Option<Code> {
    Some(match base {
        Base::Int | Base::Decimal | Base::Float | Base::Duration => codes::TYP0012,
        Base::Str => codes::TYP0014,
        Base::Bytes => codes::TYP0016,
        Base::List | Base::Map => codes::TYP0017,
        Base::Other | Base::Broken => return None,
    })
}

/// Reads the conditions that stand after a type. One that is refused is left
/// out, and the others stay.
pub(super) fn conditions(
    tree: &Tree<'_>,
    names: &dyn Meanings,
    list: At,
    of: Refined,
    types: &mut Types,
    reports: &mut Vec<Diagnostic>,
) -> Vec<Condition> {
    use SyntaxKind as K;
    let mut found: Vec<Condition> = Vec::new();
    let mut limits = of.limits;
    let (mut range, mut scale, mut pattern) = (None, None, None);
    for at in tree.children(list) {
        let (first, code) = match tree.kind(at) {
            K::RANGE_SPEC => (&mut range, range_code(of.base)),
            K::REGEX => (&mut pattern, Some(codes::TYP0015)),
            K::REFINE_ARG if tree.word(at + 1) == "scale" => (&mut scale, Some(codes::TYP0013)),
            K::REFINE_ARG => {
                if tree.kind(at + 1) != K::ERROR {
                    let label = tree.span(at + 1);
                    reports.push(report::no_condition(label, tree.word(at + 1)));
                }
                continue;
            }
            _ => continue,
        };
        let span = tree.span(at);
        let Some(code) = code else {
            reports.push(report::no_range(span));
            continue;
        };
        if let Some(first) = *first {
            reports.push(report::condition_twice(code, span, first));
            continue;
        }
        *first = Some(span);
        let condition = match tree.kind(at) {
            K::RANGE_SPEC => {
                let Some(condition) = read_range(tree, at, of.base, code, reports) else {
                    continue;
                };
                let left = limits.with(&condition);
                if left.is_empty() {
                    let alone = Limits::none(of.base).with(&condition).is_empty();
                    reports.push(report::empty_range(code, span, alone));
                    continue;
                }
                limits = left;
                condition
            }
            K::REGEX if of.base == Base::Str => {
                let pattern = ryo_syntax::lex::regex_value(tree.word(at));
                Condition::Pattern(types.name(&pattern))
            }
            K::REGEX => {
                reports.push(report::pattern_on_other(span));
                continue;
            }
            _ if of.base != Base::Decimal => {
                reports.push(report::scale_on_other(span));
                continue;
            }
            _ => match read_scale(tree, at) {
                Some(scale) => Condition::Scale(scale),
                None => {
                    let value = tree.after(at, K::COLON).unwrap_or(at);
                    // A name that means nothing has its report.
                    let is_name = matches!(tree.kind(value), K::LOWER | K::UPPER);
                    let is_unknown = is_name
                        && names.meaning(tree.start(value), tree.word(value)) == Meaning::Error;
                    if tree.kind(value) != K::ERROR && !is_unknown {
                        reports.push(report::no_scale(tree.span(value)));
                    }
                    continue;
                }
            },
        };
        found.push(condition);
    }
    found
}

/// The digits after the point that `scale:` allows.
fn read_scale(tree: &Tree<'_>, at: At) -> Option<u8> {
    let value = tree.after(at, SyntaxKind::COLON)?;
    let read = number::read(tree.kind(value), tree.word(value))?;
    match read {
        Ok(number::Number::Int(scale)) => u8::try_from(scale).ok().filter(|&scale| scale <= 18),
        _ => None,
    }
}

/// A side of a range.
enum Side {
    /// It is left out.
    Open,
    Bound(Number),
    /// It is no bound, and has its report.
    Wrong,
}

fn read_range(
    tree: &Tree<'_>,
    at: At,
    base: Base,
    code: Code,
    reports: &mut Vec<Diagnostic>,
) -> Option<Condition> {
    use SyntaxKind as K;
    let (mut low, mut high, mut sign) = (Side::Open, Side::Open, None);
    for one in tree.children(at) {
        match tree.kind(one) {
            K::DOT_DOT | K::DOT_DOT_LT => sign = Some(tree.kind(one)),
            _ => {
                let side = read_bound(tree, one, base, reports);
                *if sign.is_none() { &mut low } else { &mut high } = side;
            }
        }
    }
    let bound = |side| match side {
        Side::Open => Some(None),
        Side::Bound(bound) => Some(Some(bound)),
        Side::Wrong => None,
    };
    let (low, high) = (bound(low), bound(high));
    let is_exclusive = sign? == K::DOT_DOT_LT;
    let (low, high) = (low?, high?);
    // There is no bound to leave out. That a range has one bound at least is
    // the parser's to say.
    if high.is_none() && is_exclusive {
        reports.push(report::no_bound(code, tree.span(at)));
        return None;
    }
    let inclusive = !is_exclusive;
    let count = |bound: Number| match bound {
        Number::Int(count) => Some(count),
        _ => None,
    };
    Some(match base {
        Base::Str | Base::Bytes | Base::List | Base::Map => Condition::Count {
            low: low.and_then(count),
            high: high.and_then(count),
            inclusive,
        },
        _ => Condition::Range {
            low,
            high,
            inclusive,
        },
    })
}

fn read_bound(tree: &Tree<'_>, at: At, base: Base, reports: &mut Vec<Diagnostic>) -> Side {
    use SyntaxKind as K;
    let negative = tree.kind(at) == K::BOUND && tree.kind(at + 1) == K::MINUS;
    let literal = match tree.kind(at) {
        K::ERROR => return Side::Wrong,
        K::BOUND => tree.children(at).last().unwrap_or(at),
        _ => at,
    };
    let kind = tree.kind(literal);
    let fits = match base {
        Base::Int => matches!(kind, K::INT | K::SIZE),
        Base::Decimal => matches!(kind, K::INT | K::DECIMAL),
        Base::Float => matches!(kind, K::INT | K::DECIMAL | K::FLOAT),
        Base::Duration => kind == K::DURATION,
        Base::Str | Base::Bytes | Base::List | Base::Map => kind == K::INT && !negative,
        Base::Other | Base::Broken => false,
    };
    if !fits {
        if kind != K::ERROR {
            reports.push(report::wrong_bound(tree.span(at), base));
        }
        return Side::Wrong;
    }
    let value = match read_value(tree, literal, base) {
        Ok(value) => value,
        Err(why) => {
            reports.push(report::out_of_range(tree.span(literal), why));
            return Side::Wrong;
        }
    };
    let sign = |value: i64| if negative { -value } else { value };
    let value = match value {
        number::Number::Int(value) | number::Number::Size(value) => match base {
            Base::Decimal => Some(Number::Decimal(int_as_decimal(sign(value)))),
            Base::Float => FloatBits::new(int_as_float(sign(value))).map(Number::Float),
            _ => Some(Number::Int(sign(value))),
        },
        number::Number::Decimal(value) => {
            Some(Number::Decimal(if negative { -value } else { value }))
        }
        number::Number::Float(value) => {
            FloatBits::new(if negative { -value } else { value }).map(Number::Float)
        }
        number::Number::Duration(value) => Some(Number::Duration(sign(value))),
    };
    value.map_or(Side::Wrong, Side::Bound)
}

/// The value of a literal as a bound of a type. A `DECIMAL` that bounds a
/// `float` has to be one, and is then rounded once.
fn read_value(tree: &Tree<'_>, at: At, base: Base) -> Result<number::Number, OutOfRange> {
    let read = |kind| number::read(kind, tree.word(at)).unwrap_or(Err(OutOfRange::Int));
    let value = read(tree.kind(at))?;
    match (value, base) {
        (number::Number::Decimal(_), Base::Float) => read(SyntaxKind::FLOAT),
        _ => Ok(value),
    }
}
