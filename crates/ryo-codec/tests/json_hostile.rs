//! What a client may send to do harm: JSON of 1 MiB that would be dear to read
//! if anything were quadratic, or recursive, or without a limit; and what a
//! program does with a large `json` of a client.

#![forbid(unsafe_code)]

mod json_support;

use std::hash::{DefaultHasher, Hasher};
use std::hint::black_box;
use std::sync::LazyLock;
use std::time::Duration;

use json_support::*;
use rustix::time::{ClockId, clock_gettime};
use ryo_codec::json::natives::{At, Decode, Get, JsonText, ParseJson};
use ryo_codec::json::{self, NotJson, Refused};
use ryo_codec::text::Findings;
use ryo_plan::codec::Boundary::{self, Body, Client};
use ryo_rt::abi::{CallTypes, Item, NativeCx, Owned, Value};
use ryo_rt::cmp;
use ryo_rt::desc::{DescId, OwnerBodies, Ret, TyRef};
use ryo_rt::layout::Scalar;
use ryo_rt::text::value::new_str;

const MIB: usize = 1 << 20;

/// How many fields the record `Wide` has.
const WIDE: usize = 200;

fn world() -> World {
    let wide: Vec<F> = (0..WIDE).map(|i| opt(format!("f{i}"), T::Int)).collect();
    let decls = [
        tree_decl(),
        record("Wide", wide),
        record("Pair", [opt("a", T::Int), opt("b", T::Str)]),
        record("Two", [opt("x", list(T::Int)), opt("y", T::Json)]),
        cases("Shape", [("dot", vec![]), ("line", vec![opt("x", T::Int)])]),
    ];
    let roots = [
        T::Json,
        T::Int,
        T::Decimal,
        T::Float,
        T::Str,
        T::Bytes,
        T::IdInt,
        list(T::Json),
        list(named("Wide")),
        list(named("Pair")),
        list(named("Shape")),
        map(T::Str, T::Int),
        map(T::Str, list(T::IdStr)),
        map(T::Str, list(T::Int)),
        map(T::Str, list(named("Shape"))),
        map(T::Str, list(named("Pair"))),
    ];
    World::new(decls, roots)
}

/// The processor time that this thread took for `work`. Time in which the
/// machine did something else is not in it.
fn cost(work: impl FnOnce()) -> Duration {
    let now = || {
        let t = clock_gettime(ClockId::ThreadCPUTime);
        Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
    };
    let start = now();
    work();
    now() - start
}

/// Whether `work` for one input of 1 MiB costs about what it does for 16 of
/// 64 KiB, which are as many bytes. Something quadratic costs 16 times that. A
/// sort, and caches that hold only the short ones, have some room below.
///
/// The least of several rounds counts, on both sides, and one good round is
/// enough: what is quadratic has none.
#[track_caller]
fn costs_what_its_bytes_do(mut work: impl FnMut(usize)) {
    let [mut short, mut long] = [Duration::MAX; 2];
    for _ in 0..6 {
        short = short.min(cost(|| (0..16).for_each(|_| work(MIB / 16))));
        long = long.min(cost(|| work(MIB)));
        if long < short * 5 {
            return;
        }
    }
    panic!("16 short ones cost {short:?}, and a long one {long:?}");
}

#[test]
#[should_panic(expected = "16 short ones cost")]
fn what_is_quadratic_is_seen() {
    costs_what_its_bytes_do(|n| {
        let steps = (n / 1024).pow(2);
        black_box((0..steps).fold(0, |a, b| black_box(a ^ b)));
    });
}

/// Inputs of some 64 KiB and 1 MiB.
struct Inputs([(usize, String); 2]);

impl Inputs {
    #[track_caller]
    fn new(input: impl Fn(usize) -> String) -> Inputs {
        Inputs([MIB / 16, MIB].map(|n| {
            let text = input(n);
            let len = text.len();
            assert!(len > n / 2 && len < n * 5 / 4, "{len}");
            (n, text)
        }))
    }

    fn of(&self, n: usize) -> &str {
        &self.0.iter().find(|i| i.0 == n).unwrap().1
    }
}

/// How a reading ended, without a look at the value or the problems, which
/// costs more than the reading does.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Ended {
    Read,
    /// So many problems.
    Wrong(usize),
    Refused(NotJson),
}

fn end<'r, X>(findings: &Findings<'r>, read: Result<X, Refused>) -> Ended {
    match read {
        Ok(_) => match findings.problems.len() {
            0 => Ended::Read,
            n => Ended::Wrong(n),
        },
        Err(Refused::NotJson(reason)) => Ended::Refused(reason),
        Err(Refused::Fault(fault)) => panic!("{fault:?}"),
    }
}

