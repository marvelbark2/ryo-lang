//! Three values, byte by byte.
//!
//! This module has no code. It draws three objects as this contract lays
//! them out, and a test in it builds each one and checks every byte drawn
//! here. Bytes are written in memory order (little-endian), in hex; `P(x)`
//! is the 8-byte address of `x`.
//!
//! The program:
//!
//! ```ryo
//! type Address {
//!   city: str
//!   zip: int?
//! }
//!
//! type Customer {
//!   name: str
//!   vip: bool
//!   since: date
//!   address: Address
//!   credit: decimal?
//! }
//!
//! fn quoting() -> (int) -> decimal? {
//!   let prices: [decimal?] = [1.5, null, -2]
//!   let customer = Customer(
//!     name: "Aiko", vip: true, since: date(2024, 4, 1),
//!     address: Address(city: "Kyoto", zip: null), credit: 12.5,
//!   )
//!   let quote = (i: int) => if customer.vip { prices[i] } else { null }
//!   quote
//! }
//! ```
//!
//! The three values are locals of a function body, as they are while
//! `quoting` runs: counted objects of the turn's region. (Top-level `let`s
//! would be frozen values instead, never counted, §11.2(1), and a lambda
//! captures only locals of an enclosing body, §8.3(1).) Sections 1 and 2
//! draw `prices` and `customer` as their `let`s leave them; section 3 shows
//! what capturing them in `quote` changes.
//!
//! # 1. A list of nullable decimals: `prices`
//!
//! A list (see [`super::ListLayout`]) with room for three elements. Each
//! `decimal` takes 16 bytes, 8-aligned. `null` is not a pointer, so the
//! list keeps a validity bitmap after the elements: bit `i` set means
//! element `i` has a value. The element of a `null` is all zero.
//!
//! | Offset | Bytes | Meaning |
//! |---|---|---|
//! | 0 | `01 00 00 00` | count: 1 (only the local `prices` holds it) |
//! | 4 | `03 00 00 00` | `aux`: length 3 |
//! | 8 | `P([decimal?])` | descriptor of `[decimal?]` |
//! | 16 | `03 00 00 00` | capacity: 3 |
//! | 20 | `00 00 00 00` | reserved |
//! | 24 | `00 00 16 7B 0D 12 D1 14` | element 0, low word: 1.5 × 10¹⁸ = `0x14D1120D7B160000` |
//! | 32 | `00 00 00 00 00 00 00 00` | element 0, high word |
//! | 40 | 16 × `00` | element 1: `null` |
//! | 56 | `00 00 38 B1 98 92 3E E4` | element 2, low word: −2 × 10¹⁸ in two's complement |
//! | 64 | `FF FF FF FF FF FF FF FF` | element 2, high word: the sign |
//! | 72 | `05 00 00 00 00 00 00 00` | bitmap: `0b101`, elements 0 and 2 have values |
//!
//! 80 bytes. In registers, `prices[0]` is three words: `0x14D1120D7B160000`,
//! `0`, and the presence word `1`.
//!
//! # 2. A record with a nested record: `customer`
//!
//! A record lays out its fields by alignment, largest first, and fields of
//! one alignment by name (see [`super::BodyLayout`]): `address`, `credit`,
//! `name` (8-aligned), then `since` (4), then `vip` (1). The order written
//! in the program does not matter. `credit` is a nullable scalar, so it has a presence bit;
//! the first 32 such bits are in the header's `aux`, so the record needs no
//! bitmap word. The nested `Address` is an object of its own, and
//! `customer` holds a pointer to it.
//!
//! `customer`, 56 bytes:
//!
//! | Offset | Bytes | Meaning |
//! |---|---|---|
//! | 0 | `01 00 00 00` | count: 1 |
//! | 4 | `01 00 00 00` | `aux`: presence bits; bit 0 (`credit`) set |
//! | 8 | `P(Customer)` | descriptor of `Customer` |
//! | 16 | `P(address)` | `address` |
//! | 24 | `00 00 62 AC C5 EB 78 AD` | `credit`, low word: 12.5 × 10¹⁸ = `0xAD78EBC5AC620000` |
//! | 32 | `00 00 00 00 00 00 00 00` | `credit`, high word |
//! | 40 | `P("Aiko")` | `name` |
//! | 48 | `66 4D 00 00` | `since`: day 19814 after 1970-01-01, as i32 |
//! | 52 | `01` | `vip`: true |
//! | 53 | `00 00 00` | padding to 8 |
//!
//! The `Address`, 32 bytes. `zip` is `null`: its presence bit, bit 0 of
//! `aux`, is clear, and its 8 bytes are zero.
//!
//! | Offset | Bytes | Meaning |
//! |---|---|---|
//! | 0 | `01 00 00 00` | count: 1 (held by `customer`) |
//! | 4 | `00 00 00 00` | `aux`: presence bits; bit 0 (`zip`) clear |
//! | 8 | `P(Address)` | descriptor of `Address` |
//! | 16 | `P("Kyoto")` | `city` |
//! | 24 | `00 00 00 00 00 00 00 00` | `zip`: `null` |
//!
//! `"Aiko"`, a `str`, 24 bytes; `"Kyoto"` is the same with length 5 and
//! `4B 79 6F 74 6F 00 00 00`.
//!
//! | Offset | Bytes | Meaning |
//! |---|---|---|
//! | 0 | `01 00 00 00` | count: 1 |
//! | 4 | `04 00 00 00` | `aux`: length 4 |
//! | 8 | `P(str)` | descriptor of `str` |
//! | 16 | `41 69 6B 6F 00 00 00 00` | `Aiko`, padded with zeros to 8 |
//!
//! # 3. A closure capturing both: `quote`
//!
//! A lambda captures the values of the locals it uses (§8.3), here
//! `customer` and `prices`. The closure is an object whose descriptor
//! describes its environment as fields, laid out like a record's; the
//! header's `aux` holds the index of the lambda's code in the image's
//! function table (say 7). Capturing a value takes a count: `customer` and
//! `prices` now have count 2.
//!
//! `quote`, 32 bytes:
//!
//! | Offset | Bytes | Meaning |
//! |---|---|---|
//! | 0 | `01 00 00 00` | count: 1 |
//! | 4 | `07 00 00 00` | `aux`: function 7 |
//! | 8 | `P(env of quote)` | descriptor of the environment |
//! | 16 | `P(customer)` | capture `customer` |
//! | 24 | `P(prices)` | capture `prices` |
//!
//! and the first word of both captured objects is now `02 00 00 00`.
//! The closure's descriptor releases its two captures when its count
//! reaches zero ([`crate::desc::Release::Fields`] with offsets 16 and 24).

