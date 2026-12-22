//! The packed form of code and tables: variable-length integers in a byte
//! string, and the lists that an instruction carries.
//!
//! Every value has exactly one packed form: a reader refuses an integer that
//! is written longer than it needs to be. Two equal programs therefore have
//! equal bytes, and what was read is written back byte for byte.
//!
//! Reading never panics and never trusts a count: a count is compared with
//! the bytes that are left before anything is reserved for it, and every
//! element of every list takes at least one byte.

use core::fmt;
use core::marker::PhantomData;

use super::id::{
    BlockId, ConstId, ContextId, FieldId, FuncId, HandlerId, InlineId, LetId, NativeId, PatternId,
    PlanId, Reg, SiteId, SourceId, TypeId,
};

/// Why bytes are not the packed form of what was asked for.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum Malformed {
    /// The bytes end inside a value.
    Ends,
    /// An integer has bytes it does not need.
    Overlong,
    /// An integer is larger than its type.
    TooLarge,
    /// A number that stands for none of the cases of `what`.
    BadCase {
        /// What was read.
        what: &'static str,
        /// The number found.
        found: u64,
    },
    /// A count of more elements than there are bytes left.
    Count {
        /// The count.
        count: u64,
    },
    /// The elements of a list do not fill the bytes stated for them.
    ListLength,
    /// The bytes of a text are no UTF-8.
    NotUtf8,
}

impl fmt::Display for Malformed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Malformed::Ends => f.write_str("the bytes end inside a value"),
            Malformed::Overlong => f.write_str("an integer is longer than it needs to be"),
            Malformed::TooLarge => f.write_str("an integer is larger than its type"),
            Malformed::BadCase { what, found } => write!(f, "{found} stands for no {what}"),
            Malformed::Count { count } => write!(f, "a count of {count} passes the bytes left"),
            Malformed::ListLength => f.write_str("a list does not fill its bytes"),
            Malformed::NotUtf8 => f.write_str("the bytes of a text are no UTF-8"),
        }
    }
}

impl std::error::Error for Malformed {}

/// A place in a byte string that is being read.
#[derive(Clone, Copy, Debug)]
pub struct Bytes<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Bytes<'a> {
    /// The start of `bytes`.
    #[inline]
    pub const fn new(bytes: &'a [u8]) -> Bytes<'a> {
        Bytes { bytes, at: 0 }
    }

    /// How many bytes were read.
    #[inline]
    pub const fn at(&self) -> usize {
        self.at
    }

    /// How many bytes are left.
    #[inline]
    pub const fn left(&self) -> usize {
        self.bytes.len() - self.at
    }

    /// Whether every byte was read.
    #[inline]
    pub const fn is_end(&self) -> bool {
        self.at == self.bytes.len()
    }

    /// One byte.
    #[inline]
    pub fn byte(&mut self) -> Result<u8, Malformed> {
        let b = *self.bytes.get(self.at).ok_or(Malformed::Ends)?;
        self.at += 1;
        Ok(b)
    }

    /// The next `n` bytes.
    #[inline]
    pub fn take(&mut self, n: usize) -> Result<&'a [u8], Malformed> {
        let end = self.at.checked_add(n).ok_or(Malformed::Ends)?;
        let s = self.bytes.get(self.at..end).ok_or(Malformed::Ends)?;
        self.at = end;
        Ok(s)
    }

    /// The next `N` bytes, as an array.
    #[inline]
    pub fn array<const N: usize>(&mut self) -> Result<[u8; N], Malformed> {
        let s = self.take(N)?;
        s.try_into().map_err(|_| Malformed::Ends)
    }

    /// An unsigned integer: seven bits a byte, the lowest first, the top bit
    /// set on every byte but the last.
    #[inline]
    pub fn uint(&mut self) -> Result<u64, Malformed> {
        match self.bytes.get(self.at) {
            Some(&b) if b < 0x80 => {
                self.at += 1;
                Ok(u64::from(b))
            }
            Some(_) => self.long_uint(),
            None => Err(Malformed::Ends),
        }
    }

    fn long_uint(&mut self) -> Result<u64, Malformed> {
        let (mut v, mut shift) = (0u64, 0u32);
        loop {
            let b = self.byte()?;
            let bits = u64::from(b & 0x7f);
            if shift == 63 && bits > 1 {
                return Err(Malformed::TooLarge);
            }
            v |= bits << shift;
            if b < 0x80 {
                return if b == 0 && shift != 0 {
                    Err(Malformed::Overlong)
                } else {
                    Ok(v)
                };
            }
            if shift == 63 {
                return Err(Malformed::TooLarge);
            }
            shift += 7;
        }
    }

    /// An unsigned integer of at most 32 bits.
    #[inline]
    pub fn u32(&mut self) -> Result<u32, Malformed> {
        let v = self.uint()?;
        u32::try_from(v).map_err(|_| Malformed::TooLarge)
    }

    /// A signed integer, whose sign is its lowest bit.
    #[inline]
    pub fn int(&mut self) -> Result<i64, Malformed> {
        let v = self.uint()?;
        Ok(((v >> 1) as i64) ^ -((v & 1) as i64))
    }

    /// A count of elements that take a byte each at least: never more than
    /// the bytes left, so that memory for them may be reserved.
    #[inline]
    pub fn count(&mut self) -> Result<usize, Malformed> {
        let count = self.uint()?;
        match usize::try_from(count) {
            Ok(n) if n <= self.left() => Ok(n),
            _ => Err(Malformed::Count { count }),
        }
    }

    /// A text: its length in bytes, then its bytes.
    pub fn text(&mut self) -> Result<&'a str, Malformed> {
        let n = self.count()?;
        core::str::from_utf8(self.take(n)?).map_err(|_| Malformed::NotUtf8)
    }
}

