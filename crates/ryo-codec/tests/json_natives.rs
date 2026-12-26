//! The functions of `json` values (§26.7), called as compiled code calls them.
#![forbid(unsafe_code)]

mod json_support;

use std::sync::LazyLock;

use json_support::*;
use ryo_codec::json::natives::{
    AsBool, AsDecimal, AsInt, AsList, AsMap, AsStr, At, Decode, FUNCTIONS, Get, JsonText,
    ParseJson, TYPES, ToJson,
};
use ryo_rt::abi::{CallArg, CallTypes, Called, Failure, Native, NativeCx, NewObj, Value};
use ryo_rt::desc::{DescId, Ret, TyRef};
use ryo_rt::layout::Scalar;
use ryo_rt::text::value::new_str;

/// The types that the functions are called with, as an image has them.
static WORLD: LazyLock<World> = LazyLock::new(|| {
    let [field_error, invalid] = invalid_and_its_list();
    let test = |param: &str, answers: Vec<Answer>| Function {
        param: Some(named(param)),
        result: T::Bool,
        answers,
    };
    let make = |answers: Vec<Answer>| Function {
        param: None,
        result: T::Int,
        answers,
    };
    let decls = [
        field_error,
        invalid,
        tree_decl(),
        record("Node", [opt("all", list(named("Node")))]),
        record(
            "User",
            [req("name", T::Str.with([count(1, 5)])), opt("age", T::Int)],
        ),
        record("Slowly", [req("id", T::Int), req("page", T::Slow)]),
        record(
            "Fresh",
            [computed("n", T::Int, 0), computed("m", T::Int, 0)],
        ),
        record("Broken", [computed("n", T::Int, 1)]),
        record("Span", [req("from", T::Int)]).require(2, "Not this one."),
        cases(
            "Shape",
            [("dot", vec![]), ("line", vec![req("length", T::Float)])],
        ),
        error("Gone", 410, [req("what", T::Str)]),
    ];
    let roots = [
        T::Json,
        T::Int,
        T::Str,
        T::Decimal,
        T::Date,
        T::Slow,
        T::Secret,
        T::AnyError,
        list(named("User")),
        list(T::Int),
        list(T::Json),
        map(T::Str, T::Json),
        map(T::Int, null(T::Bool)),
    ];
    let functions = [
        make(vec![
            after(1, Answer::Value(V::Int(8))),
            Answer::Value(V::Int(9)),
        ]),
        make(vec![after(1, Answer::Fault("no numbers left"))]),
        test("Span", vec![after(1, no()), yes()]),
    ];
    World::with(decls, roots, [], functions, &[])
});

/// Runs `f` with the service that lends the programs of [`WORLD`].
fn run<R>(f: impl for<'r> FnOnce(&mut NativeCx<'_, 'r>, &'r World) -> R) -> R {
    inside_and(&WORLD, service(&WORLD), |cx, world, _, _| f(cx, world))
}

/// How a call ended: its value written out, or the failure. An `Invalid` with
/// the field and the code of each of its errors.
type Ended = Result<V, String>;

fn ended<'r>(
    cx: &mut NativeCx<'_, 'r>,
    world: &'r World,
    ty: &T,
    result: Result<Value<'r>, Failure<'r>>,
) -> Ended {
    match result {
        Ok(v) => Ok(see(cx, world, ty, &v)),
        Err(Failure::Error(e)) if e.val().desc().name() == "Invalid" => {
            let V::Fields(fields) = see(cx, world, &named("Invalid"), &Value::Obj(e)) else {
                panic!("fields")
            };
            let [V::List(errors)] = &fields[..] else {
                panic!("a list")
            };
            let one = |e: &V| match e {
                V::Fields(f) => match &f[..] {
                    [V::Text(field), V::Text(code), V::Text(message)] => {
                        assert!(!message.is_empty());
                        format!("{field}:{code}")
                    }
                    f => panic!("{f:?}"),
                },
                e => panic!("{e:?}"),
            };
            let errors: Vec<_> = errors.iter().map(one).collect();
            Err(errors.join(" "))
        }
        Err(failure) => Err(show_failure(&failure)),
    }
}