#[cfg(test)]
mod tests {
    use crate::abi::testing::TestArena;
    use crate::abi::{Item, NativeCx, NewObj, Val};
    use crate::desc::{DescBuilder, DescId, DescTable, FieldDecl, Kind, Release, Ret, TyRef};
    use crate::layout::{Date, Decimal, Scalar};

    struct Ids {
        prices: DescId,
        address: DescId,
        customer: DescId,
        env: DescId,
    }

    fn table() -> (DescTable, Ids) {
        let mut b = DescBuilder::new();
        let prices = b.add(
            "[decimal?]",
            Kind::List {
                elem: TyRef::nullable(DescId::DECIMAL),
            },
        );
        let address = b.add(
            "Address",
            Kind::Record {
                fields: vec![
                    FieldDecl::new("city", TyRef::of(DescId::STR)),
                    FieldDecl::new("zip", TyRef::nullable(DescId::INT)),
                ]
                .into(),
                row_of: None,
            },
        );
        let customer = b.add(
            "Customer",
            Kind::Record {
                fields: vec![
                    FieldDecl::new("name", TyRef::of(DescId::STR)),
                    FieldDecl::new("vip", TyRef::of(DescId::BOOL)),
                    FieldDecl::new("since", TyRef::of(DescId::DATE)),
                    FieldDecl::new("address", TyRef::of(address)),
                    FieldDecl::new("credit", TyRef::nullable(DescId::DECIMAL)),
                ]
                .into(),
                row_of: None,
            },
        );
        let func = b.add(
            "(int) -> decimal?",
            Kind::Function {
                params: vec![TyRef::of(DescId::INT)].into(),
                result: Ret::Value(TyRef::nullable(DescId::DECIMAL)),
            },
        );
        let env = b.add(
            "env of quote",
            Kind::Closure {
                function: func,
                captures: vec![
                    FieldDecl::new("customer", TyRef::of(customer)),
                    FieldDecl::new("prices", TyRef::of(prices)),
                ]
                .into(),
            },
        );
        let ids = Ids {
            prices,
            address,
            customer,
            env,
        };
        (b.build().expect("the walk-through's types are valid"), ids)
    }

    fn hex(s: &str) -> Vec<u8> {
        s.split_whitespace()
            .map(|b| u8::from_str_radix(b, 16).expect("hex"))
            .collect()
    }

    fn addr(p: *const u8) -> Vec<u8> {
        (p as usize as u64).to_le_bytes().to_vec()
    }

    fn desc_addr(t: &DescTable, id: DescId) -> Vec<u8> {
        addr((&t[id] as *const crate::desc::TypeDesc).cast())
    }

    fn val_addr(v: Val<'_>) -> Vec<u8> {
        addr(v.as_ptr().as_ptr().cast_const().cast())
    }

    fn dec(units: i128, tenths: i128) -> Scalar {
        Scalar::Decimal(Decimal(
            units * Decimal::ONE.0 + tenths * (Decimal::ONE.0 / 10),
        ))
    }