/// Appends an unsigned integer ([`Bytes::uint`]).
#[inline]
pub fn put_uint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push(v as u8 | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

/// Appends a signed integer ([`Bytes::int`]).
#[inline]
pub fn put_int(out: &mut Vec<u8>, v: i64) {
    put_uint(out, ((v << 1) ^ (v >> 63)) as u64);
}

/// Appends a text ([`Bytes::text`]).
pub fn put_text(out: &mut Vec<u8>, s: &str) {
    put_uint(out, s.len() as u64);
    out.extend_from_slice(s.as_bytes());
}

/// A value with a packed form of at least one byte. `'a` is the lifetime of
/// the bytes, which a list keeps pointing into.
pub trait Wire<'a>: Sized {
    /// Appends the value.
    fn put(&self, out: &mut Vec<u8>);

    /// Reads one.
    fn get(b: &mut Bytes<'a>) -> Result<Self, Malformed>;
}

macro_rules! index_wire {
    ($($t:ident)*) => {$(
        impl<'a> Wire<'a> for $t {
            #[inline]
            fn put(&self, out: &mut Vec<u8>) {
                put_uint(out, u64::from(self.0));
            }

            #[inline]
            fn get(b: &mut Bytes<'a>) -> Result<$t, Malformed> {
                b.u32().map($t)
            }
        }
    )*};
}

index_wire! {
    Reg BlockId HandlerId SiteId InlineId TypeId FieldId ConstId FuncId NativeId
    LetId ContextId PatternId PlanId SourceId
}

impl<'a> Wire<'a> for u32 {
    #[inline]
    fn put(&self, out: &mut Vec<u8>) {
        put_uint(out, u64::from(*self));
    }

    #[inline]
    fn get(b: &mut Bytes<'a>) -> Result<u32, Malformed> {
        b.u32()
    }
}

impl<'a> Wire<'a> for bool {
    #[inline]
    fn put(&self, out: &mut Vec<u8>) {
        out.push(u8::from(*self));
    }

    #[inline]
    fn get(b: &mut Bytes<'a>) -> Result<bool, Malformed> {
        match b.byte()? {
            0 => Ok(false),
            1 => Ok(true),
            n => Err(Malformed::BadCase {
                what: "truth value",
                found: u64::from(n),
            }),
        }
    }
}

macro_rules! option_wire {
    ($($t:ident)*) => {$(
        /// Nothing is 0, and an index is one more than itself.
        impl<'a> Wire<'a> for Option<$t> {
            #[inline]
            fn put(&self, out: &mut Vec<u8>) {
                put_uint(out, self.map_or(0, |x| u64::from(x.0) + 1));
            }

            #[inline]
            fn get(b: &mut Bytes<'a>) -> Result<Option<$t>, Malformed> {
                match b.uint()? {
                    0 => Ok(None),
                    n => u32::try_from(n - 1)
                        .map(|n| Some($t(n)))
                        .map_err(|_| Malformed::TooLarge),
                }
            }
        }
    )*};
}

option_wire! { Reg HandlerId InlineId TypeId FuncId PlanId }

/// A list that an instruction carries: a slice where one is written by hand
/// or by a pass, and the packed bytes where the instruction was read from
/// code. The two are not told apart: a list has a length, is walked, and is
/// equal to another with the same elements. Walking allocates nothing.
pub struct List<'a, T>(Form<'a, T>);

enum Form<'a, T> {
    Slice(&'a [T]),
    Packed {
        bytes: &'a [u8],
        len: u32,
        of: PhantomData<T>,
    },
}

impl<T> Clone for List<'_, T> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for List<'_, T> {}

