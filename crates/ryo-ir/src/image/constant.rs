//! Constants: values that the code names and the load makes once, frozen.
//!
//! A constant has a type and refers to earlier constants only, so the load
//! makes them in one pass, and nothing in the file is an address or an
//! offset into an object: a record states its fields, and where each lies is
//! known when the types are.
//!
//! ## Alternatives rejected
//!
//! - **The words of objects, laid out in the file** and only relocated: the
//!   layout would be part of the format, and with it the target. The load
//!   has to walk every constant for its descriptor anyway.
//! - **Constants as functions** that build them: a constant would have to be
//!   run and kept, which is what a top-level `let` is for.

use std::collections::HashSet;

use crate::lir::func::Signature;
use crate::lir::id::{ConstId, FuncId};
use crate::lir::rules::is_body;
use crate::lir::ty::{IdKey, Kind, TyRef, TypeTable};
use crate::lir::wire::{Bytes, Malformed, Wire, put_int, put_text, put_uint};

/// A constant.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Constant {
    /// Its type. For a record, a case, an error or a function value, the
    /// type of the object itself: the case and not the enum, the environment
    /// and not the function type.
    pub ty: TyRef,
    /// Its value.
    pub value: ConstValue,
}

/// The value of a constant.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum ConstValue {
    /// `null`, of a nullable type.
    Null,
    /// A `bool`.
    Bool(bool),
    /// An `int`, or an `id` whose key is one.
    Int(i64),
    /// A `decimal`: a count of 10⁻¹⁸.
    Decimal(i128),
    /// A `float`: its bits. Two constants with the bits of two different
    /// NaNs are two constants.
    Float(u64),
    /// A `time`: microseconds since 1970.
    Time(i64),
    /// A `date`: days since 1970.
    Date(i64),
    /// A `duration`: microseconds.
    Duration(i64),
    /// An `id` whose key is generated: a UUID as a number.
    Uuid(u128),
    /// A case of a plain enum: its number.
    Case(u32),
    /// A `str`, or an `id` whose key is one.
    Str(Box<str>),
    /// `bytes`.
    Bytes(Box<[u8]>),
    /// A list.
    List(Box<[ConstId]>),
    /// A map: keys and values in any order, and no constant twice as a key.
    /// Two constants can still be equal keys, as two records that write
    /// their fields in different orders. Only equality of values tells, which
    /// this crate has not, so whoever loads the image answers for them.
    Map(Box<[(ConstId, ConstId)]>),
    /// A record, a case or an error: its fields in the order of its type.
    /// `None` is an absent one.
    Object(Box<[Option<ConstId>]>),
    /// A function value without captures.
    Function(FuncId),
    /// A value of an opaque type, given as the text that whoever owns the
    /// type builds it from.
    FromText(Box<str>),
    /// The same, from a number: a `re` literal is that of its pattern.
    FromNumber(u64),
}

impl Constant {
    /// A constant of a type that is not nullable, or of a nullable one that
    /// is not null.
    pub fn new(ty: impl Into<TyRef>, value: ConstValue) -> Constant {
        Constant {
            ty: ty.into(),
            value,
        }
    }

    /// Whether the value is one of the type. `earlier` gives the type of a
    /// constant that comes before it, and `signature` that of a function.
    pub(crate) fn check<'s>(
        &self,
        types: &TypeTable,
        earlier: impl Fn(ConstId) -> Option<TyRef>,
        signature: impl Fn(FuncId) -> Option<&'s Signature>,
    ) -> Result<(), &'static str> {
        const WRONG: &str = "a constant that is no value of its type";
        const LATER: &str = "a constant that refers to a later one";
        let ensure = |ok: bool| if ok { Ok(()) } else { Err(WRONG) };
        let part = |k: ConstId, ty: TyRef| {
            let given = earlier(k).ok_or(LATER)?;
            ensure(types.accepts_use(ty, given))
        };
        let kind = types.kind(self.ty.ty).ok_or("a constant of no type")?;
        if self.value == ConstValue::Null {
            return ensure(self.ty.nullable);
        }
        let key = |want: fn(&Kind) -> bool| match kind {
            Kind::Id {
                key: IdKey::Declared(k),
                ..
            } => types.kind(*k).is_some_and(want),
            k => want(k),
        };
        match (&self.value, kind) {
            (ConstValue::Bool(_), Kind::Bool)
            | (ConstValue::Decimal(_), Kind::Decimal)
            | (ConstValue::Float(_), Kind::Float)
            | (ConstValue::Time(_), Kind::Time)
            | (ConstValue::Date(_), Kind::Date)
            | (ConstValue::Duration(_), Kind::Duration)
            | (ConstValue::Bytes(_), Kind::Bytes)
            | (
                ConstValue::Uuid(_),
                Kind::Id {
                    key: IdKey::Generated,
                    ..
                },
            )
            | (ConstValue::FromText(_) | ConstValue::FromNumber(_), Kind::Opaque { .. }) => Ok(()),
            (ConstValue::Int(_), _) => ensure(key(|k| matches!(k, Kind::Int))),
            (ConstValue::Str(_), _) => ensure(key(|k| matches!(k, Kind::Str))),
            (ConstValue::Case(n), Kind::PlainEnum { cases }) => ensure((*n as usize) < cases.len()),
            (ConstValue::List(items), Kind::List { elem }) => {
                items.iter().try_for_each(|k| part(*k, *elem))
            }
            (ConstValue::Map(entries), Kind::Map { key, value }) => {
                let mut keys = HashSet::with_capacity(entries.len());
                entries.iter().try_for_each(|(k, v)| {
                    if !keys.insert(*k) {
                        return Err("a map with one key twice");
                    }
                    part(*k, *key)?;
                    part(*v, *value)
                })
            }
            (
                ConstValue::Object(values),
                Kind::Record { fields, .. }
                | Kind::Case { fields, .. }
                | Kind::Error { fields, .. },
            ) => {
                ensure(values.len() == fields.len())?;
                values.iter().zip(fields).try_for_each(|(v, f)| match v {
                    Some(k) => part(*k, f.ty),
                    None => ensure(f.optional),
                })
            }
            (ConstValue::Function(f), Kind::Closure { function, captures }) => {
                let sig = signature(*f).ok_or("a function value of no function")?;
                let Some(Kind::Function { params, result }) = types.kind(*function) else {
                    return Err(WRONG);
                };
                ensure(captures.is_empty() && is_body(types, sig, self.ty.ty, params, *result))
            }
            _ => Err(WRONG),
        }
    }
}