    #[test]
    fn the_walkthrough_is_byte_exact() {
        let (t, ids) = table();
        let arena = TestArena::new();
        let mut host = arena.host(&t);
        let mut cx = NativeCx::new(&mut host);

        // 1. prices
        let mut list = NewObj::list(&mut cx, &t[ids.prices], 3).unwrap();
        list.push_scalar(dec(1, 5)).unwrap();
        list.push_null().unwrap();
        list.push_scalar(dec(-2, 0)).unwrap();
        let prices = list.finish().unwrap();
        let mut want = hex("01 00 00 00 03 00 00 00");
        want.extend(desc_addr(&t, ids.prices));
        want.extend(hex("03 00 00 00 00 00 00 00
             00 00 16 7B 0D 12 D1 14 00 00 00 00 00 00 00 00
             00 00 00 00 00 00 00 00 00 00 00 00 00 00 00 00
             00 00 38 B1 98 92 3E E4 FF FF FF FF FF FF FF FF
             05 00 00 00 00 00 00 00"));
        let p = prices.val();
        assert_eq!(p.copy_bytes().unwrap(), want);
        assert_eq!(p.list_get(0).unwrap().as_scalar(), Some(dec(1, 5)));
        assert!(p.list_get(1).unwrap().is_null());
        assert_eq!(p.list_get(2).unwrap().as_scalar(), Some(dec(-2, 0)));

        // 2. customer, its address and its strings
        let aiko = NewObj::byte_string(&mut cx, &t[DescId::STR], b"Aiko").unwrap();
        let kyoto = NewObj::byte_string(&mut cx, &t[DescId::STR], b"Kyoto").unwrap();
        let mut want = hex("01 00 00 00 04 00 00 00");
        want.extend(desc_addr(&t, DescId::STR));
        want.extend(hex("41 69 6B 6F 00 00 00 00"));
        assert_eq!(aiko.val().copy_bytes().unwrap(), want);
        let mut want = hex("01 00 00 00 05 00 00 00");
        want.extend(desc_addr(&t, DescId::STR));
        want.extend(hex("4B 79 6F 74 6F 00 00 00"));
        assert_eq!(kyoto.val().copy_bytes().unwrap(), want);
        let (aiko_at, kyoto_at) = (val_addr(aiko.val()), val_addr(kyoto.val()));

        let mut a = NewObj::fields(&mut cx, &t[ids.address]).unwrap();
        a.set(0, kyoto).unwrap();
        a.set_null(1).unwrap();
        let address = a.finish().unwrap();
        let mut want = hex("01 00 00 00 00 00 00 00");
        want.extend(desc_addr(&t, ids.address));
        want.extend(kyoto_at);
        want.extend(hex("00 00 00 00 00 00 00 00"));
        assert_eq!(address.val().copy_bytes().unwrap(), want);
        assert!(address.val().field(1).unwrap().is_null());
        let address_at = val_addr(address.val());

        let mut c = NewObj::fields(&mut cx, &t[ids.customer]).unwrap();
        c.set(0, aiko).unwrap();
        c.set_scalar(1, Scalar::Bool(true)).unwrap();
        c.set_scalar(2, Scalar::Date(Date(19_814))).unwrap();
        c.set(3, address).unwrap();
        c.set_scalar(4, dec(12, 5)).unwrap();
        let customer = c.finish().unwrap();
        let mut want = hex("01 00 00 00 01 00 00 00");
        want.extend(desc_addr(&t, ids.customer));
        want.extend(address_at);
        want.extend(hex("00 00 62 AC C5 EB 78 AD 00 00 00 00 00 00 00 00"));
        want.extend(aiko_at);
        want.extend(hex("66 4D 00 00 01 00 00 00"));
        let cv = customer.val();
        assert_eq!(cv.copy_bytes().unwrap(), want);
        assert_eq!(cv.field(1).unwrap().as_scalar(), Some(Scalar::Bool(true)));
        let city = cv.field(3).unwrap().as_obj().unwrap().field(0).unwrap();
        assert_eq!(city.as_obj().unwrap().str(), Some("Kyoto"));

        // 3. quote: capturing takes a count of each captured value.
        let (customer_at, prices_at) = (val_addr(customer.val()), val_addr(prices.val()));
        let mut q = NewObj::closure(&mut cx, &t[ids.env], 7).unwrap();
        q.set(0, customer.clone()).unwrap();
        q.set(1, prices.clone()).unwrap();
        let quote = q.finish().unwrap();
        let mut want = hex("01 00 00 00 07 00 00 00");
        want.extend(desc_addr(&t, ids.env));
        want.extend(customer_at);
        want.extend(prices_at);
        let qv = quote.val();
        assert_eq!(qv.copy_bytes().unwrap(), want);
        assert_eq!(qv.closure_function(), Some(7));
        assert_eq!(
            &customer.val().copy_bytes().unwrap()[..4],
            &hex("02 00 00 00")[..]
        );
        assert_eq!(
            &prices.val().copy_bytes().unwrap()[..4],
            &hex("02 00 00 00")[..]
        );
        assert_eq!(t[ids.env].release(), &Release::Fields(vec![16, 24].into()));
        assert!(matches!(qv.field(0), Some(Item::Obj(v)) if v.ptr_eq(customer.val())));
    }
}