impl<T> Clone for Form<'_, T> {
    #[inline]
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for Form<'_, T> {}

impl<'a, T: Copy + Wire<'a>> List<'a, T> {
    /// The list without elements.
    pub const EMPTY: List<'a, T> = List(Form::Slice(&[]));

    /// The elements of `slice`.
    #[inline]
    pub const fn of(slice: &'a [T]) -> List<'a, T> {
        List(Form::Slice(slice))
    }

    /// The number of elements.
    #[inline]
    pub const fn len(&self) -> usize {
        match self.0 {
            Form::Slice(s) => s.len(),
            Form::Packed { len, .. } => len as usize,
        }
    }

    /// Whether it has none.
    #[inline]
    pub const fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The elements, in order.
    #[inline]
    pub fn iter(&self) -> ListIter<'a, T> {
        ListIter(match self.0 {
            Form::Slice(s) => IterForm::Slice(s.iter()),
            Form::Packed { bytes, len, .. } => IterForm::Packed {
                bytes: Bytes::new(bytes),
                left: len,
                of: PhantomData,
            },
        })
    }

    /// Element `i`. A packed list is walked up to it.
    pub fn at(&self, i: usize) -> Option<T> {
        match self.0 {
            Form::Slice(s) => s.get(i).copied(),
            Form::Packed { .. } => self.iter().nth(i),
        }
    }

    /// Calls `f` with each element of a list that nobody has looked into
    /// yet, and refuses packed bytes that are not the list they say they
    /// are. The other methods rely on it: they take the bytes for checked.
    #[inline]
    pub(crate) fn check_each<E: From<Malformed>>(
        &self,
        mut f: impl FnMut(T) -> Result<(), E>,
    ) -> Result<(), E> {
        match self.0 {
            Form::Slice(s) => s.iter().try_for_each(|x| f(*x)),
            Form::Packed { bytes, len, .. } => {
                let mut b = Bytes::new(bytes);
                for _ in 0..len {
                    f(T::get(&mut b)?)?;
                }
                if b.is_end() {
                    Ok(())
                } else {
                    Err(Malformed::ListLength.into())
                }
            }
        }
    }
}

/// The elements of a [`List`].
pub struct ListIter<'a, T>(IterForm<'a, T>);

enum IterForm<'a, T> {
    Slice(core::slice::Iter<'a, T>),
    Packed {
        bytes: Bytes<'a>,
        left: u32,
        of: PhantomData<T>,
    },
}

impl<'a, T: Copy + Wire<'a>> Iterator for ListIter<'a, T> {
    type Item = T;

    #[inline]
    fn next(&mut self) -> Option<T> {
        match &mut self.0 {
            IterForm::Slice(s) => s.next().copied(),
            IterForm::Packed { bytes, left, .. } => {
                *left = left.checked_sub(1)?;
                T::get(bytes).ok()
            }
        }
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        let n = match &self.0 {
            IterForm::Slice(s) => s.len(),
            IterForm::Packed { left, .. } => *left as usize,
        };
        (n, Some(n))
    }
}

impl<'a, T: Copy + Wire<'a>> ExactSizeIterator for ListIter<'a, T> {}

impl<T> fmt::Debug for ListIter<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ListIter(..)")
    }
}

impl<'a, T: Copy + Wire<'a>> IntoIterator for List<'a, T> {
    type Item = T;
    type IntoIter = ListIter<'a, T>;

    #[inline]
    fn into_iter(self) -> ListIter<'a, T> {
        self.iter()
    }
}

impl<'a, T: Copy + Wire<'a>> From<&'a [T]> for List<'a, T> {
    #[inline]
    fn from(s: &'a [T]) -> List<'a, T> {
        List::of(s)
    }
}

impl<'a, T: Copy + Wire<'a>, const N: usize> From<&'a [T; N]> for List<'a, T> {
    #[inline]
    fn from(s: &'a [T; N]) -> List<'a, T> {
        List::of(s)
    }
}

impl<'a, T: Copy + Wire<'a> + PartialEq> PartialEq for List<'a, T> {
    fn eq(&self, other: &List<'a, T>) -> bool {
        self.len() == other.len() && self.iter().eq(other.iter())
    }
}

impl<'a, T: Copy + Wire<'a> + Eq> Eq for List<'a, T> {}

impl<'a, T: Copy + Wire<'a> + fmt::Debug> fmt::Debug for List<'a, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

/// The number of elements, the number of bytes they take, and the elements.
/// The bytes are stated so that reading an instruction steps over its lists.
impl<'a, T: Copy + Wire<'a>> Wire<'a> for List<'a, T> {
    fn put(&self, out: &mut Vec<u8>) {
        put_uint(out, self.len() as u64);
        if self.is_empty() {
            return;
        }
        match self.0 {
            Form::Packed { bytes, .. } => {
                put_uint(out, bytes.len() as u64);
                out.extend_from_slice(bytes);
            }
            Form::Slice(s) => {
                // Most lists take fewer than 128 bytes, whose length is one
                // byte: the elements are put first, and moved if it is not.
                let at = out.len();
                out.push(0);
                for x in s {
                    x.put(out);
                }
                let n = out.len() - at - 1;
                if n < 0x80 {
                    out[at] = n as u8;
                } else {
                    let mut len = Vec::new();
                    put_uint(&mut len, n as u64);
                    out.splice(at..=at, len);
                }
            }
        }
    }

