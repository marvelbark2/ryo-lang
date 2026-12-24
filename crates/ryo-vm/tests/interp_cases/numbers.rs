//! Arithmetic, and the conversions of numbers.

use ryo_ir::image::ConstValue;
use ryo_ir::lir::id::TypeId;

use super::{Case, Kit, small, small_with};

pub fn cases() -> Vec<Case> {
    let mut all = ints();
    all.extend(decimals());
    all.extend(floats());
    all.extend(times());
    all.extend(conversions());
    all
}

const MAX: &str = "$9223372036854775807";
const MIN: &str = "$-9223372036854775808";

fn ints() -> Vec<Case> {
    let two = "$int, $int";
    vec![
        small(
            "int_add",
            two,
            "$int",
            "r9 = int_add r0, r1 @2:3",
            &[
                ("adds", "$2, $-5 => $-3"),
                ("reaches the end", &format!("{MAX}, $0 => {MAX}")),
                (
                    "goes past the end",
                    &format!("{MAX}, $1 => fault overflow 2:3"),
                ),
            ],
        ),
        small(
            "int_sub",
            two,
            "$int",
            "r9 = int_sub r0, r1 @2:3",
            &[
                ("subtracts", "$2, $-5 => $7"),
                (
                    "goes past the end",
                    &format!("{MIN}, $1 => fault overflow 2:3"),
                ),
            ],
        ),
        small(
            "int_mul",
            two,
            "$int",
            "r9 = int_mul r0, r1 @2:3",
            &[
                ("multiplies", "$-3, $7 => $-21"),
                (
                    "goes past the end",
                    &format!("{MIN}, $-1 => fault overflow 2:3"),
                ),
            ],
        ),
        small(
            "int_rem",
            two,
            "$int",
            "r9 = int_rem r0, r1 @2:3",
            &[
                ("has the sign of the left", "$-7, $3 => $-1"),
                ("of a positive one", "$7, $-3 => $1"),
                ("of the least by -1", &format!("{MIN}, $-1 => $0")),
                ("by zero", "$7, $0 => fault division_by_zero 2:3"),
            ],
        ),
        small(
            "int_div",
            two,
            "$decimal",
            "r9 = int_div r0, r1 @2:3",
            &[
                ("gives a decimal", "$7, $2 => $3.5"),
                (
                    "rounds at the last place",
                    "$2, $3 => $0.666666666666666667",
                ),
                ("by zero", "$0, $0 => fault division_by_zero 2:3"),
            ],
        ),
        small(
            "int_neg",
            "$int",
            "$int",
            "r9 = int_neg r0 @2:3",
            &[
                ("negates", "$7 => $-7"),
                ("the least", &format!("{MIN} => fault overflow 2:3")),
            ],
        ),
        small(
            "not",
            "$bool",
            "$bool",
            "r9 = not r0",
            &[
                ("of true", "$true => $false"),
                ("of false", "$false => $true"),
            ],
        ),
    ]
}

/// A kit with the ends of `decimal`.
fn with_decimals(name: &str) -> Kit {
    let mut kit = Kit::new(name);
    kit.constant("most", TypeId::DECIMAL, ConstValue::Decimal(i128::MAX));
    kit.constant("least", TypeId::DECIMAL, ConstValue::Decimal(i128::MIN));
    kit
}

