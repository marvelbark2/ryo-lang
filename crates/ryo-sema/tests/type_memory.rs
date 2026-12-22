//! The memory of the type table: a million record types of four fields, all of
//! them different, take at most 200 MiB without their names, as
//! [`Types::heap_bytes`] counts them to the byte. The fields are not written in
//! the order of their names, so every type has a writing and an identity of its
//! own.

#![forbid(unsafe_code)]

use ryo_sema::ty::{Field, Ty, Types};

const TYPES: usize = 1_000_000;
const BUDGET: usize = 200 * 1024 * 1024;

#[test]
fn a_million_record_types_fit_the_budget() {
    let mut types = Types::new();
    let names: Vec<_> = (0..1000).map(|n| types.name(&format!("f{n:03}"))).collect();
    let (y, z) = (types.name("y"), types.name("z"));
    let scalars = [Ty::INT, Ty::STR, Ty::BOOL, Ty::DECIMAL];
    let start = types.len();
    let mut last = Ty::INT;
    for n in 0..TYPES {
        let (a, b) = (n % 1000, n / 1000);
        let mut fields = [
            Field::required(z, scalars[a % 4]),
            Field::optional(names[a], Ty::STR),
            Field::required(names[(a + 1 + b % 499) % 1000], scalars[b / 499 % 4]),
            Field::required(y, Ty::TIME),
        ];
        if b % 2 == 1 {
            fields.swap(1, 2);
        }
        let ty = types.record(&fields);
        assert!(ty != last && types.identity(ty).as_ty() != ty);
        last = ty;
    }
    assert_eq!(
        types.len() - start,
        2 * TYPES,
        "each type and its identity are new"
    );
    let bytes = types.heap_bytes();
    println!(
        "{TYPES} record types of 4 fields: {bytes} bytes, {} MiB",
        bytes >> 20
    );
    assert!(bytes <= BUDGET, "{bytes} bytes are more than {BUDGET}");
}
