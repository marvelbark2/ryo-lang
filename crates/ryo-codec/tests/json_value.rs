//! Values of the type `json` by the functions of their descriptor: compared,
//! hashed, written, copied out of a region, frozen and released (§6.3, §6.9).
#![forbid(unsafe_code)]

mod json_support;

use std::hash::{DefaultHasher, Hasher};
use std::sync::LazyLock;

use json_support::*;
use proptest::prelude::*;
use proptest::test_runner::Config;
use ryo_codec::json::natives::ToJson;
use ryo_rt::abi::{CallTypes, Item, NativeCx, Output, Owned, Val, Value, WriteStep};
use ryo_rt::cmp;
use ryo_rt::desc::{DescId, Format, OwnerBodies, Ret, TyRef};
use ryo_rt::rc::copy_out;
use ryo_rt::region::{FrozenHeap, Region, RegionHost};

fn equal(a: Val<'_>, b: Val<'_>) -> bool {
    let there = cmp::eq(&OwnerBodies, Item::Obj(a), Item::Obj(b)).unwrap();
    let back = cmp::eq(&OwnerBodies, Item::Obj(b), Item::Obj(a)).unwrap();
    assert_eq!(there, back);
    there
}

/// All that is given to the hasher, in one piece.
#[derive(Default)]
struct Fed(Vec<u8>);

impl Hasher for Fed {
    fn write(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
    }

    fn finish(&self) -> u64 {
        0
    }
}

/// The hash, and what goes into it.
fn hash(v: Val<'_>) -> (u64, Vec<u8>) {
    let mut hasher = DefaultHasher::new();
    cmp::hash(&OwnerBodies, Item::Obj(v), &mut hasher).unwrap();
    let mut fed = Fed::default();
    cmp::hash(&OwnerBodies, Item::Obj(v), &mut fed).unwrap();
    (hasher.finish(), fed.0)
}

/// A world without anything of its own.
fn plain() -> World {
    World::new([], [T::Json])
}

/// Each of a group is equal to each of the same and to none of another.
#[track_caller]
fn groups(groups: &[&[&str]]) {
    inside(&plain(), |cx, _, _| {
        let mut all = Vec::new();
        for (i, group) in groups.iter().enumerate() {
            all.extend(group.iter().map(|text| (i, *text, json_of(cx, text))));
        }
        for (i, x, a) in &all {
            for (j, y, b) in &all {
                let (a, b) = (a.val(), b.val());
                assert_eq!(equal(a, b), i == j, "{x} and {y}");
                assert_eq!(hash(a) == hash(b), i == j, "the hashes of {x} and {y}");
            }
        }
    });
}

// §6.3: the same value, whatever the text.

#[test]
fn numbers_are_equal_by_their_exact_value() {
    groups(&[
        &[
            "5", "5.0", "50e-1", "0.5e1", "5E0", "5e+0", "0.05E+2", "500e-2",
        ],
        &[
            "0",
            "-0",
            "0.0",
            "0e9",
            "-0.000E-7",
            "0e99999999999999999999999999",
        ],
        &["-5", "-5.0", "-50e-1"],
        &["10", "1e1", "1E+01", "1e0000000000000000000000000000001"],
        &["100000000000000000000000000000001"],
        &["100000000000000000000000000000002"],
        &["0.1", "1e-1", "0.10"],
        &["0.1000000000000000000000000000000001"],
        // No exponent is too long to be told from another.
        &["1e999999999", "10e999999998", "0.1e1000000000"],
        &["1e999999998", "0.001e1000000001"],
        &[
            "1e99999999999999999999999999999999999999999",
            "10e99999999999999999999999999999999999999998",
        ],
        &["1e99999999999999999999999999999999999999998"],
        &[
            "1e-99999999999999999999999999999999999999999",
            "0.1e-99999999999999999999999999999999999999998",
        ],
        &["1e-99999999999999999999999999999999999999998"],
        &[
            "1e100000000000000000000",
            "10e99999999999999999999",
            "0.01e100000000000000000002",
        ],
        &["120e-1", "12", "1.2e1", "1.20E1"],
        &["12e-1", "1.2"],
        &["9223372036854775808", "9223372036854775808.0"],
        &["9223372036854775807"],
    ]);
}