/// Calls a function on a `json`, whose result is of the type `result`.
fn on<N: Native>(json: &str, more: Option<V>, result: &T) -> Ended {
    run(|cx, world| {
        let mut args = vec![Value::Obj(json_of(cx, json))];
        args.extend(more.map(|v| match &v {
            V::Text(s) => Value::Obj(new_str(cx, s).unwrap()),
            V::Int(n) => Value::Scalar(Scalar::Int(*n)),
            v => panic!("{v:?} is no argument"),
        }));
        let types = CallTypes::NONE.with_result(world.desc(result));
        let (v, waits) = call::<N>(cx, &args, types);
        assert_eq!(waits, 0);
        ended(cx, world, result, v)
    })
}

fn parse(text: &str) -> Ended {
    run(|cx, world| {
        let text = Value::Obj(new_str(cx, text).unwrap());
        let types = CallTypes::NONE.with_result(DescId::JSON);
        let (v, waits) = call::<ParseJson>(cx, &[text], types);
        assert_eq!(waits, 0);
        ended(cx, world, &T::Json, v)
    })
}

/// The type argument of a function that has one.
fn of(world: &World, ty: &T) -> [Ret; 1] {
    let (_, nullable, _) = ty.parts();
    let desc = world.desc(ty);
    [Ret::Value(if nullable {
        TyRef::nullable(desc)
    } else {
        TyRef::of(desc)
    })]
}

/// `v.to_json()`, and how often it waited.
fn to_json(ty: &T, v: &V) -> (Ended, u32) {
    run(|cx, world| {
        let v = make(cx, world, ty, v);
        let arg = of(world, ty);
        let types = CallTypes::new(&arg).with_result(DescId::JSON);
        let (v, waits) = call::<ToJson>(cx, &[v], types);
        (ended(cx, world, &T::Json, v), waits)
    })
}

/// `json.decode(ty)`, and how often it waited.
fn decode(json: &str, ty: &T) -> (Ended, u32) {
    run(|cx, world| {
        let v = Value::Obj(json_of(cx, json));
        let arg = of(world, ty);
        let types = CallTypes::new(&arg).with_result(world.desc(ty));
        let (v, waits) = call::<Decode>(cx, &[v], types);
        (ended(cx, world, ty, v), waits)
    })
}

#[test]
fn every_symbol_has_a_record_and_the_type_is_of_the_language() {
    let mut symbols: Vec<_> = FUNCTIONS.iter().map(|f| f.symbol()).collect();
    symbols.sort_unstable();
    symbols.dedup();
    assert_eq!(symbols.len(), 12);
    assert!(symbols.iter().all(|s| s.starts_with("std_json_")));
    assert!(TYPES.is_empty());
}

// `parse_json`.

