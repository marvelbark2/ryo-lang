//! How the parts of plans are packed: the macros by which the other modules
//! list fields and cases, and the forms of numbers, texts, lists and of what
//! may be absent.

use ryo_base::Position;
use ryo_plan::codec::Number;
use ryo_plan::common::{Content, DefaultValue, Isolation, Place, Setting, Signature, Ty, Verb};
use ryo_plan::id::{
    CodecId, ConstId, ContextId, EventId, FuncId, JobId, LetId, PatternId, PlanId, ResultId, SqlId,
    StatementId, TableId, TypeId,
};
use ryo_plan::route::{Invalid, RateLimit};
use ryo_plan::table::StoredDefault;

use crate::lir::wire::{Bytes, Malformed, Wire, put_int, put_text, put_uint};

/// A plan as the bytes of an entry.
pub(super) trait Body: Sized {
    /// Appends all but the signature, and gives that if there is one.
    fn put_body(&self, out: &mut Vec<u8>) -> Option<&Signature>;

    /// Reads one that has this signature, if such plans have any.
    fn get_body(b: &mut Bytes<'_>, signature: Signature) -> Result<Self, Malformed>;
}

/// Plans: the fields in the order of the bytes, and whether there is a
/// `signature`, which is not among the bytes.
macro_rules! bodies {
    ($($t:ident { $($field:ident),* $(; $signature:ident)? })*) => {$(
        impl $crate::plan::pack::Body for $t {
            fn put_body(&self, out: &mut Vec<u8>) -> Option<&ryo_plan::common::Signature> {
                let $t { $($field,)* $($signature)? } = self;
                $($crate::lir::wire::Wire::put($field, out);)*
                [$($signature)?].into_iter().next()
            }

            fn get_body(
                b: &mut $crate::lir::wire::Bytes<'_>,
                _signature: ryo_plan::common::Signature,
            ) -> Result<$t, $crate::lir::wire::Malformed> {
                Ok($t {
                    $($field: $crate::lir::wire::Wire::get(b)?,)*
                    $($signature: _signature)?
                })
            }
        }
    )*};
}

/// Structs: the fields in the order of the bytes.
macro_rules! records {
    ($($t:ident { $($field:ident),* })*) => {$(
        impl<'a> $crate::lir::wire::Wire<'a> for $t {
            fn put(&self, out: &mut Vec<u8>) {
                let $t { $($field),* } = self;
                $($crate::lir::wire::Wire::put($field, out);)*
            }

            fn get(
                b: &mut $crate::lir::wire::Bytes<'a>,
            ) -> Result<$t, $crate::lir::wire::Malformed> {
                Ok($t { $($field: $crate::lir::wire::Wire::get(b)?,)* })
            }
        }
    )*};
}

/// Enums: for each case its number and its fields. The fields of a tuple have
/// names here too.
macro_rules! choices {
    ($($t:ident, $what:literal {
        $($number:literal $case:ident $(($($x:ident),*))? $({ $($y:ident),* })?,)*
    })*) => {$(
        impl<'a> $crate::lir::wire::Wire<'a> for $t {
            fn put(&self, out: &mut Vec<u8>) {
                match self {
                    $($t::$case $(($($x),*))? $({ $($y),* })? => {
                        $crate::lir::wire::put_uint(out, $number);
                        $($($crate::lir::wire::Wire::put($x, out);)*)?
                        $($($crate::lir::wire::Wire::put($y, out);)*)?
                    })*
                }
            }

            fn get(
                b: &mut $crate::lir::wire::Bytes<'a>,
            ) -> Result<$t, $crate::lir::wire::Malformed> {
                match b.uint()? {
                    $($number => {
                        $($(let $x = $crate::lir::wire::Wire::get(b)?;)*)?
                        $($(let $y = $crate::lir::wire::Wire::get(b)?;)*)?
                        Ok($t::$case $(($($x),*))? $({ $($y),* })?)
                    })*
                    found => Err($crate::lir::wire::Malformed::BadCase { what: $what, found }),
                }
            }
        }
    )*};
}

pub(super) use {bodies, choices, records};

macro_rules! indices {
    ($($t:ident)*) => {$(
        impl<'a> Wire<'a> for $t {
            fn put(&self, out: &mut Vec<u8>) {
                self.0.put(out);
            }

            fn get(b: &mut Bytes<'a>) -> Result<$t, Malformed> {
                b.u32().map($t)
            }
        }
    )*};
}

indices! {
    TypeId FuncId ConstId LetId ContextId PatternId PlanId TableId SqlId
    CodecId StatementId ResultId JobId EventId
}

/// Numbers without a sign, of which the reader refuses one that is too large.
macro_rules! unsigned {
    ($($t:ident)*) => {$(
        impl<'a> Wire<'a> for $t {
            fn put(&self, out: &mut Vec<u8>) {
                put_uint(out, u64::from(*self));
            }

            fn get(b: &mut Bytes<'a>) -> Result<$t, Malformed> {
                $t::try_from(b.uint()?).map_err(|_| Malformed::TooLarge)
            }
        }
    )*};
}

unsigned! { u8 u16 u64 }

impl<'a> Wire<'a> for i64 {
    fn put(&self, out: &mut Vec<u8>) {
        put_int(out, *self);
    }