fn decimals() -> Vec<Case> {
    let two = |name, runs| {
        let line = format!("r9 = {name} r0, r1 @2:3");
        let kit = with_decimals(name);
        small_with(kit, "$decimal, $decimal", "$decimal", &line, runs)
    };
    vec![
        two(
            "dec_add",
            &[
                ("adds", "$1.5, $-0.25 => $1.25"),
                (
                    "goes past the end",
                    "$most, $0.000000000000000001 => fault overflow 2:3",
                ),
            ],
        ),
        two(
            "dec_sub",
            &[
                ("subtracts", "$1.5, $-0.25 => $1.75"),
                (
                    "goes past the end",
                    "$least, $0.000000000000000001 => fault overflow 2:3",
                ),
            ],
        ),
        two(
            "dec_mul",
            &[
                ("multiplies", "$1.5, $-0.25 => $-0.375"),
                ("goes past the end", "$most, $1.5 => fault overflow 2:3"),
            ],
        ),
        two(
            "dec_div",
            &[
                ("divides", "$1.0, $-8.0 => $-0.125"),
                ("goes past the end", "$most, $0.5 => fault overflow 2:3"),
                ("by zero", "$1.5, $0.0 => fault division_by_zero 2:3"),
            ],
        ),
        two(
            "dec_rem",
            &[
                ("has the sign of the left", "$-7.5, $2.0 => $-1.5"),
                ("by zero", "$1.5, $0.0 => fault division_by_zero 2:3"),
            ],
        ),
        small_with(
            with_decimals("dec_neg"),
            "$decimal",
            "$decimal",
            "r9 = dec_neg r0 @2:3",
            &[
                ("negates", "$1.5 => $-1.5"),
                ("the least", "$least => fault overflow 2:3"),
            ],
        ),
        small(
            "dec_places",
            "$decimal",
            "$int",
            "r9 = dec_places r0",
            &[
                ("of a whole number", "$1500.0 => $0"),
                ("of a fraction", "$-1.50 => $1"),
                ("of the smallest", "$0.000000000000000001 => $18"),
            ],
        ),
    ]
}

/// A kit with the floats that have no digits.
fn with_floats(name: &str) -> Kit {
    let mut kit = Kit::new(name);
    for (name, f) in [("inf", f64::INFINITY), ("nan", f64::NAN), ("zero_", -0.0)] {
        kit.constant(name, TypeId::FLOAT, ConstValue::Float(f.to_bits()));
    }
    kit
}

fn floats() -> Vec<Case> {
    let two = |name, runs| {
        let line = format!("r9 = {name} r0, r1");
        small_with(with_floats(name), "$float, $float", "$float", &line, runs)
    };
    vec![
        two(
            "float_add",
            &[
                ("adds", "$1.5f, $0.25f => $1.75f"),
                ("rounds", "$0.1f, $0.2f => $0.30000000000000004f"),
            ],
        ),
        two("float_sub", &[("subtracts", "$1.5f, $0.25f => $1.25f")]),
        two("float_mul", &[("multiplies", "$1.5f, $-0.25f => $-0.375f")]),
        two(
            "float_div",
            &[
                ("divides", "$1.5f, $-0.25f => $-6.0f"),
                ("by zero", "$1.5f, $0.0f => $inf"),
            ],
        ),
        two(
            "float_rem",
            &[("has the sign of the left", "$-7.5f, $2.0f => $-1.5f")],
        ),
        small_with(
            with_floats("float_neg"),
            "$float",
            "$float",
            "r9 = float_neg r0",
            &[("negates", "$1.5f => $-1.5f"), ("zero", "$0.0f => $zero_")],
        ),
    ]
}

/// A kit with durations and times by their microseconds.
fn with_times(name: &str) -> Kit {
    let mut kit = Kit::new(name);
    for (name, n) in [
        ("d0", 0),
        ("d2", 2),
        ("d3", 3),
        ("d5", 5),
        ("d15", 15),
        ("d_3", -3),
        ("d_2", -2),
        ("d_max", i64::MAX),
        ("d_min", i64::MIN),
    ] {
        kit.constant(name, TypeId::DURATION, ConstValue::Duration(n));
    }
    // The first and the last microsecond that a `time` can be.
    for (name, n) in [
        ("t1", 1),
        ("t4", 4),
        ("t_first", -62_135_596_800_000_000),
        ("t_last", 253_402_300_799_999_999),
    ] {
        kit.constant(name, TypeId::TIME, ConstValue::Time(n));
    }
    kit
}