#[test]
fn parse_json_takes_any_json_and_throws_for_what_is_none() {
    let json = r#"{"b":[1.0,null],"a":"x"}"#;
    assert_eq!(parse(json), Ok(js(r#"{"a":"x","b":[1.0,null]}"#)));
    assert_eq!(parse(" null "), Ok(js("null")));
    let deep = |n| ["[".repeat(n), "]".repeat(n)].concat();
    assert_eq!(parse(&deep(64)), Ok(js(deep(64))));
    // What cannot be read at all is one error of no field.
    for bad in ["", "[1,]", "{'a':1}", "nul", "1 2", &deep(65)] {
        assert_eq!(parse(bad), Err(":type".into()), "{bad}");
    }
    // Members given twice are told by their paths, all of them.
    let twice = r#"{"a":[{"x":1,"x":2}],"b":1,"b":2}"#;
    assert_eq!(parse(twice), Err("a.0.x:type b:type".into()));
}

// `x.to_json()`.

#[test]
fn to_json_gives_any_value_as_the_type_says() {
    let given = |ty: &T, v: &V| match to_json(ty, v) {
        (Ok(V::Json(json)), 0) => json,
        other => panic!("{other:?}"),
    };
    assert_eq!(given(&T::Int, &V::Int(5)), "5");
    assert_eq!(given(&T::Str, &text("a\"")), r#""a\"""#);
    assert_eq!(given(&T::Decimal, &dec("1.50")), r#""1.5""#);
    assert_eq!(given(&T::Json, &js("[1.0]")), "[1.0]");
    let user = V::Fields(vec![text("Ada"), V::Absent]);
    // A value of the type `json` has its members in order of the keys, whatever
    // the order that a type has them in.
    let users = V::List(vec![V::Fields(vec![text("Ada"), V::Int(36)]), user]);
    assert_eq!(
        given(&list(named("User")), &users),
        r#"[{"age":36,"name":"Ada"},{"name":"Ada"}]"#
    );
    let line = V::Case(1, vec![float(0.5)]);
    assert_eq!(
        given(&named("Shape"), &line),
        r#"{"length":0.5,"type":"line"}"#
    );
    // Keys in the order of a map of numbers, and then in that of a `json`.
    let numbers = V::Map(vec![(V::Int(9), V::Null), (V::Int(10), V::Bool(true))]);
    assert_eq!(
        given(&map(T::Int, null(T::Bool)), &numbers),
        r#"{"10":true,"9":null}"#
    );
    let gone = r#"{"status":410,"title":"gone","type":"urn:ryo:error:gone","what":"it"}"#;
    assert_eq!(given(&named("Gone"), &V::Fields(vec![text("it")])), gone);
    let any = V::Error("Gone".into(), vec![text("it")]);
    assert_eq!(given(&T::AnyError, &any), gone);
}

#[test]
fn to_json_of_null_is_the_null_of_json() {
    for ty in [null(T::Int), null(T::Json), null(named("User"))] {
        assert_eq!(to_json(&ty, &V::Null), (Ok(js("null")), 0), "{ty:?}");
    }
}

#[test]
fn to_json_fails_as_the_encoder_does() {
    let failed = |ty: &T, v: &V| to_json(ty, v).0.unwrap_err();
    assert!(failed(&T::Int, &V::Int(1 << 53)).starts_with("Encoding"));
    assert!(failed(&T::Secret, &text("hunter2")).starts_with("Internal"));
    // What a hook writes becomes a value only if it is JSON.
    for end in [End::Garbage, End::Two, End::Again, End::Nothing] {
        for waits in 0..2 {
            let fault = failed(&T::Slow, &V::Slow(waits, end));
            assert!(fault.starts_with("Internal"), "{end:?} {waits}: {fault}");
        }
    }
}

#[test]
fn to_json_goes_by_the_type_argument_and_not_by_the_value() {
    // Compiled code gives a value of the type. Anything else is a fault, and
    // neither read as something that it is not nor written as what it is.
    run(|cx, world| {
        let user = V::Fields(vec![text("Ada"), V::Int(36)]);
        let user = make(cx, world, &named("User"), &user);
        let word = Value::Obj(new_str(cx, "a").unwrap());
        let json = Value::Obj(json_of(cx, "1"));
        for (v, ty) in [
            (&user, named("Tree")),
            (&user, named("Shape")),
            (&user, named("Gone")),
            (&user, T::AnyError),
            (&user, T::Str),
            (&user, T::Json),
            (&word, T::Json),
            (&json, T::Str),
            (&json, list(T::Json)),
            (&word, list(T::Int)),
        ] {
            let arg = of(world, &ty);
            let types = CallTypes::new(&arg).with_result(DescId::JSON);
            let failure = call::<ToJson>(cx, &[again(v)], types).0.unwrap_err();
            assert!(show_failure(&failure).starts_with("Internal"), "{ty:?}");
        }
    });
}

#[test]
fn to_json_waits_where_a_hook_does() {
    let ty = named("Slowly");
    let page = |waits, end| V::Fields(vec![V::Int(1), V::Slow(waits, end)]);
    let json = js(r#"{"id":1,"page":"for json"}"#);
    for waits in 0..3 {
        let given = to_json(&ty, &page(waits, End::Text));
        // One wait of the call goes over all that its hooks have.
        assert_eq!(given.0, Ok(json.clone()));
        assert_eq!(given.1 > 0, waits > 0);
        let failed = to_json(&ty, &page(waits, End::Fault)).0;
        assert_eq!(failed, Err("Internal: the hook gave up".into()));
    }
}

#[test]
fn a_call_that_is_dropped_in_its_wait_gives_everything_back() {
    // `run` sees to it that nothing is left.
    for polls in 0..2 {
        run(|cx, world| {
            let v = V::Fields(vec![V::Int(1), V::Slow(1, End::Text)]);
            let ty = named("Slowly");
            let v = make(cx, world, &ty, &v);
            let arg = of(world, &ty);
            let types = CallTypes::new(&arg).with_result(DescId::JSON);
            let called = cx.call_native_with::<ToJson>(&[CallArg::value(&v)], types);
            let Called::Waiting(call) = called.unwrap() else {
                panic!("it waits")
            };
            drop_after(call.wait(), polls);
        });
        run(|cx, world| {
            let v = Value::Obj(json_of(cx, "{}"));
            let ty = named("Fresh");
            let arg = of(world, &ty);
            let types = CallTypes::new(&arg).with_result(world.desc(&ty));
            let called = cx.call_native_with::<Decode>(&[CallArg::value(&v)], types);
            let Called::Waiting(call) = called.unwrap() else {
                panic!("it waits")
            };
            drop_after(call.wait(), polls);
        });
    }
}

// `j.decode(T)`.

#[test]
fn decode_reads_leniently_and_throws_what_is_wrong() {
    let user = named("User");
    let ada = V::Fields(vec![text("Ada"), V::Int(36)]);
    let json = r#"{"name":"Ada","age":36,"extra":{"a":1}}"#;
    assert_eq!(decode(json, &user), (Ok(ada), 0));
    let json = r#"{"name":"far too long","age":"36","extra":1}"#;
    assert_eq!(decode(json, &user), (Err("name:length age:type".into()), 0));
    assert_eq!(decode("{}", &user).0, Err("name:required".into()));
    assert_eq!(decode("5", &T::Int).0, Ok(V::Int(5)));
    assert_eq!(decode("5.0", &T::Int).0, Err(":type".into()));
    assert_eq!(decode("[1.0]", &T::Json).0, Ok(js("[1.0]")));
    let shape = r#"{"length":2,"type":"line"}"#;
    assert_eq!(
        decode(shape, &named("Shape")).0,
        Ok(V::Case(1, vec![float(2.0)]))
    );
}

#[test]
fn decode_gives_null_only_for_a_type_that_has_it() {
    for ty in [null(T::Int), null(named("User")), null(T::Json)] {
        assert_eq!(decode("null", &ty), (Ok(V::Null), 0), "{ty:?}");
    }
    assert_eq!(decode("null", &T::Json).0, Ok(js("null")));
    assert_eq!(decode("null", &T::Int).0, Err(":type".into()));
    assert_eq!(decode("7", &null(T::Int)).0, Ok(V::Int(7)));
}

#[test]
fn decode_waits_for_defaults_and_invariants() {
    let fresh = V::Fields(vec![V::Int(8), V::Int(9)]);
    let (got, waits) = decode("{}", &named("Fresh"));
    assert_eq!(got, Ok(fresh));
    assert!(waits > 0);
    let (got, waits) = decode("{}", &named("Broken"));
    assert_eq!(got, Err("Internal: no numbers left".into()));
    assert!(waits > 0);
    let (got, waits) = decode(r#"{"from":1}"#, &named("Span"));
    assert_eq!(got, Err(":require".into()));
    assert!(waits > 0);
}

#[test]
fn decode_refuses_a_json_that_is_deeper_than_an_input_may_be() {
    // Only a program can make one, and it can still be written.
    for (depth, fits) in [(64, true), (65, false), (3000, false)] {
        run(|cx, world| {
            let ty = named("Tree");
            let tree = tree(cx, world, depth);
            let arg = of(world, &ty);
            let types = CallTypes::new(&arg).with_result(DescId::JSON);
            let json = call::<ToJson>(cx, &[tree], types).0.unwrap();
            let Value::Obj(v) = &json else { panic!() };
            assert_eq!(text_of_json(cx, v.clone()), tree_json(depth));
            let types = CallTypes::new(&arg).with_result(world.desc(&ty));
            let (back, _) = call::<Decode>(cx, &[json], types);
            match (fits, back) {
                (true, Ok(_)) => {}
                (false, back) => {
                    assert_eq!(ended(cx, world, &ty, back), Err(":type".into()));
                }
                (true, Err(f)) => panic!("{depth}: {}", show_failure(&f)),
            }
        });
    }
}

// The rest.

#[test]
fn text_is_the_encoding() {
    let json = r#" { "b" : 1.0 , "a" : [ "\u00e9\n" ] } "#;
    assert_eq!(
        on::<JsonText>(json, None, &T::Str),
        Ok(text(r#"{"a":["é\n"],"b":1.0}"#))
    );
    assert_eq!(on::<JsonText>("null", None, &T::Str), Ok(text("null")));
}

#[test]
fn get_finds_a_member_by_its_characters() {
    let json = r#"{"a":1,"b":{"x":[1.0]},"n":null,"":"e","t\n":true,"é":2,"a\"b":3,"\u0000":4}"#;
    let get = |key: &str| on::<Get>(json, Some(text(key)), &null(T::Json)).unwrap();
    for (key, value) in [
        ("a", "1"),
        ("b", r#"{"x":[1.0]}"#),
        ("", r#""e""#),
        ("t\n", "true"),
        ("é", "2"),
        ("a\"b", "3"),
        ("\0", "4"),
        // A member that is `null` is there: its value is that of JSON.
        ("n", "null"),
    ] {
        assert_eq!(get(key), js(value), "{key:?}");
    }
    for key in ["c", "A", "a\"", "t", "t\\n", "x", "ab", "zz", "\\u0000"] {
        assert_eq!(get(key), V::Null, "{key:?}");
    }
    for other in ["[1]", "1", r#""a""#, "null", "{}", r#"["a"]"#] {
        let got = on::<Get>(other, Some(text("a")), &null(T::Json));
        assert_eq!(got, Ok(V::Null), "{other}");
    }
    // The members of what lies in an array are none of the array.
    for other in [r#"[{"":1}]"#, r#"[{"k":1},{"k":2}]"#, r#"["","k"]"#, "[[]]"] {
        for key in ["", "k", "k\":1}"] {
            let got = on::<Get>(other, Some(text(key)), &null(T::Json));
            assert_eq!(got, Ok(V::Null), "{key:?} of {other}");
        }
    }
}

#[test]
fn a_part_that_is_deeper_than_an_input_may_be_is_found_and_taken_apart() {
    // Objects and arrays in turn, 200 levels, which only a program can make.
    const DEPTH: usize = 100;
    let json = |depth: usize| {
        (0..depth).fold(String::from("{}"), |all, _| {
            format!(r#"{{"all":[{all},{{}}]}}"#)
        })
    };
    run(|cx, world| {
        let ty = named("Node");
        let empty = V::Fields(vec![V::Absent]);
        let node = (0..DEPTH).fold(empty.clone(), |all, _| {
            V::Fields(vec![V::List(vec![all, empty.clone()])])
        });
        let node = make(cx, world, &ty, &node);
        let arg = of(world, &ty);
        let types = CallTypes::new(&arg).with_result(DescId::JSON);
        let mut v = call::<ToJson>(cx, &[node], types).0.unwrap();
        let types = CallTypes::NONE.with_result(DescId::JSON);
        for depth in (0..=DEPTH).rev() {
            let Value::Obj(object) = &v else { panic!() };
            assert_eq!(text_of_json(cx, object.clone()), json(depth));
            let key = Value::Obj(new_str(cx, "all").unwrap());
            let all = call::<Get>(cx, &[v, key], types).0.unwrap();
            if depth == 0 {
                assert_eq!(see(cx, world, &null(T::Json), &all), V::Null);
                break;
            }
            let last = [again(&all), Value::Scalar(Scalar::Int(1))];
            let last = call::<At>(cx, &last, types).0.unwrap();
            assert_eq!(see(cx, world, &T::Json, &last), js("{}"));
            let first = [all, Value::Scalar(Scalar::Int(0))];
            v = call::<At>(cx, &first, types).0.unwrap();
        }
    });
}

#[test]
fn a_value_that_a_function_gave_outlives_the_json_that_it_came_from() {
    fn kept<N: Native>(json: &str, more: Option<&str>, result: &T) -> V {
        run(|cx, world| {
            let mut args = vec![Value::Obj(json_of(cx, json))];
            args.extend(more.map(|key| Value::Obj(new_str(cx, key).unwrap())));
            let types = CallTypes::NONE.with_result(world.desc(result));
            let v = call::<N>(cx, &args, types).0;
            drop(args);
            // Blocks of every size that was given back are written over.
            let sizes = 0..2 * json.len() + 64;
            let over = sizes.map(|n| json_of(cx, &format!("\"{}\"", "#".repeat(n))));
            let over: Vec<_> = over.collect();
            let v = see(cx, world, result, v.as_ref().ok().unwrap());
            drop(over);
            v
        })
    }
    let json = r#"{"a":[1.0,{"b":"x"}],"é":"\n"}"#;
    let part = r#"[1.0,{"b":"x"}]"#;
    let found = kept::<Get>(json, Some("a"), &null(T::Json));
    assert_eq!(found, js(part));
    assert_eq!(kept::<JsonText>(json, None, &T::Str), text(json));
    let entries = vec![(text("a"), js(part)), (text("é"), js(r#""\n""#))];
    let map = kept::<AsMap>(json, None, &null(map(T::Str, T::Json)));
    assert_eq!(map, V::Map(entries));
    let list = kept::<AsList>(part, None, &null(list(T::Json)));
    assert_eq!(list, V::List(vec![js("1.0"), js(r#"{"b":"x"}"#)]));
    let long = "a long text without an escape";
    let quoted = format!("{long:?}");
    assert_eq!(kept::<AsStr>(&quoted, None, &null(T::Str)), text(long));
}

#[test]
fn get_finds_each_of_many() {
    let name = |i: usize| format!("k{}", (i * 7919) % 1000);
    let member = |i| format!(r#""{}":{i}"#, name(i));
    let json = format!(
        "{{{}}}",
        (0..1000).map(member).collect::<Vec<_>>().join(",")
    );
    run(|cx, _| {
        let json = Value::Obj(json_of(cx, &json));
        for i in 0..1000 {
            let key = Value::Obj(new_str(cx, &name(i)).unwrap());
            let types = CallTypes::NONE.with_result(DescId::JSON);
            let args = [again(&json), key];
            let Value::Obj(found) = call::<Get>(cx, &args, types).0.unwrap() else {
                panic!("{i} is not there")
            };
            assert_eq!(text_of_json(cx, found), i.to_string());
        }
    });
}

#[test]
fn at_finds_an_element_by_its_index() {
    let json = r#"[1,[2,3],null,"x"]"#;
    let at = |i: i64| on::<At>(json, Some(V::Int(i)), &null(T::Json)).unwrap();
    assert_eq!(
        [0, 1, 2, 3].map(at),
        [js("1"), js("[2,3]"), js("null"), js(r#""x""#)]
    );
    for i in [4, 5, -1, i64::MIN, i64::MAX, 1 << 32, 1 << 62] {
        assert_eq!(at(i), V::Null, "{i}");
    }
    for other in ["{}", r#"{"0":1}"#, "1", r#""abc""#, "[]"] {
        let got = on::<At>(other, Some(V::Int(0)), &null(T::Json));
        assert_eq!(got, Ok(V::Null), "{other}");
    }
}

#[test]
fn each_conversion_takes_its_own_kind() {
    let int = |json| on::<AsInt>(json, None, &null(T::Int)).unwrap();
    let decimal = |json| on::<AsDecimal>(json, None, &null(T::Decimal)).unwrap();
    let as_str = |json| on::<AsStr>(json, None, &null(T::Str)).unwrap();
    let as_bool = |json| on::<AsBool>(json, None, &null(T::Bool)).unwrap();
    for (json, a, b, c, d) in [
        ("7", V::Int(7), dec("7"), V::Null, V::Null),
        ("-0", V::Int(0), dec("0"), V::Null, V::Null),
        ("1.0", V::Null, dec("1"), V::Null, V::Null),
        ("1e2", V::Null, V::Null, V::Null, V::Null),
        // Too large for one of them, or for both.
        (
            "9223372036854775808",
            V::Null,
            dec("9223372036854775808"),
            V::Null,
            V::Null,
        ),
        ("1000000000000000000000", V::Null, V::Null, V::Null, V::Null),
        ("0.1234567890123456789", V::Null, V::Null, V::Null, V::Null),
        // A decimal may be a string, as in a field of that type.
        (r#""7.5""#, V::Null, dec("7.5"), text("7.5"), V::Null),
        (r#""a\nb""#, V::Null, V::Null, text("a\nb"), V::Null),
        ("true", V::Null, V::Null, V::Null, V::Bool(true)),
        ("false", V::Null, V::Null, V::Null, V::Bool(false)),
        ("null", V::Null, V::Null, V::Null, V::Null),
        ("[1]", V::Null, V::Null, V::Null, V::Null),
        (r#"{"a":1}"#, V::Null, V::Null, V::Null, V::Null),
    ] {
        assert_eq!(int(json), a, "{json}");
        assert_eq!(decimal(json), b, "{json}");
        assert_eq!(as_str(json), c, "{json}");
        assert_eq!(as_bool(json), d, "{json}");
    }
}

#[test]
fn a_json_comes_apart_as_a_list_or_a_map() {
    let as_list = |json| on::<AsList>(json, None, &null(list(T::Json))).unwrap();
    let as_map = |json| on::<AsMap>(json, None, &null(map(T::Str, T::Json))).unwrap();
    let parts = V::List(vec![js("1.0"), js("null"), js(r#"[{"a":2}]"#)]);
    assert_eq!(as_list(r#"[1.0,null,[{"a":2}]]"#), parts);
    assert_eq!(as_list("[]"), V::List(vec![]));
    let entries = V::Map(vec![
        (text(""), js("null")),
        (text("a\n"), js(r#"{"b":[]}"#)),
        (text("é"), js("1")),
    ]);
    assert_eq!(as_map(r#"{"é":1,"a\n":{"b":[]},"":null}"#), entries);
    // Only what lies in it was out of order, at its front or further on.
    let inner = js(r#"{"a":[2],"b":1}"#);
    let parts = V::List(vec![inner.clone(), js("5"), inner.clone()]);
    let json = r#"[{"b":1,"a":[2]},5,{"b":1,"a":[2]}]"#;
    assert_eq!(as_list(json), parts);
    let entries = V::Map(vec![(text("x"), inner), (text("y"), js("5"))]);
    assert_eq!(as_map(r#"{"x":{"b":1,"a":[2]},"y":5}"#), entries);
    assert_eq!(as_map("{}"), V::Map(vec![]));
    for json in ["1", "null", r#""x""#, "true"] {
        assert_eq!((as_list(json), as_map(json)), (V::Null, V::Null), "{json}");
    }
    assert_eq!((as_list("{}"), as_map("[]")), (V::Null, V::Null));
}

#[test]
fn what_the_turn_or_the_image_lacks_is_a_fault() {
    // No service: only what needs a program of the image fails.
    inside_and(&WORLD, None, |cx, world, _, _| {
        let mut ended = Vec::new();
        let of = of(world, &T::Int);
        let types = CallTypes::new(&of).with_result(DescId::JSON);
        ended.push(
            call::<ToJson>(cx, &[Value::Scalar(Scalar::Int(1))], types)
                .0
                .err(),
        );
        let json = Value::Obj(json_of(cx, "1"));
        let types = CallTypes::new(&of).with_result(DescId::INT);
        ended.push(call::<Decode>(cx, &[json], types).0.err());
        for (json, fails) in [("1", false), ("[", true)] {
            let json = Value::Obj(new_str(cx, json).unwrap());
            let types = CallTypes::NONE.with_result(DescId::JSON);
            let failure = call::<ParseJson>(cx, &[json], types).0.err();
            assert_eq!(failure.is_some(), fails);
            ended.extend(fails.then_some(failure));
        }
        for failure in ended {
            assert!(show_failure(&failure.unwrap()).starts_with("Internal"));
        }
    });
    // A type without a program.
    run(|cx, world| {
        let bytes = [Ret::Value(TyRef::of(DescId::BYTES))];
        let desc = &world.descs[DescId::BYTES];
        let v = Value::Obj(NewObj::byte_string(cx, desc, b"x").unwrap());
        let types = CallTypes::new(&bytes).with_result(DescId::JSON);
        let failure = call::<ToJson>(cx, &[v], types).0.unwrap_err();
        assert!(show_failure(&failure).contains("`bytes`"));
    });
}