    fn get(b: &mut Bytes<'a>) -> Result<i64, Malformed> {
        b.int()
    }
}

/// The sign is the lowest bit, as in an `i64`. The lower half comes first.
impl<'a> Wire<'a> for i128 {
    fn put(&self, out: &mut Vec<u8>) {
        let v = ((self << 1) ^ (self >> 127)) as u128;
        put_uint(out, v as u64);
        put_uint(out, (v >> 64) as u64);
    }

    fn get(b: &mut Bytes<'a>) -> Result<i128, Malformed> {
        let low = u128::from(b.uint()?);
        let v = low | u128::from(b.uint()?) << 64;
        Ok(((v >> 1) as i128) ^ -((v & 1) as i128))
    }
}

impl<'a> Wire<'a> for Box<str> {
    fn put(&self, out: &mut Vec<u8>) {
        put_text(out, self);
    }

    fn get(b: &mut Bytes<'a>) -> Result<Box<str>, Malformed> {
        b.text().map(Into::into)
    }
}

/// The most elements for which there is memory before they are read. An
/// element is larger in memory than its bytes, so a count is not enough to go
/// by, even one for which there are bytes.
const AT_ONCE: usize = 16;

impl<'a, T: Wire<'a>> Wire<'a> for Box<[T]> {
    fn put(&self, out: &mut Vec<u8>) {
        put_uint(out, self.len() as u64);
        self.iter().for_each(|x| x.put(out));
    }

    fn get(b: &mut Bytes<'a>) -> Result<Box<[T]>, Malformed> {
        let count = b.count()?;
        let mut all = Vec::with_capacity(count.min(AT_ONCE));
        for _ in 0..count {
            all.push(T::get(b)?);
        }
        Ok(all.into())
    }
}

/// What may be absent. LIR has a shorter form for an optional index, and so
/// there is none for every `Option`.
macro_rules! optional {
    ($($t:ty,)*) => {$(
        impl<'a> Wire<'a> for Option<$t> {
            fn put(&self, out: &mut Vec<u8>) {
                self.is_some().put(out);
                self.iter().for_each(|x| x.put(out));
            }

            fn get(b: &mut Bytes<'a>) -> Result<Option<$t>, Malformed> {
                bool::get(b)?.then(|| Wire::get(b)).transpose()
            }
        }
    )*};
}

optional! {
    u8, u32, u64, Box<str>,
    CodecId, FuncId, LetId, SqlId, TableId,
    DefaultValue, Setting<i64>, Setting<Box<str>>,
    Number, Invalid, RateLimit, StoredDefault,
}

