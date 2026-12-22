//! [`Key`]: a value taken apart once, so that comparing it with many others
//! does not ask its type each time.

use core::cmp::Ordering;
use core::hash::{BuildHasher, Hasher};
use std::hash::RandomState;
use std::sync::LazyLock;

use crate::abi::{Item, Val};
use crate::cmp::{self, CmpError, float_hash_bits};
use crate::desc::{Body, OwnerBodies};
use crate::layout::Scalar;

/// A value in the form that compares fastest: every scalar is an unsigned
/// number that orders as the scalar does (§6.3(2)), a byte string its bytes,
/// and anything else is left to [`crate::cmp`].
///
/// The order and the equality are those of [`cmp::cmp`] and [`cmp::eq`] for
/// every pair of values of one type.
#[derive(Clone, Copy)]
pub(super) enum Key<'k> {
    /// `null`, before every value.
    Null,
    /// A scalar of one word.
    Word(u64),
    /// A scalar of two words.
    Wide(u128),
    /// A `str` or a `bytes`.
    Bytes(&'k [u8]),
    /// Any other object.
    Obj(Val<'k>),
}

/// The sign bit of a two's complement number, which reversed makes the
/// unsigned order the signed one.
const SIGN: u64 = 1 << 63;

/// A `float` as a number in the order of §6.3(2): one number for both
/// zeros, and one for every NaN, above that of +∞.
#[inline]
pub(super) fn float_order(v: f64) -> u64 {
    let bits = float_hash_bits(v);
    // The numbers below zero order against their bits.
    if bits & SIGN != 0 { !bits } else { bits | SIGN }
}

impl<'k> Key<'k> {
    /// The key of a scalar.
    #[inline]
    pub(super) fn scalar(s: Scalar) -> Key<'k> {
        match s {
            Scalar::Int(v) => Key::Word(v as u64 ^ SIGN),
            Scalar::Time(v) => Key::Word(v.0 as u64 ^ SIGN),
            Scalar::Duration(v) => Key::Word(v.0 as u64 ^ SIGN),
            Scalar::Date(v) => Key::Word(i64::from(v.0) as u64 ^ SIGN),
            Scalar::Float(v) => Key::Word(float_order(v)),
            Scalar::Bool(v) => Key::Word(u64::from(v)),
            Scalar::Enum(v) => Key::Word(u64::from(v)),
            Scalar::Decimal(v) => Key::Wide(v.0 as u128 ^ 1 << 127),
            Scalar::Uuid(v) => Key::Wide(v.0),
        }
    }

    /// The key of any value.
    #[inline]
    pub(super) fn of(item: Item<'k>) -> Key<'k> {
        match item {
            Item::Null => Key::Null,
            Item::Scalar(s) => Key::scalar(s),
            Item::Obj(v) => match v.desc().body() {
                Body::Bytes => v.bytes().map_or(Key::Obj(v), Key::Bytes),
                _ => Key::Obj(v),
            },
        }
    }

    /// The order of §6.3. The two are of one type; two forms that no one
    /// type has are [`CmpError::Mismatch`].
    #[inline]
    pub(super) fn order(self, other: Key<'_>) -> Result<Ordering, CmpError> {
        Ok(match (self, other) {
            (Key::Bytes(a), Key::Bytes(b)) => a.cmp(b),
            (Key::Word(a), Key::Word(b)) => a.cmp(&b),
            (Key::Wide(a), Key::Wide(b)) => a.cmp(&b),
            (Key::Null, Key::Null) => Ordering::Equal,
            (Key::Null, _) => Ordering::Less,
            (_, Key::Null) => Ordering::Greater,
            (Key::Obj(a), Key::Obj(b)) => {
                return cmp::cmp(&OwnerBodies, Item::Obj(a), Item::Obj(b));
            }
            _ => return Err(CmpError::Mismatch),
        })
    }

    /// The equality of §6.3, as [`Key::order`].
    #[inline]
    pub(super) fn same(self, other: Key<'_>) -> Result<bool, CmpError> {
        Ok(match (self, other) {
            (Key::Bytes(a), Key::Bytes(b)) => a == b,
            (Key::Word(a), Key::Word(b)) => a == b,
            (Key::Wide(a), Key::Wide(b)) => a == b,
            (Key::Null, Key::Null) => true,
            (Key::Null, _) | (_, Key::Null) => false,
            (Key::Obj(a), Key::Obj(b)) => {
                return cmp::eq(&OwnerBodies, Item::Obj(a), Item::Obj(b));
            }
            _ => return Err(CmpError::Mismatch),
        })
    }

    /// A number that never orders against the key: if `a` comes before `b`,
    /// the image of `a` is at most that of `b`. Most pairs differ in it, and
    /// two keys of one image are compared in full.
    #[inline]
    pub(super) fn image(self) -> u64 {
        match self {
            Key::Word(w) => w,
            Key::Wide(w) => (w >> 64) as u64,
            Key::Bytes(b) => match b.first_chunk::<8>() {
                Some(head) => u64::from_be_bytes(*head),
                // The missing bytes are zero: a string orders before one
                // that it begins.
                None => b
                    .iter()
                    .enumerate()
                    .fold(0, |n, (i, &x)| n | u64::from(x) << (56 - 8 * i)),
            },
            Key::Null | Key::Obj(_) => 0,
        }
    }

    /// A hash that agrees with [`Key::same`] (§6.3(4)), keyed for this
    /// process, so that nobody who chooses keys can choose their hashes.
    /// Nothing that a program sees depends on it.
    #[inline]
    pub(super) fn hash(self) -> Result<u32, CmpError> {
        let secret = &*SECRET;
        let hash = match self {
            Key::Bytes(b) => sip13(secret.words, b),
            Key::Word(w) => sip13(secret.words, &w.to_le_bytes()),
            Key::Wide(w) => sip13(secret.words, &w.to_le_bytes()),
            Key::Null => sip13(secret.words, &[]),
            Key::Obj(v) => {
                let mut h = secret.state.build_hasher();
                cmp::hash(&OwnerBodies, Item::Obj(v), &mut h)?;
                h.finish()
            }
        };
        Ok((hash >> 32) as u32)
    }
}

/// What every hash of this process is keyed with.
static SECRET: LazyLock<Secret> = LazyLock::new(Secret::draw);

/// What hashes are keyed with, as random as in the standard library's own
/// maps: `state` for keys that [`cmp::hash`] reads part by part, and `words`
/// for those whose bytes lie together, which [`sip13`] hashes in one go.
struct Secret {
    state: RandomState,
    words: [u64; 2],
}

impl Secret {
    fn draw() -> Secret {
        let state = RandomState::new();
        // Hashed with a random key, two numbers are as random as the key.
        let words = [state.hash_one(0_u8), state.hash_one(1_u8)];
        Secret { state, words }
    }
}

/// SipHash-1-3, which the standard library's maps use too, of bytes that are
/// all there. It keeps no state between two writes, as a [`Hasher`] must,
/// which is a good part of the time that a short key takes.
#[inline]
fn sip13([k0, k1]: [u64; 2], bytes: &[u8]) -> u64 {
    #[inline(always)]
    fn round([a, b, c, d]: &mut [u64; 4]) {
        *a = a.wrapping_add(*b);
        *c = c.wrapping_add(*d);
        *b = b.rotate_left(13) ^ *a;
        *d = d.rotate_left(16) ^ *c;
        *a = a.rotate_left(32);
        *c = c.wrapping_add(*b);
        *a = a.wrapping_add(*d);
        *b = b.rotate_left(17) ^ *c;
        *d = d.rotate_left(21) ^ *a;
        *c = c.rotate_left(32);
    }
    let mut v = [
        k0 ^ 0x736f_6d65_7073_6575,
        k1 ^ 0x646f_7261_6e64_6f6d,
        k0 ^ 0x6c79_6765_6e65_7261,
        k1 ^ 0x7465_6462_7974_6573,
    ];
    let mut take = |word: u64| {
        v[3] ^= word;
        round(&mut v);
        v[0] ^= word;
    };
    let (words, tail) = bytes.as_chunks::<8>();
    for &word in words {
        take(u64::from_le_bytes(word));
    }
    // The bytes left over, at most seven, below the lowest byte of the length.
    let left = tail.iter().rev().fold(0, |n, &b| n << 8 | u64::from(b));
    take((bytes.len() as u64) << 56 | left);
    v[2] ^= 0xff;
    for _ in 0..3 {
        round(&mut v);
    }
    v[0] ^ v[1] ^ v[2] ^ v[3]
}

#[cfg(test)]
mod tests {
    use std::hash::DefaultHasher;

    use proptest::prelude::*;
    use proptest::sample::select;
    use proptest::test_runner::Config;

    use super::*;
    use crate::abi::{NativeCx, NewObj, Owned};
    use crate::desc::{DescBuilder, DescId, DescTable, Kind, TyRef};
    use crate::layout::{Date, Decimal, Duration, Time, Uuid};
    use crate::region::{Region, RegionHost};

    /// Everything that a [`Key`] says of two values of one type, against
    /// [`crate::cmp`].
    fn agree(a: Item<'_>, b: Item<'_>) {
        let order = cmp::cmp(&OwnerBodies, a, b).expect("one ordered type");
        let same = cmp::eq(&OwnerBodies, a, b).expect("data");
        let (x, y) = (Key::of(a), Key::of(b));
        assert_eq!(x.order(y), Ok(order), "order of {a:?} and {b:?}");
        assert_eq!(y.order(x), Ok(order.reverse()), "order of {b:?} and {a:?}");
        assert_eq!(x.same(y), Ok(same), "equality of {a:?} and {b:?}");
        assert_eq!(same, order.is_eq());
        // An image may be the same for two keys, and never the other way.
        assert!(
            x.image().cmp(&y.image()) == order || x.image() == y.image(),
            "images of {a:?} and {b:?}"
        );
        if same {
            assert_eq!(x.hash(), y.hash(), "hashes of {a:?} and {b:?}");
        }
    }

    /// Each value with each, itself among them.
    fn agree_all(items: &[Item<'_>]) {
        for &a in items {
            for &b in items {
                agree(a, b);
            }
        }
    }

    fn ints() -> impl Strategy<Value = i64> {
        prop_oneof![
            select(vec![
                i64::MIN,
                i64::MIN + 1,
                -1,
                0,
                1,
                i64::MAX - 1,
                i64::MAX
            ]),
            -3_i64..3,
            any::<i64>(),
        ]
    }

    fn floats() -> impl Strategy<Value = f64> {
        let special = vec![
            0.0,
            -0.0,
            f64::NAN,
            -f64::NAN,
            f64::from_bits(0x7ff0_0000_0000_0001),
            f64::from_bits(0xfff8_0000_0000_00ff),
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::MIN,
            f64::MAX,
            f64::MIN_POSITIVE,
            f64::from_bits(1),
            -f64::from_bits(1),
        ];
        prop_oneof![
            select(special),
            any::<u64>().prop_map(f64::from_bits),
            -2.0..2.0
        ]
    }

    fn scalars() -> impl Strategy<Value = Vec<Scalar>> {
        let wide = || {
            prop_oneof![
                select(vec![i128::MIN, -1, 0, 1, i128::MAX, 1 << 64, -(1 << 64)]),
                any::<i64>().prop_map(i128::from),
                any::<i128>(),
            ]
        };
        let one = prop_oneof![
            ints().prop_map(Scalar::Int).boxed(),
            floats().prop_map(Scalar::Float).boxed(),
            any::<bool>().prop_map(Scalar::Bool).boxed(),
            ints().prop_map(|v| Scalar::Time(Time(v))).boxed(),
            ints().prop_map(|v| Scalar::Duration(Duration(v))).boxed(),
            any::<i32>().prop_map(|v| Scalar::Date(Date(v))).boxed(),
            (0_u32..300).prop_map(Scalar::Enum).boxed(),
            wide().prop_map(|v| Scalar::Decimal(Decimal(v))).boxed(),
            wide().prop_map(|v| Scalar::Uuid(Uuid(v as u128))).boxed(),
        ];
        // Many of one kind, so that a run compares them all.
        (0_u8..9, prop::collection::vec(one, 60..120)).prop_map(|(kind, all)| {
            all.into_iter()
                .filter(|s| {
                    kind == match s {
                        Scalar::Int(_) => 0,
                        Scalar::Float(_) => 1,
                        Scalar::Bool(_) => 2,
                        Scalar::Time(_) => 3,
                        Scalar::Duration(_) => 4,
                        Scalar::Date(_) => 5,
                        Scalar::Enum(_) => 6,
                        Scalar::Decimal(_) => 7,
                        Scalar::Uuid(_) => 8,
                    }
                })
                .collect()
        })
    }

    /// Bytes from a few values, so that many share a beginning, longer than
    /// an image too.
    fn strings() -> impl Strategy<Value = Vec<Vec<u8>>> {
        let byte = select(vec![0_u8, 1, b'a', b'b', 0x7f]);
        let short = prop::collection::vec(byte, 0..4);
        let long = (0_usize..10, short.clone()).prop_map(|(n, tail)| {
            let mut s = vec![b'a'; n];
            s.extend(tail);
            s
        });
        prop::collection::vec(prop_oneof![short, long], 1..16)
    }

    fn types() -> (DescTable, [DescId; 2]) {
        let mut b = DescBuilder::new();
        let lists = [
            b.add(
                "[str?]",
                Kind::List {
                    elem: TyRef::nullable(DescId::STR),
                },
            ),
            b.add(
                "[float]",
                Kind::List {
                    elem: TyRef::of(DescId::FLOAT),
                },
            ),
        ];
        (b.build().unwrap(), lists)
    }

    fn string<'r>(cx: &mut NativeCx<'_, 'r>, ty: DescId, s: &[u8]) -> Owned<'r> {
        let ty = &cx.descs()[ty];
        NewObj::byte_string(cx, ty, s).unwrap()
    }

    proptest! {
        #![proptest_config(Config { cases: 300, failure_persistence: None, ..Config::default() })]

        #[test]
        #[cfg_attr(miri, ignore = "slow, and no unsafe code runs")]
        fn scalars_agree_with_cmp(all in scalars()) {
            let mut items: Vec<_> = all.into_iter().map(Item::Scalar).collect();
            items.push(Item::Null);
            agree_all(&items);
        }

        #[test]
        #[cfg_attr(miri, ignore = "slow, and no unsafe code runs")]
        fn strings_agree_with_cmp(all in strings()) {
            let (descs, _) = types();
            let region = Region::new();
            let mut host = RegionHost::new(&region, &descs);
            let mut cx = host.cx();
            for ty in [DescId::STR, DescId::BYTES] {
                let all: Vec<_> = all.iter().map(|s| string(&mut cx, ty, s)).collect();
                let mut items: Vec<_> = all.iter().map(|s| Item::Obj(s.val())).collect();
                items.push(Item::Null);
                agree_all(&items);
            }
        }

        #[test]
        #[cfg_attr(miri, ignore = "slow, and no unsafe code runs")]
        fn lists_agree_with_cmp(
            texts in prop::collection::vec(strings(), 1..6),
            numbers in prop::collection::vec(prop::collection::vec(floats(), 0..4), 1..6),
        ) {
            let (descs, [strs, floats]) = types();
            let region = Region::new();
            let mut host = RegionHost::new(&region, &descs);
            let mut cx = host.cx();
            let mut lists = Vec::new();
            for t in &texts {
                let mut l = NewObj::list(&mut cx, &descs[strs], t.len()).unwrap();
                for s in t {
                    if s == b"a" {
                        l.push_null().unwrap();
                    } else {
                        l.push(string(&mut cx, DescId::STR, s)).unwrap();
                    }
                }
                lists.push(l.finish().unwrap());
            }
            let mut items: Vec<_> = lists.iter().map(|l| Item::Obj(l.val())).collect();
            items.push(Item::Null);
            agree_all(&items);
            let mut lists = Vec::new();
            for t in &numbers {
                let mut l = NewObj::list(&mut cx, &descs[floats], t.len()).unwrap();
                for &v in t {
                    l.push_scalar(Scalar::Float(v)).unwrap();
                }
                lists.push(l.finish().unwrap());
            }
            let items: Vec<_> = lists.iter().map(|l| Item::Obj(l.val())).collect();
            agree_all(&items);
        }
    }

    /// The one-shot hash is SipHash-1-3: that of the standard library's
    /// default hasher, whose key is zero, at every length around a word; and
    /// under another key, what the algorithm gives for no bytes, worked out
    /// by other means than this code.
    #[test]
    fn a_hash_in_one_go_is_that_of_the_standard_library() {
        let bytes: Vec<u8> = (0..40_u8)
            .map(|i| i.wrapping_mul(151).wrapping_add(7))
            .collect();
        for n in 0..=bytes.len() {
            let mut h = DefaultHasher::new();
            h.write(&bytes[..n]);
            assert_eq!(sip13([0; 2], &bytes[..n]), h.finish(), "{n} bytes");
        }
        // A length of more than one byte counts by its lowest.
        let long = vec![b'x'; 300];
        let mut h = DefaultHasher::new();
        h.write(&long);
        assert_eq!(sip13([0; 2], &long), h.finish());

        let key = [0x0706_0504_0302_0100, 0x0f0e_0d0c_0b0a_0908];
        assert_eq!(sip13(key, &[]), 0xabac_0158_050f_c4dc);
    }

    /// Keys come from requests, so no hash is one that can be worked out
    /// beforehand: neither that of a key hashed in one go, nor that of one
    /// read part by part. Of eight keys each, a chance hit is possible for
    /// one and not for all.
    #[test]
    fn every_hash_is_keyed() {
        let (descs, [_, floats]) = types();
        let region = Region::new();
        let mut host = RegionHost::new(&region, &descs);
        let mut cx = host.cx();
        let texts: Vec<_> = (0..8_u8)
            .map(|i| string(&mut cx, DescId::STR, &[b'a' + i; 11]))
            .collect();
        let lists: Vec<_> = (0..8)
            .map(|i| {
                let mut l = NewObj::list(&mut cx, &descs[floats], 1).unwrap();
                l.push_scalar(Scalar::Float(f64::from(i))).unwrap();
                l.finish().unwrap()
            })
            .collect();
        let objects = |all: &[Owned<'_>], plain: fn(Item<'_>) -> u64| {
            let known = |v: &&Owned<'_>| {
                let item = Item::Obj(v.val());
                Key::of(item).hash() == Ok((plain(item) >> 32) as u32)
            };
            all.iter().filter(known).count()
        };
        let whole = |item: Item<'_>| sip13([0; 2], item.as_obj().unwrap().bytes().unwrap());
        assert!(objects(&texts, whole) < 2, "hashes of strings are known");
        let parts = |item: Item<'_>| {
            let mut h = DefaultHasher::new();
            cmp::hash(&OwnerBodies, item, &mut h).unwrap();
            h.finish()
        };
        assert!(objects(&lists, parts) < 2, "hashes of lists are known");
        let words = (0..8).filter(|&i| {
            let plain = sip13([0; 2], &(i as u64 ^ SIGN).to_le_bytes());
            Key::scalar(Scalar::Int(i)).hash() == Ok((plain >> 32) as u32)
        });
        assert!(words.count() < 2, "hashes of numbers are known");
        // Another process has another key.
        assert_ne!(Secret::draw().words, Secret::draw().words);
    }

    /// Two forms that no type has together are an error, not a guess.
    #[test]
    fn keys_of_two_types_are_refused() {
        let int = Key::scalar(Scalar::Int(1));
        let uuid = Key::scalar(Scalar::Uuid(Uuid(1)));
        assert_eq!(int.order(uuid), Err(CmpError::Mismatch));
        assert_eq!(Key::Bytes(b"a").same(int), Err(CmpError::Mismatch));
        assert_eq!(Key::of(Item::Null).order(int), Ok(Ordering::Less));
    }
}
