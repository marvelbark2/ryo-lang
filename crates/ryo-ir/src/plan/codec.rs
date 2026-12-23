//! Codec programs.

use ryo_plan::codec::{Case, Check, CodecPlan, Field, Limit, Node, Number, Presence, Shape};

use super::pack::{bodies, choices, records};
use crate::lir::wire::{Bytes, Malformed, Wire, put_uint};

bodies! {
    CodecPlan { place, nodes }
}

records! {
    Node { ty, shape, checks }
    Field { name, field, node, presence }
    Case { name, fields }
}

choices! {
    Shape, "shape of a codec node" {
        0 Leaf,
        1 Id(table),
        2 List(node),
        3 Map { key, value },
        4 Record(fields),
        5 Enum(cases),
        6 Error { name, status, fields },
        7 Program(codec),
    }
    Presence, "presence of a field" {
        0 Required,
        1 Optional,
        2 Default(value),
    }
    Check, "check of a codec node" {
        0 Limit(limit),
        1 Pattern(pattern),
        2 Require { test, message },
    }
    Limit, "limit" {
        0 Range { low, high, below },
        1 Count { low, high },
        2 Scale(digits),
    }
}

/// The bits of a `float` have no small numbers to make short.
impl<'a> Wire<'a> for Number {
    fn put(&self, out: &mut Vec<u8>) {
        match self {
            Number::Int(n) => {
                put_uint(out, 0);
                n.put(out);
            }
            Number::Decimal(n) => {
                put_uint(out, 1);
                n.put(out);
            }
            Number::Float(bits) => {
                put_uint(out, 2);
                out.extend_from_slice(&bits.to_le_bytes());
            }
            Number::Duration(n) => {
                put_uint(out, 3);
                n.put(out);
            }
        }
    }

    fn get(b: &mut Bytes<'a>) -> Result<Number, Malformed> {
        match b.uint()? {
            0 => i64::get(b).map(Number::Int),
            1 => i128::get(b).map(Number::Decimal),
            2 => Ok(Number::Float(u64::from_le_bytes(b.array()?))),
            3 => i64::get(b).map(Number::Duration),
            found => Err(Malformed::BadCase {
                what: "number",
                found,
            }),
        }
    }
}