impl<'a> Wire<'a> for (u32, u32) {
    fn put(&self, out: &mut Vec<u8>) {
        self.0.put(out);
        self.1.put(out);
    }

    fn get(b: &mut Bytes<'a>) -> Result<(u32, u32), Malformed> {
        Ok((b.u32()?, b.u32()?))
    }
}

records! {
    Ty { id, nullable }
    Place { file, at }
    Position { line, column }
}

impl<'a, T: Wire<'a>> Wire<'a> for Setting<T> {
    fn put(&self, out: &mut Vec<u8>) {
        match self {
            Setting::Known(x) => {
                put_uint(out, 0);
                x.put(out);
            }
            Setting::Startup(l) => {
                put_uint(out, 1);
                l.put(out);
            }
        }
    }

    fn get(b: &mut Bytes<'a>) -> Result<Setting<T>, Malformed> {
        match b.uint()? {
            0 => T::get(b).map(Setting::Known),
            1 => LetId::get(b).map(Setting::Startup),
            found => Err(Malformed::BadCase {
                what: "value of an option",
                found,
            }),
        }
    }
}

choices! {
    DefaultValue, "default" {
        0 Constant(k),
        1 Computed(f),
    }
    Content, "content" {
        0 Json(codec),
        1 Html,
        2 Text,
        3 Bytes,
    }
    Verb, "method" {
        0 Get,
        1 Post,
        2 Put,
        3 Patch,
        4 Delete,
    }
    Isolation, "isolation" {
        0 Serializable,
        1 RepeatableRead,
        2 ReadCommitted,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn round<T: for<'a> Wire<'a> + PartialEq + core::fmt::Debug>(value: T, bytes: &[u8]) {
        let mut out = Vec::new();
        value.put(&mut out);
        assert_eq!(out, bytes, "{value:?}");
        let mut b = Bytes::new(bytes);
        assert_eq!(T::get(&mut b).as_ref(), Ok(&value));
        assert!(b.is_end());
    }

    fn refuse<T: for<'a> Wire<'a> + PartialEq + core::fmt::Debug>(bytes: &[u8], why: Malformed) {
        assert_eq!(T::get(&mut Bytes::new(bytes)), Err(why));
    }

    #[test]
    fn numbers_have_one_form() {
        round(0i128, &[0, 0]);
        round(-1i128, &[1, 0]);
        round(1i128 << 63, &[0, 1]);
        round(200u8, &[0xc8, 1]);
        round(-3i64, &[5]);
        for v in [i128::MAX, i128::MIN, 10i128.pow(20), -(10i128.pow(37))] {
            let mut out = Vec::new();
            v.put(&mut out);
            assert_eq!(i128::get(&mut Bytes::new(&out)), Ok(v));
        }
        refuse::<u8>(&[0x80, 2], Malformed::TooLarge);
        refuse::<u16>(&[0x80, 0x80, 4], Malformed::TooLarge);
        refuse::<i128>(&[0], Malformed::Ends);
        refuse::<i128>(&[0x80, 0, 0], Malformed::Overlong);
    }

    #[test]
    fn absent_and_present() {
        round(None::<u32>, &[0]);
        round(Some(0u32), &[1, 0]);
        round(Some(Setting::Startup::<i64>(LetId(3))), &[1, 1, 3]);
        let found = 2;
        let what = "truth value";
        refuse::<Option<u32>>(&[2, 0], Malformed::BadCase { what, found });
    }

    #[test]
    fn lists_and_texts() {
        round::<Box<[u32]>>([1, 300].into(), &[2, 1, 0xac, 2]);
        round::<Box<str>>("é".into(), &[2, 0xc3, 0xa9]);
        refuse::<Box<[u32]>>(&[3, 1, 1], Malformed::Count { count: 3 });
        refuse::<Box<str>>(&[1, 0xc3], Malformed::NotUtf8);
    }
}