    #[inline]
    fn get(b: &mut Bytes<'a>) -> Result<List<'a, T>, Malformed> {
        let len = b.count()?;
        if len == 0 {
            return Ok(List::EMPTY);
        }
        let n = b.count()?;
        let bytes = b.take(n)?;
        // Each element takes a byte at least.
        if len > n {
            return Err(Malformed::ListLength);
        }
        let len = u32::try_from(len).map_err(|_| Malformed::TooLarge)?;
        Ok(List(Form::Packed {
            bytes,
            len,
            of: PhantomData,
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn integers_have_one_form() {
        for v in [
            0,
            1,
            127,
            128,
            300,
            u64::from(u32::MAX),
            u64::MAX - 1,
            u64::MAX,
        ] {
            let mut out = Vec::new();
            put_uint(&mut out, v);
            let mut b = Bytes::new(&out);
            assert_eq!(b.uint(), Ok(v));
            assert!(b.is_end());
        }
        for v in [0, 1, -1, 63, -64, 64, i64::MIN, i64::MAX] {
            let mut out = Vec::new();
            put_int(&mut out, v);
            assert_eq!(Bytes::new(&out).int(), Ok(v));
        }
        assert_eq!(Bytes::new(&[0x80, 0]).uint(), Err(Malformed::Overlong));
        assert_eq!(Bytes::new(&[0x80]).uint(), Err(Malformed::Ends));
        let mut long = [0xff; 10];
        long[9] = 2;
        assert_eq!(Bytes::new(&long).uint(), Err(Malformed::TooLarge));
        long[9] = 0x81;
        assert_eq!(Bytes::new(&long).uint(), Err(Malformed::TooLarge));
        assert_eq!(
            Bytes::new(&[0xff, 0xff, 0xff, 0xff, 0x1f]).u32(),
            Err(Malformed::TooLarge)
        );
    }

    #[test]
    fn a_count_never_passes_the_bytes_left() {
        assert_eq!(Bytes::new(&[2, 0, 0]).count(), Ok(2));
        assert_eq!(
            Bytes::new(&[3, 0, 0]).count(),
            Err(Malformed::Count { count: 3 })
        );
    }

    /// Whether the bytes of a list hold what it says.
    fn checked(list: &List<'_, Reg>) -> Result<(), Malformed> {
        list.check_each(|_| Ok(()))
    }

    #[test]
    fn a_long_list_moves_its_elements_for_its_length() {
        for n in [0u32, 1, 63, 64, 127, 128, 200, 20_000] {
            let regs: Vec<Reg> = (0..n).map(Reg).collect();
            let list = List::of(&regs);
            let mut out = vec![9];
            list.put(&mut out);
            let mut b = Bytes::new(&out);
            assert_eq!(b.byte(), Ok(9));
            let back: List<'_, Reg> = List::get(&mut b).unwrap();
            assert!(b.is_end());
            assert_eq!(checked(&back), Ok(()));
            assert_eq!(back, list);
            assert_eq!(back.len(), n as usize);
            assert_eq!(back.at(n as usize), None);
            if n > 0 {
                assert_eq!(back.at(n as usize - 1), Some(Reg(n - 1)));
            }
            let mut again = vec![9];
            back.put(&mut again);
            assert_eq!(again, out);
        }
    }

    #[test]
    fn a_list_that_does_not_fill_its_bytes_is_refused() {
        // Two elements in three bytes: 1, 2 and one more.
        let list: List<'_, Reg> = List::get(&mut Bytes::new(&[2, 3, 1, 2, 3])).unwrap();
        assert_eq!(checked(&list), Err(Malformed::ListLength));
        let cut: List<'_, Reg> = List::get(&mut Bytes::new(&[2, 2, 1, 0x80])).unwrap();
        assert_eq!(checked(&cut), Err(Malformed::Ends));
        let short = <List<'_, Reg>>::get(&mut Bytes::new(&[2, 1, 1]));
        assert_eq!(short, Err(Malformed::ListLength));
    }
}