/// Reads an input as a type to the end of the first step.
fn first_step(world: &World, ty: &T, boundary: Boundary, json: &str) -> Ended {
    inside(world, |cx, world, _| {
        let mut findings = Findings::new();
        let read = json::read(
            cx,
            world.program(ty),
            boundary,
            0,
            json.as_bytes(),
            &mut findings,
        );
        end(&findings, read)
    })
}

fn as_json(world: &World, json: &str) -> Ended {
    inside(world, |cx, _, _| {
        let mut findings = Findings::new();
        let read = json::read_value(cx, 0, json.as_bytes(), &mut findings);
        end(&findings, read)
    })
}

/// Reads inputs of 64 KiB and 1 MiB as each of the types and as a `json`, at a
/// strict and at a lenient boundary, and tells whether the work grows as they
/// do. Gives how the long one ended each time.
#[track_caller]
fn grows_as_claimed(types: &[T], input: impl Fn(usize) -> String) -> Vec<Ended> {
    let world = world();
    let inputs = Inputs::new(input);
    let mut all = Vec::new();
    for ty in types {
        for boundary in [Body, Client] {
            let mut ended = None;
            costs_what_its_bytes_do(|n| {
                ended = Some(first_step(&world, ty, boundary, inputs.of(n)));
            });
            all.extend(ended);
        }
    }
    let mut ended = None;
    costs_what_its_bytes_do(|n| ended = Some(as_json(&world, inputs.of(n))));
    all.extend(ended);
    all
}

use Ended::{Read, Refused as No, Wrong};

// Deep.

#[test]
fn nothing_but_opening_brackets() {
    on_little_stack(|| {
        let too_deep = vec![No(NotJson::TooDeep); 5];
        let types = [T::Json, T::Int];
        assert_eq!(grows_as_claimed(&types, |n| "[".repeat(n)), too_deep);
        let objects = |n| r#"{"sub":"#.repeat(n / 7);
        assert_eq!(
            grows_as_claimed(&[T::Int, named("Tree")], objects),
            too_deep
        );
    });
}

// Many records of nothing.

#[test]
fn empty_records_of_a_type_with_many_fields() {
    // Each would open 200 fields, for three bytes.
    let many = |n: usize| format!("[{}]", vec!["{}"; n / 3].join(","));
    let types = [list(named("Wide"))];
    let refused = No(NotJson::TooManyFields);
    assert_eq!(grows_as_claimed(&types, many), [refused, refused, Read]);
    let count = MIB / 3;
    // One that has no case is told, but not all of them are.
    let types = [list(named("Shape"))];
    assert_eq!(
        grows_as_claimed(&types, many),
        [Wrong(count), Wrong(count), Read]
    );
}

// Long paths.

