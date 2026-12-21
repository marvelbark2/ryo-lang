//! §2.6 Numeric literals.

use ryo_syntax::SyntaxKind as K;

use crate::support::{check, check_everywhere, kinds, rules};

/// Each of `texts` is one token of `kind`, with no error, in every context.
#[track_caller]
fn each_is(kind: K, texts: &[&str]) {
    for text in texts {
        check_everywhere(text, &[&format!("{} {text}", kind.name())]);
        // The same before an operator, a bracket and a line end.
        for after in ["+", ")", "\n", ",", "]", " x"] {
            assert_eq!(kinds(&format!("{text}{after}"))[0], kind, "{text}{after}");
        }
    }
}

/// Each of `texts` is one token of `kind` with one error over all of it.
#[track_caller]
fn each_is_malformed(kind: K, texts: &[&str]) {
    for text in texts {
        check_everywhere(
            &format!("{text} x"),
            &[
                &format!("{} {text} !LEX0010@0..{}", kind.name(), text.len()),
                "LOWER x",
            ],
        );
    }
}

#[test]
fn integers() {
    rules(&["G-INT", "G-dec", "G-hexdigit", "G-bindigit"]);
    each_is(
        K::INT,
        &[
            "0",
            "7",
            "42",
            "1_000",
            "1_2_3",
            "007",
            "0x0",
            "0xFf",
            "0xDEAD_beef",
            "0x1_f",
            "0b0",
            "0b1010_1010",
            "0b1_0",
        ],
    );
    // One underscore at a time, between digits only.
    each_is_malformed(
        K::INT,
        &[
            "1__0", "1_", "1_000_", "0x", "0x_1", "0xg", "0x1_", "0x1__0", "0xffz", "0b", "0b_1",
            "0b2", "0b12", "0b1_", "0X1", "0B1", "0o7",
        ],
    );
}

#[test]
fn the_range_of_a_number_is_not_the_lexers() {
    rules(&["R-2.6-1", "R-2.6-2"]);
    each_is(
        K::INT,
        &[
            "9223372036854775807",
            "9223372036854775808",
            "0xffffffffffffffffff",
        ],
    );
    each_is(K::DECIMAL, &["0.1234567890123456789012"]);
    // A sign is an operator.
    check("-1", &["MINUS -", "INT 1"]);
    check("a-1", &["LOWER a", "MINUS -", "INT 1"]);
}

#[test]
fn decimals() {
    rules(&["G-DECIMAL", "R-2.6-2"]);
    each_is(K::DECIMAL, &["0.0", "1.50", "1_000.000_1", "00.1"]);
    each_is_malformed(
        K::DECIMAL,
        &["1.5_", "1.5__0", "1.5x", "1.5ms", "1.5kb", "1.0d"],
    );
}

#[test]
fn floats() {
    rules(&["G-FLOAT", "R-2.6-3"]);
    each_is(
        K::FLOAT,
        &[
            "1f",
            "1.5f",
            "1e3f",
            "1E3f",
            "1e+3f",
            "1.5e-10f",
            "1_0.0_1e1_0f",
            "0f",
        ],
    );
    each_is_malformed(K::FLOAT, &["1ff", "1f3", "1.5f_", "1e3fx"]);
    // An exponent makes a number only with its `f`. The run is the number
    // as far as it was meant to go.
    each_is_malformed(
        K::INT,
        &[
            "1e5", "1e+5", "1E-5", "1e", "1e5_f", "1e+5x", "1e_5f", "1ef",
        ],
    );
    each_is_malformed(K::DECIMAL, &["1.5e5", "1.5e-5", "1.5e"]);
    // Without a digit after the sign the sign is an operator.
    check("1e+", &["INT 1e !LEX0010@0..2", "PLUS +"]);
    check("1e+f", &["INT 1e !LEX0010@0..2", "PLUS +", "LOWER f"]);
    check("1e+x", &["INT 1e !LEX0010@0..2", "PLUS +", "LOWER x"]);
    // `e` is a digit in a hexadecimal number, which has no exponent.
    check("0x1e+5", &["INT 0x1e", "PLUS +", "INT 5"]);
}

#[test]
fn durations() {
    rules(&["G-DURATION", "R-2.6-4"]);
    each_is(K::DURATION, &["1ms", "30s", "5m", "1_0h", "0d"]);
    each_is_malformed(
        K::DURATION,
        &[
            "5sec", "1min", "2hours", "3days", "1s_", "1h30m", "1mss", "1m2",
        ],
    );
    each_is_malformed(K::INT, &["1us", "1ns", "1y", "1w"]);
}

#[test]
fn sizes() {
    rules(&["G-SIZE", "R-2.6-5"]);
    each_is(K::SIZE, &["1kb", "10mb", "1_0gb"]);
    each_is_malformed(K::SIZE, &["1kbs", "1mb2", "1gb_"]);
    each_is_malformed(K::INT, &["1k", "1g", "1tb", "1b", "1KB", "1kB", "1G"]);
    // `m` is a duration until a `b` follows it.
    each_is_malformed(K::DURATION, &["1mB", "1mx"]);
}

#[test]
fn nothing_of_a_name_may_follow_a_number() {
    rules(&["R-2.6-6"]);
    each_is_malformed(K::INT, &["1a", "1A", "1_a", "1é", "1名x", "0xfé"]);
    each_is_malformed(K::DURATION, &["1sé"]);
    // What is not of a name may.
    check("1—2", &["INT 1", "ERROR_TOKEN — !LEX0003@1..4", "INT 2"]);
    check("1\"a\"", &["INT 1", "STRING \"a\""]);
    check("1[0]", &["INT 1", "L_BRACK [", "INT 0", "R_BRACK ]"]);
}

#[test]
fn the_longest_number_is_read() {
    rules(&["R-2.6-7"]);
    check("1..5", &["INT 1", "DOT_DOT ..", "INT 5"]);
    check("1..<5", &["INT 1", "DOT_DOT_LT ..<", "INT 5"]);
    check(
        "1.max(2)",
        &[
            "INT 1",
            "DOT .",
            "LOWER max",
            "L_PAREN (",
            "INT 2",
            "R_PAREN )",
        ],
    );
    check("1.5.5", &["DECIMAL 1.5", "DOT .", "INT 5"]);
    check("1.f", &["INT 1", "DOT .", "LOWER f"]);
    check("1._5", &["INT 1", "DOT .", "LOWER _5"]);
    check("1.5..2", &["DECIMAL 1.5", "DOT_DOT ..", "INT 2"]);
    check("5s.a", &["DURATION 5s", "DOT .", "LOWER a"]);
    check(".5", &["DOT .", "INT 5"]);
    check("1.", &["INT 1", "DOT ."]);
    check("0x1.5", &["INT 0x1", "DOT .", "INT 5"]);
    // A name can hold digits; a number begins only where no name does.
    check(
        "a1 _1 a.1",
        &["LOWER a1", "LOWER _1", "LOWER a", "DOT .", "INT 1"],
    );
}