#[test]
fn neither_escapes_nor_the_order_of_members_make_a_difference() {
    groups(&[
        &[r#""a/é""#, r#""\u0061\/\u00e9""#, r#""a\/\u00E9""#],
        &[r#""🎈""#, r#""\ud83c\udf88""#],
        &[r#""\n""#, r#""\u000a""#, r#""\u000A""#],
        &[r#""\\n""#],
        &[
            r#"{"a":1,"b":[2,3]}"#,
            r#" { "b" : [2.0, 30e-1], "\u0061" : 1e0 } "#,
        ],
        &[r#"{"a":1,"b":[3,2]}"#],
        &[r#"{"b":1,"a":[2,3]}"#],
        &[r#"{"a":1}"#],
        &["{}"],
        &["[]"],
        &["[[]]"],
        &["[[],[]]"],
        &[r#""""#],
        &["null"],
        &["false"],
        &["true"],
        &[r#""true""#],
        &[r#""1""#],
        &["1"],
        &["[1]"],
        &["[1,1]"],
        &["[11]"],
        &[r#"["1",1]"#],
        &[r#"[1,"1"]"#],
        // Digits in a string and in a name are characters.
        &[r#"{"1.0":1}"#, r#"{"1.0":1.0}"#],
        &[r#"{"1":1}"#],
        &[r#"["1.0"]"#],
        &[r#"["1"]"#],
    ]);
}

#[test]
fn no_hash_is_the_beginning_of_another() {
    // Of two values that a list or a record has beside each other, the first
    // may not run into the second.
    inside(&plain(), |cx, _, _| {
        let texts = [
            "1", "11", "[1]", "[1,1]", r#""a""#, r#""ab""#, "1e5", "1e55", "null",
        ];
        let fed = texts.map(|t| hash(json_of(cx, t).val()).1);
        for (i, a) in fed.iter().enumerate() {
            for (j, b) in fed.iter().enumerate() {
                assert!(i == j || !b.starts_with(a), "{} and {}", texts[i], texts[j]);
            }
        }
    });
}

#[test]
fn a_json_lies_in_values_of_other_types() {
    // As a part of a list, and as a value of a map: there its functions are
    // asked for by the walk over the whole.
    let ty = list(map(T::Str, T::Json));
    let world = World::new([], [ty.clone()]);
    inside(&world, |cx, world, _| {
        let mut value = |json: &str| {
            let v = V::List(vec![V::Map(vec![(text("k"), js(json))])]);
            let Value::Obj(v) = make(cx, world, &ty, &v) else {
                panic!("an object")
            };
            v
        };
        let (a, b, c) = (value("[1.0]"), value("[1]"), value("[2]"));
        assert!(equal(a.val(), b.val()));
        assert_eq!(hash(a.val()), hash(b.val()));
        assert!(!equal(a.val(), c.val()));
    });
}

/// The plain decimal digits of `digits`·10^`exponent`, with a point, without
/// zeros at either end that mean nothing.
fn spelled(negative: bool, digits: &str, exponent: i32) -> String {
    let point = digits.len() as i32 + exponent;
    let whole: String = match point {
        ..=0 => String::new(),
        n => (0..n as usize)
            .map(|i| digits.chars().nth(i).unwrap_or('0'))
            .collect(),
    };
    let zeros = "0".repeat(point.min(0).unsigned_abs() as usize);
    let rest = digits.get(point.max(0) as usize..).unwrap_or("");
    let fraction = zeros + rest;
    let (whole, fraction) = (
        whole.trim_start_matches('0'),
        fraction.trim_end_matches('0'),
    );
    if whole.is_empty() && fraction.is_empty() {
        return "0".into();
    }
    format!("{}{whole}.{fraction}", if negative { "-" } else { "" })
}

/// Few digits, so that equal numbers come up in different spellings.
fn digit() -> impl Strategy<Value = char> {
    proptest::sample::select(vec!['0', '0', '1', '2'])
}

/// An exponent, whether its letter is a capital, and how many zeros it begins
/// with.
type Exponent = (i32, bool, usize);

/// A number of JSON with a small exponent, and its digits written out.
fn a_number() -> impl Strategy<Value = (String, String)> {
    let digits = |n| proptest::collection::vec(digit(), n);
    let exponent = proptest::option::of((-6i32..6, any::<bool>(), 0usize..3));
    let parts = (any::<bool>(), digits(1..6), digits(0..4), exponent);
    parts.prop_map(|(negative, whole, fraction, exponent)| {
        let [whole, fraction] = [whole, fraction].map(String::from_iter);
        number_of(negative, &whole, &fraction, exponent)
    })
}

/// That number as JSON has it, and its digits written out.
fn number_of(
    negative: bool,
    whole: &str,
    fraction: &str,
    exponent: Option<Exponent>,
) -> (String, String) {
    let whole = match whole.trim_start_matches('0') {
        "" => "0",
        whole => whole,
    };
    let mut text = format!("{}{whole}", if negative { "-" } else { "" });
    if !fraction.is_empty() {
        text += &format!(".{fraction}");
    }
    let mut size = -(fraction.len() as i32);
    if let Some((n, capital, zeros)) = exponent {
        size += n;
        text.push(if capital { 'E' } else { 'e' });
        text += match (n < 0, capital) {
            (true, _) => "-",
            (false, true) => "+",
            (false, false) => "",
        };
        text += &format!("{}{}", "0".repeat(zeros), n.unsigned_abs());
    }
    let spelled = spelled(negative, &format!("{whole}{fraction}"), size);
    (text, spelled)
}

fn config(cases: u32) -> Config {
    Config {
        cases: if cfg!(miri) { 8 } else { cases },
        failure_persistence: None,
        ..Config::default()
    }
}

proptest! {
    #![proptest_config(config(3000))]

    #[test]
    fn numbers_agree_with_their_digits_written_out(a in a_number(), b in a_number()) {
        inside(&plain(), |cx, _, _| {
            let (x, y) = (json_of(cx, &a.0), json_of(cx, &b.0));
            let same = a.1 == b.1;
            prop_assert_eq!(equal(x.val(), y.val()), same, "{} and {}", &a.0, &b.0);
            prop_assert_eq!(hash(x.val()) == hash(y.val()), same, "{} and {}", &a.0, &b.0);
            // The digits are a number too, with an empty side filled up.
            let whole = match a.1.split_once('.') {
                None => a.1.clone(),
                Some((w, f)) => {
                    let w = if w.is_empty() || w == "-" { format!("{w}0") } else { w.into() };
                    if f.is_empty() { w } else { format!("{w}.{f}") }
                }
            };
            prop_assert!(equal(x.val(), json_of(cx, &whole).val()), "{} and {}", &a.0, whole);
            Ok(())
        })?;
    }
}

// The body.

#[test]
fn the_encoding_comes_out_for_json_and_for_a_column() {
    let text = r#"{"\n":[1.0,-0,1E3],"é":{"a":"\"","b":null}}"#;
    inside(&plain(), |cx, _, _| {
        for format in [Format::Json, Format::Column] {
            let v = json_of(cx, &format!(" {text} "));
            let out = Output::from(b"> ".to_vec());
            match cx.write_owned(v, format, out) {
                WriteStep::Done(out) => {
                    assert_eq!(out.as_bytes(), format!("> {text}").as_bytes());
                }
                step => panic!("{step:?}"),
            }
        }
    });
}

#[test]
fn members_are_in_the_order_of_the_bytes_of_their_names() {
    let v =
        r#"{"b":1,"é":2,"a\u0000":3,"":4,"a":5,"🎈":6,"B":7,"\uffff":8,"aa":9,"\"":10,"\t":11}"#;
    let names = [
        "", "\\t", "\\\"", "B", "a", "a\\u0000", "aa", "b", "é", "\u{ffff}", "🎈",
    ];
    inside(&plain(), |cx, _, _| {
        let v = json_of(cx, v);
        let text = text_of_json(cx, v);
        let mut at = 0;
        for name in names {
            let found = text[at..].find(&format!("\"{name}\":"));
            at += found.unwrap_or_else(|| panic!("{name} in {text}"));
        }
    });
}

#[test]
fn a_body_is_not_much_larger_than_its_text() {
    let texts = [
        "1".into(),
        format!("[{}1]", "1,".repeat(5000)),
        format!("[{}[]]", "[],".repeat(5000)),
        format!(r#"["{}"]"#, "x".repeat(5000)),
        {
            let one = |i| format!(r#""{i}":0"#);
            format!("{{{}}}", (0..5000).map(one).collect::<Vec<_>>().join(","))
        },
    ];
    inside(&plain(), |cx, _, _| {
        for text in &texts {
            let v = json_of(cx, text);
            let size = v.val().body_bytes().unwrap().len();
            assert!(size <= 3 * text.len() + 8, "{size} for {}", text.len());
        }
    });
}

/// A type that can be nested as deep as one likes.
static TREES: LazyLock<World> = LazyLock::new(|| World::new([tree_decl()], []));

/// A `json` with so many levels, which only a program can make.
fn deep<'r>(cx: &mut NativeCx<'_, 'r>, world: &'r World, depth: usize) -> Owned<'r> {
    let tree = tree(cx, world, depth);
    let of = [Ret::Value(TyRef::of(world.desc(&named("Tree"))))];
    let types = CallTypes::new(&of).with_result(DescId::JSON);
    match call::<ToJson>(cx, &[tree], types) {
        (Ok(Value::Obj(v)), 0) => v,
        other => panic!("{other:?}"),
    }
}

/// Copies a value out and freezes it, and looks at all three.
fn goes_everywhere(world: &World, v: &Owned<'_>, text: &str) {
    let other = Region::new();
    {
        let mut to = RegionHost::new(&other, &world.descs);
        let copy = copy_out(v.val(), &to, &[]).unwrap();
        assert!(!copy.val().ptr_eq(v.val()));
        assert!(equal(v.val(), copy.val()));
        assert_eq!(hash(v.val()), hash(copy.val()));
        let mut cx = to.cx();
        assert!(text_of_json(&mut cx, copy.clone()) == text);
        assert_eq!(other.stats().live(), 1);
        drop(copy);
    }
    assert_eq!(other.stats().live(), 0);

    let heap = FrozenHeap::new(&world.descs);
    let frozen = heap.freeze(v.val()).unwrap();
    assert!(equal(v.val(), frozen.val()));
    assert_eq!(hash(v.val()), hash(frozen.val()));
    let mut host = RegionHost::new(&other, &world.descs);
    assert!(text_of_json(&mut host.cx(), frozen.owned()) == text);
}

#[test]
fn a_json_goes_to_another_region_and_into_a_frozen_heap() {
    let world = plain();
    for text in [
        "null",
        "1e999",
        r#""\"""#,
        "[]",
        r#"{"a":[1.0,{"b":""}],"c":{}}"#,
    ] {
        inside(&world, |cx, world, _| {
            let v = json_of(cx, text);
            goes_everywhere(world, &v, text);
        });
    }
}

#[test]
fn a_json_of_any_depth_goes_wherever_others_do() {
    // The other tests of this file are for what a deep one means. This one is
    // for the stack.
    let depth = if cfg!(miri) { 500 } else { 100_000 };
    on_little_stack(move || {
        inside_and(&TREES, service(&TREES), |cx, world, _, _| {
            let v = deep(cx, world, depth);
            goes_everywhere(world, &v, &tree_json(depth));
            let other = deep(cx, world, depth - 1);
            assert!(!equal(v.val(), other.val()));
            assert_ne!(hash(v.val()), hash(other.val()));
        });
    });
}
