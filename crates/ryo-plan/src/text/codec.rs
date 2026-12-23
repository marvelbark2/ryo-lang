//! The text form of codec programs.

use core::fmt::{self, Display, Formatter};

use super::{Lines, by, quoted};
use crate::codec::{Boundary, Check, CodecPlan, Field, Limit, Number, Presence, Shape};

/// The units of a `decimal` in one.
const ONE: u128 = 1_000_000_000_000_000_000;

/// As it is written in the source, with what tells its type: `5`, `0.5d`,
/// `0.5f`, `60us`.
impl Display for Number {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Number::Int(n) => write!(f, "{n}"),
            Number::Decimal(n) => {
                let (sign, n) = (if *n < 0 { "-" } else { "" }, n.unsigned_abs());
                let digits = format!("{:018}", n % ONE);
                let digits = digits.trim_end_matches('0');
                let point = if digits.is_empty() { "" } else { "." };
                write!(f, "{sign}{}{point}{digits}d", n / ONE)
            }
            Number::Float(bits) => match f64::from_bits(*bits) {
                n if n.is_nan() => write!(f, "NaN({bits:#x})f"),
                n => write!(f, "{n:?}f"),
            },
            Number::Duration(n) => write!(f, "{n}us"),
        }
    }
}

impl Display for Limit {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        fn end(n: Option<impl Display>) -> impl Display {
            by(move |f| n.as_ref().map_or(Ok(()), |n| write!(f, "{n}")))
        }
        match self {
            Limit::Range { low, high, below } => {
                let sign = if *below { "..<" } else { ".." };
                write!(f, "range {}{sign}{}", end(*low), end(*high))
            }
            Limit::Count { low, high } => write!(f, "count {low}..{}", end(*high)),
            Limit::Scale(n) => write!(f, "scale {n}"),
        }
    }
}

impl Display for Boundary {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Boundary::Path => "path",
            Boundary::Query => "query",
            Boundary::Form => "form",
            Boundary::Environment => "environment",
            Boundary::Body => "body",
            Boundary::Message => "message",
            Boundary::Response => "response",
            Boundary::Client => "client",
            Boundary::Work => "work",
            Boundary::Topic => "topic",
            Boundary::Row => "row",
        })
    }
}

impl Lines<'_, '_> {
    fn fields(&mut self, fields: &[Field]) -> fmt::Result {
        fields.iter().try_for_each(|x| {
            let absent = by(|f| match x.presence {
                Presence::Required => Ok(()),
                Presence::Optional => f.write_str(", optional"),
                Presence::Default(d) => write!(f, ", default {d}"),
            });
            let (name, field, node) = (quoted(&x.name), x.field, x.node);
            self.line(format_args!("{name} .{field} = n{node}{absent}"))
        })
    }

    pub(super) fn codec_plan(&mut self, p: &CodecPlan) -> fmt::Result {
        for (n, node) in p.nodes.iter().enumerate() {
            let shape = by(|f| match &node.shape {
                Shape::Leaf => f.write_str("leaf"),
                Shape::Id(t) => write!(f, "id of {t}"),
                Shape::List(n) => write!(f, "list of n{n}"),
                Shape::Map { key, value } => write!(f, "map of n{key} to n{value}"),
                Shape::Record(_) => f.write_str("record"),
                Shape::Enum(_) => f.write_str("enum"),
                Shape::Error {
                    name,
                    status,
                    fields: _,
                } => write!(f, "error {} {status}", quoted(name)),
                Shape::Program(p) => write!(f, "as {p}"),
            });
            self.line(format_args!("n{n} {}: {shape}", node.ty))?;
            self.below(|out| {
                match &node.shape {
                    Shape::Record(fields) | Shape::Error { fields, .. } => out.fields(fields)?,
                    Shape::Enum(cases) => cases.iter().try_for_each(|c| {
                        out.line(format_args!("case {}", quoted(&c.name)))?;
                        out.below(|out| out.fields(&c.fields))
                    })?,
                    Shape::Leaf
                    | Shape::Id(_)
                    | Shape::List(_)
                    | Shape::Map { .. }
                    | Shape::Program(_) => {}
                }
                node.checks.iter().try_for_each(|c| match c {
                    Check::Limit(l) => out.line(l),
                    Check::Pattern(p) => out.line(format_args!("matches {p}")),
                    Check::Require { test, message } => {
                        out.line(format_args!("require {test} else {}", quoted(message)))
                    }
                })
            })?;
        }
        Ok(())
    }
}