#[test]
fn one_long_key_above_many_values() {
    let of = |item: &'static str| {
        move |n: usize| {
            let key = "k".repeat(n / 2);
            let items = vec![item; n / 2 / (item.len() + 1)].join(",");
            format!(r#"{{"{key}":[{items}]}}"#)
        }
    };
    let too_long = No(NotJson::PathsTooLong);
    // Something to tell at each, or an `id` that may be told later.
    let shapes = [map(T::Str, list(named("Shape")))];
    assert_eq!(
        grows_as_claimed(&shapes, of("{}")),
        [too_long, too_long, Read]
    );
    let ints = [map(T::Str, list(T::Int))];
    assert_eq!(
        grows_as_claimed(&ints, of("[]")),
        [too_long, too_long, Read]
    );
    let ids = [map(T::Str, list(T::IdStr))];
    assert_eq!(
        grows_as_claimed(&ids, of(r#""a""#)),
        [too_long, too_long, Read]
    );
    // A record pays for the paths of its fields before it is read.
    let pairs = [map(T::Str, list(named("Pair")))];
    assert_eq!(
        grows_as_claimed(&pairs, of(r#"{"a":1}"#)),
        [too_long, too_long, Read]
    );
    // Nothing to tell, so no path is made.
    assert_eq!(grows_as_claimed(&ints, of("1")), [Read; 3]);
}

#[test]
fn a_repeated_member_below_a_long_key_in_a_json() {
    let ended = grows_as_claimed(&[], |n| {
        let key = "k".repeat(n / 2);
        let items = vec![r#"{"a":1,"a":2}"#; n / 28].join(",");
        format!(r#"{{"{key}":[{items}]}}"#)
    });
    assert_eq!(ended, [No(NotJson::PathsTooLong)]);
}

// Many members.

/// An object of members that `one` gives, some `n` bytes long.
fn members(n: usize, len: usize, one: impl Fn(usize) -> String) -> String {
    let all: Vec<_> = (0..n / (len + 1)).map(one).collect();
    format!("{{{}}}", all.join(","))
}

#[test]
fn one_member_again_and_again() {
    let same = |n| members(n, 5, |_| r#""a":1"#.into());
    let types = [named("Pair"), map(T::Str, T::Int)];
    // One problem, however often it comes.
    assert_eq!(grows_as_claimed(&types, same), [Wrong(1); 5]);
    // Unknown ones: none at all where they do no harm.
    let types = [named("Two")];
    assert_eq!(grows_as_claimed(&types, same), [Wrong(1), Read, Wrong(1)]);
    // Again and again for the case of an enum, and before it is known.
    let tags = |n| members(n, 12, |_| r#""type":"dot""#.into());
    assert_eq!(grows_as_claimed(&[named("Shape")], tags), [Wrong(1); 3]);
    let late = |n| {
        let first = members(n, 5, |_| r#""x":1"#.into());
        format!(r#"{},"type":"line"}}"#, &first[..first.len() - 1])
    };
    assert_eq!(grows_as_claimed(&[named("Shape")], late), [Wrong(1); 3]);
}

#[test]
fn a_hundred_thousand_members_that_nobody_knows() {
    // Ascending, descending, and in no order; and alike up to their ends.
    let mixed = |i: usize, count: usize| (i * 7919) % count;
    let orders: [fn(usize, usize) -> usize; 3] = [
        |i, _| i,
        |i, count| count - 1 - i,
        |i, count| (i * 7919) % count,
    ];
    for order in orders {
        let one = |n: usize| members(n, 12, |i| format!(r#""u{:08}":0"#, order(i, n / 13)));
        let types = [named("Pair"), named("Shape"), map(T::Str, T::Int)];
        let ended = grows_as_claimed(&types, one);
        let count = MIB / 13;
        // An object without a case is one problem.
        assert_eq!(
            ended,
            [Wrong(count), Read, Wrong(1), Wrong(1), Read, Read, Read]
        );
    }
    let long = |n: usize| {
        let prefix = "p".repeat(90);
        members(n, 102, |i| {
            format!(r#""{prefix}{:08}":0"#, mixed(i, n / 103))
        })
    };
    let types = [named("Pair"), map(T::Str, T::Int)];
    let count = MIB / 103;
    let ended = grows_as_claimed(&types, long);
    assert_eq!(ended, [Wrong(count), Read, Read, Read, Read]);
}

#[test]
fn a_member_with_a_long_name() {
    let long = |n: usize| format!(r#"{{"{}":0}}"#, "\\u0061".repeat(n / 6));
    let types = [named("Pair"), named("Shape"), map(T::Str, T::Int)];
    let ended = grows_as_claimed(&types, long);
    assert_eq!(
        ended,
        [Wrong(1), Read, Wrong(1), Wrong(1), Read, Read, Read]
    );
}

#[test]
fn objects_whose_members_have_to_change_places_on_every_level() {
    // The order of the names is the wrong one on each of 60 levels, with all of
    // the rest below the last of them.
    let ended = grows_as_claimed(&[named("Two")], |n| {
        let inner = members(n, 12, |i| format!(r#""u{:08}":0"#, (i * 7919) % (n / 13)));
        let around = (0..60).fold(inner, |all, _| format!(r#"{{"z":{all},"a":0}}"#));
        format!(r#"{{"y":{around}}}"#)
    });
    assert_eq!(ended, [Read; 3]);
}

// Long scalars.

#[test]
fn a_number_of_a_mebibyte() {
    let types = [T::Int, T::Decimal, T::Float, T::Str];
    let digits = |n| "7".repeat(n);
    assert_eq!(
        grows_as_claimed(&types, digits),
        [[Wrong(1); 8].as_slice(), &[Read]].concat()
    );
    let places = |n| format!("0.{}1", "0".repeat(n));
    let ended = grows_as_claimed(&types, places);
    assert_eq!(
        ended[..6],
        [Wrong(1), Wrong(1), Wrong(1), Wrong(1), Read, Read]
    );
    let zeros = |n| format!("0e{}", "9".repeat(n));
    let ended = grows_as_claimed(&types, zeros);
    assert_eq!(ended[4..6], [Read; 2]);
    assert_eq!(ended.last(), Some(&Read));
    // One in a string.
    let text = |n| format!("\"{}\"", "7".repeat(n));
    let ended = grows_as_claimed(&[T::Decimal, T::IdInt], text);
    assert_eq!(ended, [Wrong(1), Wrong(1), Wrong(1), Wrong(1), Read]);
}

#[test]
fn an_exponent_is_never_written_out() {
    // Eleven bytes that stand for a gigabyte of digits.
    let numbers = |n: usize| format!("[{}]", vec!["1e999999999"; n / 12].join(","));
    let types = [list(T::Json), T::Json];
    assert_eq!(grows_as_claimed(&types, numbers), [Read; 5]);
}

#[test]
fn a_string_of_nothing_but_escapes() {
    let types = [T::Str, T::Bytes, T::Int];
    for escape in ["\\n", "\\u0001", "\\ud83c\\udf88", "é", "x"] {
        let text = |n: usize| format!("\"{}\"", escape.repeat(n / escape.len()));
        let ended = grows_as_claimed(&types, text);
        assert_eq!(ended[..2], [Read; 2]);
        assert_eq!(ended[4..], [Wrong(1), Wrong(1), Read]);
    }
}

#[test]
fn many_blanks() {
    let types = [list(T::Json), T::Int];
    let blank = |n: usize| format!("[{}1]", " \n".repeat(n / 2));
    assert_eq!(
        grows_as_claimed(&types, blank),
        [Read, Read, Wrong(1), Wrong(1), Read]
    );
}

#[test]
fn an_error_at_the_very_end() {
    let end = |n: usize| format!("[{}]]", vec!["0"; n / 2].join(","));
    let types = [T::Json, T::Int, named("Pair")];
    assert_eq!(grows_as_claimed(&types, end), [No(NotJson::Malformed); 7]);
}

// What a program does with a `json`.

static WORLD: LazyLock<World> = LazyLock::new(world);

/// Runs `work` with values of 64 KiB and of 1 MiB, and tells whether it grows
/// as they do.
#[track_caller]
fn work_grows(
    input: impl Fn(usize) -> String,
    work: impl for<'r> Fn(&mut NativeCx<'_, 'r>, &'r World, &Owned<'r>, usize),
) {
    let inputs = Inputs::new(input);
    inside_and(&WORLD, service(&WORLD), |cx, world, _, _| {
        let values = [MIB / 16, MIB].map(|n| (n, json_of(cx, inputs.of(n))));
        costs_what_its_bytes_do(|n| {
            let (_, json) = values.iter().find(|v| v.0 == n).unwrap();
            work(cx, world, json, n);
        });
    });
}

#[test]
fn a_loop_over_an_array_costs_what_the_array_does() {
    let input = |n: usize| format!("[{}]", vec!["[0]"; n / 4].join(","));
    work_grows(input, |cx, _, json, n| {
        let types = CallTypes::NONE.with_result(DescId::JSON);
        for i in 0..n / 4 {
            let args = [
                Value::Obj(json.clone()),
                Value::Scalar(Scalar::Int(i as i64)),
            ];
            let got = call::<At>(cx, &args, types).0;
            assert!(matches!(got, Ok(Value::Obj(_))));
        }
    });
}

#[test]
fn a_member_is_found_without_reading_the_others() {
    // Two hundred members with much in each: were all that read for each
    // `get`, this would take minutes.
    let input = |n: usize| {
        let much = vec!["0"; n / 400].join(",");
        members(n, n / 200, |i| format!(r#""k{i:03}":[{much}]"#))
    };
    work_grows(input, |cx, _, json, _| {
        let types = CallTypes::NONE.with_result(DescId::JSON);
        for i in 0..150 {
            let key = Value::Obj(new_str(cx, &format!("k{i:03}")).unwrap());
            let got = call::<Get>(cx, &[Value::Obj(json.clone()), key], types).0;
            assert!(matches!(got, Ok(Value::Obj(_))));
        }
    });
}

#[test]
fn comparing_and_hashing_cost_what_the_text_does() {
    let inputs: [fn(usize) -> String; 6] = [
        |n| format!("[{}]", vec!["1.50e3"; n / 7].join(",")),
        |n| "7".repeat(n),
        |n| format!("0.{}1", "0".repeat(n)),
        |n| format!("7{}", "0".repeat(n)),
        |n| format!("1e{}", "9".repeat(n)),
        |n| format!("\"{}\"", "\\n".repeat(n / 2)),
    ];
    for input in inputs {
        work_grows(input, |_, _, json, _| {
            let v = json.val();
            assert!(cmp::eq(&OwnerBodies, Item::Obj(v), Item::Obj(v)).unwrap());
            cmp::hash(&OwnerBodies, Item::Obj(v), &mut DefaultHasher::new()).unwrap();
        });
    }
    // One and the same object may be known without a look, so also two of them.
    for input in inputs {
        let inputs = Inputs::new(input);
        inside(&WORLD, |cx, _, _| {
            let values = [MIB / 16, MIB].map(|n| (n, [(); 2].map(|()| json_of(cx, inputs.of(n)))));
            costs_what_its_bytes_do(|n| {
                let (_, [a, b]) = values.iter().find(|v| v.0 == n).unwrap();
                let (a, b) = (Item::Obj(a.val()), Item::Obj(b.val()));
                assert!(cmp::eq(&OwnerBodies, a, b).unwrap());
            });
        });
    }
}

#[test]
fn parsing_text_and_decoding_cost_what_the_text_does() {
    let input = |n: usize| {
        let one = |i| format!(r#"{{"b":"{i:08}","a":{i}}}"#);
        let all: Vec<_> = (0..n / 28).map(one).collect();
        format!("[{}]", all.join(","))
    };
    work_grows(input, |cx, world, json, _| {
        let json = Value::Obj(json.clone());
        let types = CallTypes::NONE.with_result(DescId::STR);
        let text = call::<JsonText>(cx, &[again(&json)], types).0.unwrap();
        let types = CallTypes::NONE.with_result(DescId::JSON);
        assert!(call::<ParseJson>(cx, &[text], types).0.is_ok());
        let ty = world.desc(&list(named("Pair")));
        let of = [Ret::Value(TyRef::of(ty))];
        let types = CallTypes::new(&of).with_result(ty);
        assert!(call::<Decode>(cx, &[json], types).0.is_ok());
    });
}

#[test]
fn comparing_values_that_are_written_differently_costs_what_the_texts_do() {
    // Equal, and no two of their numbers with the same digits, so both are
    // gone through to the end.
    type OfLen = fn(usize) -> String;
    let pairs: [[OfLen; 2]; 4] = [
        [
            |n| format!("[{}]", vec!["1.50e3"; n / 7].join(",")),
            |n| format!("[{}]", vec!["1500.0"; n / 7].join(",")),
        ],
        [|n| "7".repeat(n), |n| format!("{}.0", "7".repeat(n))],
        [
            |n| format!("1e{}", "9".repeat(n)),
            |n| format!("10e{}8", "9".repeat(n - 1)),
        ],
        [
            |n| members(n, 12, |i| format!(r#""u{i:08}":0"#)),
            |n| members(n / 13 * 14, 13, |i| format!(r#""u{i:08}":-0"#)),
        ],
    ];
    for [one, other] in pairs {
        let (one, other) = (Inputs::new(one), Inputs::new(other));
        inside(&WORLD, |cx, _, _| {
            let values = [MIB / 16, MIB].map(|n| {
                let pair = [&one, &other].map(|inputs| json_of(cx, inputs.of(n)));
                (n, pair)
            });
            costs_what_its_bytes_do(|n| {
                let (_, [a, b]) = values.iter().find(|v| v.0 == n).unwrap();
                let (a, b) = (Item::Obj(a.val()), Item::Obj(b.val()));
                assert!(cmp::eq(&OwnerBodies, a, b).unwrap());
            });
        });
    }
}

/// A hasher that only counts, to see that nothing is handed over byte by byte
/// for each level.
#[derive(Default)]
struct Count(usize);

impl Hasher for Count {
    fn write(&mut self, bytes: &[u8]) {
        self.0 += bytes.len();
    }

    fn finish(&self) -> u64 {
        0
    }
}

#[test]
fn a_hash_is_fed_no_more_than_the_text_and_a_little() {
    inside(&WORLD, |cx, _, _| {
        for json in [
            "7".repeat(MIB),
            format!("[{}1]", "1,".repeat(MIB / 2)),
            "1e999999999".into(),
        ] {
            let v = json_of(cx, &json);
            let mut count = Count::default();
            cmp::hash(&OwnerBodies, Item::Obj(v.val()), &mut count).unwrap();
            assert!(
                count.0 <= 8 * json.len() + 64,
                "{} for {}",
                count.0,
                json.len()
            );
        }
    });
}