fn put_wide(out: &mut Vec<u8>, v: u128) {
    out.extend_from_slice(&v.to_le_bytes());
}

/// The type, the number of the case, and what the case has. A `decimal` is
/// written as an integer where it fits one, which most do.
impl<'a> Wire<'a> for Constant {
    fn put(&self, out: &mut Vec<u8>) {
        self.ty.put(out);
        match &self.value {
            ConstValue::Null => out.push(0),
            ConstValue::Bool(b) => {
                out.push(1);
                b.put(out);
            }
            ConstValue::Int(n) => {
                out.push(2);
                put_int(out, *n);
            }
            ConstValue::Decimal(n) => match i64::try_from(*n) {
                Ok(n) => {
                    out.push(3);
                    put_int(out, n);
                }
                Err(_) => {
                    out.push(4);
                    put_wide(out, *n as u128);
                }
            },
            ConstValue::Float(bits) => {
                out.push(5);
                out.extend_from_slice(&bits.to_le_bytes());
            }
            ConstValue::Time(n) => {
                out.push(6);
                put_int(out, *n);
            }
            ConstValue::Date(n) => {
                out.push(7);
                put_int(out, *n);
            }
            ConstValue::Duration(n) => {
                out.push(8);
                put_int(out, *n);
            }
            ConstValue::Uuid(n) => {
                out.push(9);
                put_wide(out, *n);
            }
            ConstValue::Case(n) => {
                out.push(10);
                n.put(out);
            }
            ConstValue::Str(s) => {
                out.push(11);
                put_text(out, s);
            }
            ConstValue::Bytes(b) => {
                out.push(12);
                put_uint(out, b.len() as u64);
                out.extend_from_slice(b);
            }
            ConstValue::List(items) => {
                out.push(13);
                put_uint(out, items.len() as u64);
                items.iter().for_each(|k| k.put(out));
            }
            ConstValue::Map(entries) => {
                out.push(14);
                put_uint(out, entries.len() as u64);
                for (k, v) in entries {
                    k.put(out);
                    v.put(out);
                }
            }
            ConstValue::Object(fields) => {
                out.push(15);
                put_uint(out, fields.len() as u64);
                for f in fields {
                    put_uint(out, f.map_or(0, |k| u64::from(k.0) + 1));
                }
            }
            ConstValue::Function(f) => {
                out.push(16);
                f.put(out);
            }
            ConstValue::FromText(s) => {
                out.push(17);
                put_text(out, s);
            }
            ConstValue::FromNumber(n) => {
                out.push(18);
                put_uint(out, *n);
            }
        }
    }

    fn get(b: &mut Bytes<'a>) -> Result<Constant, Malformed> {
        let ty = TyRef::get(b)?;
        let value = match b.byte()? {
            0 => ConstValue::Null,
            1 => ConstValue::Bool(bool::get(b)?),
            2 => ConstValue::Int(b.int()?),
            3 => ConstValue::Decimal(i128::from(b.int()?)),
            4 => {
                let n = u128::from_le_bytes(b.array()?) as i128;
                if i64::try_from(n).is_ok() {
                    return Err(Malformed::Overlong);
                }
                ConstValue::Decimal(n)
            }
            5 => ConstValue::Float(u64::from_le_bytes(b.array()?)),
            6 => ConstValue::Time(b.int()?),
            7 => ConstValue::Date(b.int()?),
            8 => ConstValue::Duration(b.int()?),
            9 => ConstValue::Uuid(u128::from_le_bytes(b.array()?)),
            10 => ConstValue::Case(b.u32()?),
            11 => ConstValue::Str(b.text()?.into()),
            12 => {
                let n = b.count()?;
                ConstValue::Bytes(b.take(n)?.into())
            }
            13 => {
                let n = b.count()?;
                ConstValue::List((0..n).map(|_| ConstId::get(b)).collect::<Result<_, _>>()?)
            }
            14 => {
                let n = b.count()?;
                ConstValue::Map(
                    (0..n)
                        .map(|_| Ok((ConstId::get(b)?, ConstId::get(b)?)))
                        .collect::<Result<_, Malformed>>()?,
                )
            }
            15 => {
                let n = b.count()?;
                ConstValue::Object(
                    (0..n)
                        .map(|_| {
                            Ok(match b.uint()? {
                                0 => None,
                                n => Some(ConstId(
                                    u32::try_from(n - 1).map_err(|_| Malformed::TooLarge)?,
                                )),
                            })
                        })
                        .collect::<Result<_, Malformed>>()?,
                )
            }
            16 => ConstValue::Function(FuncId::get(b)?),
            17 => ConstValue::FromText(b.text()?.into()),
            18 => ConstValue::FromNumber(b.uint()?),
            n => {
                return Err(Malformed::BadCase {
                    what: "constant",
                    found: u64::from(n),
                });
            }
        };
        Ok(Constant { ty, value })
    }
}