fn times() -> Vec<Case> {
    let case = |name, from, to, runs| {
        let line = match name {
            "duration_neg" => "r9 = duration_neg r0 @2:3".into(),
            _ => format!("r9 = {name} r0, r1 @2:3"),
        };
        small_with(with_times(name), from, to, &line, runs)
    };
    let two = "$duration, $duration";
    vec![
        case(
            "duration_add",
            two,
            "$duration",
            &[
                ("adds", "$d5, $d_3 => $d2"),
                ("goes past the end", "$d_max, $d2 => fault overflow 2:3"),
            ],
        ),
        case(
            "duration_sub",
            two,
            "$duration",
            &[
                ("subtracts", "$d2, $d5 => $d_3"),
                ("goes past the end", "$d_min, $d2 => fault overflow 2:3"),
            ],
        ),
        case(
            "duration_neg",
            "$duration",
            "$duration",
            &[
                ("negates", "$d_3 => $d3"),
                ("the least", "$d_min => fault overflow 2:3"),
            ],
        ),
        case(
            "duration_mul",
            "$duration, $int",
            "$duration",
            &[
                ("multiplies", "$d5, $3 => $d15"),
                ("goes past the end", "$d_max, $2 => fault overflow 2:3"),
            ],
        ),
        case(
            "duration_div",
            "$duration, $int",
            "$duration",
            &[
                ("divides", "$d15, $3 => $d5"),
                ("the least by -1", "$d_min, $-1 => fault overflow 2:3"),
                ("by zero", "$d15, $0 => fault division_by_zero 2:3"),
            ],
        ),
        case(
            "duration_ratio",
            two,
            "$decimal",
            &[
                ("is a decimal", "$d3, $d2 => $1.5"),
                ("by nothing", "$d3, $d0 => fault division_by_zero 2:3"),
            ],
        ),
        case(
            "time_add",
            "$time, $duration",
            "$time",
            &[
                ("is later", "$t1, $d3 => $t4"),
                ("goes past the end", "$t_last, $d2 => fault overflow 2:3"),
            ],
        ),
        case(
            "time_sub",
            "$time, $duration",
            "$time",
            &[
                ("is earlier", "$t4, $d3 => $t1"),
                ("goes past the end", "$t_first, $d2 => fault overflow 2:3"),
            ],
        ),
        case(
            "time_diff",
            "$time, $time",
            "$duration",
            &[("is a duration", "$t1, $t4 => $d_3")],
        ),
    ]
}

fn conversions() -> Vec<Case> {
    vec![
        small(
            "int_to_dec",
            "$int",
            "$decimal",
            "r9 = int_to_dec r0",
            &[(
                "is exact",
                "$-9223372036854775808 => $-9223372036854775808.0",
            )],
        ),
        small(
            "int_to_float",
            "$int",
            "$float",
            "r9 = int_to_float r0",
            &[
                ("is exact for a small one", "$-3 => $-3.0f"),
                // 2⁵³ + 1 lies between two floats; the even one is below.
                ("rounds", "$9007199254740993 => $9007199254740992.0f"),
            ],
        ),
        small_with(
            with_decimals("dec_to_int"),
            "$decimal",
            "$int",
            "r9 = dec_to_int r0 @2:3",
            &[
                ("of a whole number", "$-3.0 => $-3"),
                ("of a fraction", "$2.5 => fault conversion 2:3"),
                ("of one too large", "$most => fault conversion 2:3"),
            ],
        ),
        small(
            "dec_to_float",
            "$decimal",
            "$float",
            "r9 = dec_to_float r0",
            &[("is the nearest", "$0.1 => $0.1f")],
        ),
        small_with(
            with_floats("float_to_int"),
            "$float",
            "$int",
            "r9 = float_to_int r0 @2:3",
            &[
                ("of a whole number", "$-3.0f => $-3"),
                ("of a fraction", "$2.5f => fault conversion 2:3"),
                ("of no number", "$nan => fault conversion 2:3"),
            ],
        ),
        small_with(
            with_floats("float_to_dec"),
            "$float",
            "$decimal",
            "r9 = float_to_dec r0 @2:3",
            &[
                ("goes by the text", "$0.1f => $0.1"),
                ("of one too large", "$inf => fault conversion 2:3"),
            ],
        ),
    ]
}
