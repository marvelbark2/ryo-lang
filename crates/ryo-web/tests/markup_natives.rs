//! The functions `Json` and `raw`, and an `html` in a value that `to_json`
//! encodes (§14.3(4), §14.6, §24.3).
#![forbid(unsafe_code)]

mod markup_support;

use std::rc::Rc;

use markup_support::codec::{CODECS, call, with_programs};
use markup_support::*;
use ryo_codec::json::natives::ToJson;
use ryo_plan::markup::AttributeKind;
use ryo_rt::abi::{
    CallArg, CallTypes, Called, Failure, Fault, FaultKind, Item, Output, Owned, Value, WriteStep,
};
use ryo_rt::cmp::{self, CmpError};
use ryo_rt::desc::{DescId, Format, OpaqueClass, OwnerBodies, Ret};
use ryo_rt::layout::Scalar;
use ryo_rt::rc::copy_out;
use ryo_rt::region::{FrozenHeap, Region};
use ryo_rt::task::testing::{Program, Sim};
use ryo_rt::task::{Task, TurnEnd, TurnKind};
use ryo_rt::text::value::new_str;
use ryo_web::markup::natives::{FUNCTIONS, Json, Raw, TYPES};
use ryo_web::markup::{Html, RAW_HOOKS, new_raw};

fn told(failure: &Failure<'_>) -> (Option<FaultKind>, String) {
    match failure {
        Failure::Fault(fault) => (Some(fault.kind), fault.message.to_string()),
        failure => (None, format!("{failure:?}")),
    }
}

/// `<Json id={id} value={v} />` with `v` of the type `ty`, and how often the
/// call waited.
fn json(id: &str, ty: &T, v: &V) -> (Result<String, (Option<FaultKind>, String)>, u32) {
    inside_of(&CODECS.world, |at| {
        let args = [at.make(&T::Str, &text(id)), at.make(ty, v)];
        with_programs(at, |cx| {
            let (end, waits) = call::<Json>(cx, at.world, ty, &args, DescId::HTML);
            let end = match end {
                Ok(Value::Obj(v)) => {
                    assert!(!Html::of(v.val()).unwrap().is_document());
                    Ok(whole(&v))
                }
                Ok(other) => panic!("{other:?}"),
                Err(failure) => Err(told(&failure)),
            };
            (end, waits)
        })
    })
}

#[track_caller]
fn gives(id: &str, ty: T, v: V, expected: &str) {
    assert_eq!(json(id, &ty, &v), (Ok(expected.to_owned()), 0));
}

// ── `Json` ───────────────────────────────────────────────────────────────────

#[test]
fn a_value_stands_in_a_script_element() {
    gives(
        "trees",
        T::Int,
        text("5"),
        r#"<script type="application/json" id="trees">5</script>"#,
    );
    let trees = V::List(vec![
        V::Tree("oak".into(), 9),
        V::Tree("\"ash\"".into(), -1),
    ]);
    gives(
        "",
        list(T::Tree),
        trees,
        concat!(
            r#"<script type="application/json" id="">"#,
            r#"[{"species":"oak","height":9},{"species":"\"ash\"","height":-1}]</script>"#
        ),
    );
}

#[test]
fn the_id_is_escaped_as_an_attribute() {
    gives(
        "a\"b<c>&'",
        T::Bool,
        V::Bool(true),
        "<script type=\"application/json\" id=\"a&quot;b&lt;c&gt;&amp;'\">true</script>",
    );
}

#[test]
fn five_characters_of_the_json_are_escapes() {
    // §14.6: with four lower-case digits, wherever they are in the text, and
    // nothing else that takes three bytes as U+2028 does.
    gives(
        "x",
        T::Str,
        text("</script><!--&amp;\u{2027}\u{2028}\u{2029}\u{202a}\u{1f333}"),
        concat!(
            r#"<script type="application/json" id="x">""#,
            r"\u003c/script\u003e\u003c!--\u0026amp;",
            "\u{2027}",
            r"\u2028\u2029",
            "\u{202a}\u{1f333}\"</script>",
        ),
    );
    let ends = ["<", ">", "&", "\u{2028}", "\u{2029}"];
    gives(
        "x",
        list(T::Str),
        texts(ends),
        concat!(
            r#"<script type="application/json" id="x">"#,
            r#"["\u003c","\u003e","\u0026","\u2028","\u2029"]</script>"#
        ),
    );
}

#[test]
fn null_is_the_null_of_json() {
    for ty in [T::Str, T::Int, list(T::Tree)] {
        gives(
            "x",
            null(ty),
            V::Null,
            r#"<script type="application/json" id="x">null</script>"#,
        );
    }
}

#[test]
fn markup_in_the_value_is_a_string_of_it() {
    let card = V::Card("a".into(), page([constant("<b title=\"&lt;\">")]));
    gives(
        "x",
        list(T::Card),
        V::List(vec![card]),
        concat!(
            r#"<script type="application/json" id="x">[{"title":"a","#,
            r#""body":"\u003cb title=\"\u0026lt;\"\u003e"}]</script>"#
        ),
    );
}

#[test]
fn it_waits_where_the_encoder_waits() {
    let slow = |n| V::Slow(n, false);
    let (end, waits) = json("x", &T::Slow, &slow(2));
    assert_eq!(waits, 2);
    assert_eq!(
        end.unwrap(),
        r#"<script type="application/json" id="x">"\u003cslow\u003e"</script>"#
    );
    let (end, waits) = json(
        "x",
        &list(T::Slow),
        &V::List(vec![slow(1), slow(0), slow(3)]),
    );
    assert_eq!(waits, 4);
    assert_eq!(
        end.unwrap(),
        concat!(
            r#"<script type="application/json" id="x">"#,
            r#"["\u003cslow\u003e","\u003cslow\u003e","\u003cslow\u003e"]</script>"#
        )
    );
}

#[test]
fn a_wait_that_is_dropped_gives_all_back() {
    for n in 0..3 {
        for polled in [false, true] {
            // `inside_of` looks at the region.
            inside_of(&CODECS.world, |at| {
                let ty = list(T::Slow);
                let all = V::List(vec![V::Slow(1, false); 3]);
                let args = [at.make(&T::Str, &text("x")), at.make(&ty, &all)];
                with_programs(at, |cx| {
                    let of = [Ret::Value(at.world.ty(&ty))];
                    let types = CallTypes::new(&of).with_result(DescId::HTML);
                    let args = args.each_ref().map(CallArg::value);
                    let mut called = cx.call_native_with::<Json>(&args, types).unwrap();
                    for _ in 0..n {
                        let Called::Waiting(pending) = called else {
                            panic!("{called:?}")
                        };
                        called = cx.resume(finish(pending.wait()));
                    }
                    let Called::Waiting(pending) = called else {
                        panic!("{called:?}")
                    };
                    let mut future = Box::pin(pending.wait());
                    if polled {
                        let waker = std::task::Waker::noop();
                        let mut cx = std::task::Context::from_waker(waker);
                        assert!(future.as_mut().poll(&mut cx).is_pending());
                    }
                });
            });
        }
    }
}

#[test]
fn it_fails_as_the_encoder_does() {
    let failed = |ty: T, v: V| json("x", &ty, &v).0.unwrap_err();
    // What JSON cannot carry (§24.3).
    let encoding = Some(FaultKind::Encoding);
    assert_eq!(failed(T::Float, text("NaN")).0, encoding);
    assert_eq!(failed(T::Int, text("9007199254740993")).0, encoding);
    let internal = Some(FaultKind::Internal);
    let hook = (internal, "it cannot be written".to_owned());
    assert_eq!(failed(T::Slow, V::Slow(0, true)), hook);
    assert_eq!(failed(T::Slow, V::Slow(2, true)), hook);
    let parts = failed(T::Html, html(page([part(1, "a.B", [])])));
    assert_eq!(parts, (internal, "deferred parts are not built yet".into()));
    // `date` has no program in this image.
    let none = failed(T::Date, text("2024-02-29"));
    assert_eq!(
        none,
        (internal, "the image has no codec program for `date`".into())
    );
}

#[test]
fn a_turn_without_programs_has_no_json() {
    inside_of(&CODECS.world, |at| {
        let args = [at.make(&T::Str, &text("x")), Value::Scalar(Scalar::Int(1))];
        let mut host = at.host();
        let (end, _) = call::<Json>(&mut host.cx(), at.world, &T::Int, &args, DescId::HTML);
        let failure = told(&end.unwrap_err());
        let said = "the turn has no codec programs".to_owned();
        assert_eq!(failure, (Some(FaultKind::Internal), said));
    });
}

// ── an `html` in a value that is encoded ─────────────────────────────────────

/// `cards.to_json()` for a list of records that each hold an `html`.
fn cards(cards: &[(&str, Page)]) -> Result<String, (Option<FaultKind>, String)> {
    inside_of(&CODECS.world, |at| {
        let ty = list(T::Card);
        let card = |(title, body): &(&str, Page)| V::Card((*title).into(), body.clone());
        let v = at.make(&ty, &V::List(cards.iter().map(card).collect()));
        with_programs(at, |cx| {
            let (end, waits) = call::<ToJson>(cx, at.world, &ty, &[v], DescId::JSON);
            assert_eq!(waits, 0);
            match end {
                Ok(Value::Obj(json)) => match cx.write_owned(json, Format::Json, Output::new()) {
                    WriteStep::Done(out) => Ok(String::from_utf8(out.into_bytes()).unwrap()),
                    step => panic!("{step:?}"),
                },
                Ok(other) => panic!("{other:?}"),
                Err(failure) => Err(told(&failure)),
            }
        })
    })
}

#[test]
fn a_record_with_markup_in_it_is_encoded() {
    let body = page([
        constant("<p"),
        attribute("title", AttributeKind::Plain, T::Str, text("a \"b\"")),
        constant(">\n"),
        hole(T::Str, text("1 < 2\\")),
        constant("</p>"),
    ]);
    let whole = document([constant("<html></html>")]);
    let json = cards(&[("first", body), ("second", whole), ("third", page([]))]);
    // The names of the members in their order, for a value of `json` has them so.
    assert_eq!(
        json.unwrap(),
        concat!(
            r#"[{"body":"<p title=\"a &quot;b&quot;\">\n1 &lt; 2\\</p>","title":"first"},"#,
            r#"{"body":"<html></html>","title":"second"},{"body":"","title":"third"}]"#
        )
    );
}

#[test]
fn a_part_in_it_ends_the_call_with_its_fault() {
    let with_part = page([constant("<p>"), part(1, "a.B", [(T::Str, text("x"))])]);
    let end = cards(&[("first", page([constant("<b>")])), ("second", with_part)]);
    let said = "deferred parts are not built yet".to_owned();
    assert_eq!(end, Err((Some(FaultKind::Internal), said)));
}

// ── `raw` ────────────────────────────────────────────────────────────────────

/// Runs `f` in the turn of a simulated worker; nothing may be left there.
fn in_a_turn(f: impl for<'r> FnOnce(&Task<'r>) + 'static) {
    let program = Rc::new(Program::new(CODECS.world.descs.clone()));
    let sim = Sim::new(program);
    let turn = sim.runtime().turn(TurnKind::Test);
    let turn = turn.run([], async move |task: Task<'_>, []| {
        f(&task);
        assert_eq!(task.region().stats().live(), 0);
        assert_eq!(task.region().open_handles(), 0);
        Ok(())
    });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
}

#[test]
fn raw_keeps_a_text_as_it_is() {
    in_a_turn(|task| {
        let world = &CODECS.world;
        let types = CallTypes::NONE.with_result(world.ty(&T::Raw).desc);
        for given in ["", "<b>&\"\u{0}</b>", "\u{1f333}"] {
            let raw = task.with_cx(|cx| {
                let given = Value::Obj(new_str(cx, given).unwrap());
                let args = [CallArg::value(&given)];
                match cx.call_native_with::<Raw>(&args, types).unwrap() {
                    Called::Done(v) => v,
                    other => panic!("{other:?}"),
                }
            });
            // The text that it was given is gone by now.
            assert_eq!(task.region().stats().live(), 1);
            let at = At {
                region: task.region(),
                world,
            };
            // Two holes, one between tags and one in an attribute.
            let pieces = [
                markup_support::raw(""),
                attribute("style", AttributeKind::Raw, T::Raw, text("")),
            ];
            let (plan, _) = lowered(world, &page(pieces));
            let Value::Obj(raw) = raw else {
                panic!("an object")
            };
            let operands = Ops(vec![Value::Obj(raw.clone()), Value::Obj(raw)]);
            let made = at.run(&plan, &operands).unwrap();
            let in_quotes = given.replace('&', "&amp;").replace('"', "&quot;");
            assert_eq!(whole(&made), format!("{given} style=\"{in_quotes}\""));
        }
    });
}

/// Calls `raw` in a context that has no task, as the top of a module is run.
fn raw_at_the_top<'r>(at: At<'r>, s: &str, result: &T) -> Result<Owned<'r>, String> {
    let mut host = at.host();
    let mut cx = host.cx();
    assert!(cx.task().is_none());
    let given = Value::Obj(new_str(&mut cx, s).unwrap());
    let types = CallTypes::NONE.with_result(at.world.ty(result).desc);
    match cx.call_native_with::<Raw>(&[CallArg::value(&given)], types) {
        Ok(Called::Done(Value::Obj(v))) => Ok(v),
        Ok(Called::Failed(failure)) => Err(told(&failure).1),
        other => panic!("{other:?}"),
    }
}

/// What a page of `at` writes for this `Raw` between tags, and in an attribute.
fn on_a_page<'r>(at: At<'r>, raw: &Owned<'r>) -> String {
    let pieces = [
        markup_support::raw(""),
        attribute("style", AttributeKind::Raw, T::Raw, text("")),
    ];
    let (plan, _) = lowered(at.world, &page(pieces));
    let operands = Ops(vec![Value::Obj(raw.clone()), Value::Obj(raw.clone())]);
    whole(&at.run(&plan, &operands).unwrap())
}

#[test]
fn a_raw_lasts_and_needs_no_task() {
    // `let badge = raw(...)` at the top of a module: made without a task, frozen
    // for all workers, and read by a page in the region of a turn.
    for given in ["", "<svg/>", "<b title=\"&\">\u{0}\u{1f333}</b>"] {
        let in_quotes = given.replace('&', "&amp;").replace('"', "&quot;");
        let written = format!("{given} style=\"{in_quotes}\"");
        let world = &CODECS.world;
        let heap = FrozenHeap::new(&world.descs);
        let frozen = inside_of(world, |at| {
            let made = raw_at_the_top(at, given, &T::Raw).unwrap();
            assert_eq!(on_a_page(at, &made), written);
            heap.freeze(made.val()).unwrap()
        });
        inside_of(world, |at| {
            assert_eq!(on_a_page(at, &frozen.owned()), written);
            // From one region to another, and the first is gone.
            let copy = inside_of(world, |from| {
                let made = raw_at_the_top(from, given, &T::Raw).unwrap();
                copy_out(made.val(), &at.host(), &[]).unwrap()
            });
            assert_eq!(on_a_page(at, &copy), written);
        });
    }
}

#[test]
fn raw_gives_what_its_result_is_said_to_be() {
    inside_of(&CODECS.world, |at| {
        for (ty, name) in [(T::Str, "str"), (T::Door, "Door"), (T::Twin, "Twin")] {
            let said = raw_at_the_top(at, "<b>", &ty).unwrap_err();
            assert_eq!(said, format!("`{name}` is no `Raw`"));
        }
    });
    in_a_turn(|task| {
        task.with_cx(|cx| {
            let given = Value::Obj(new_str(cx, "<b>").unwrap());
            let args = [CallArg::value(&given)];
            let called = cx.call_native::<Raw>(&args, None).unwrap();
            let Called::Failed(Failure::Fault(fault)) = called else {
                panic!("{called:?}")
            };
            assert_eq!(
                fault.message,
                "`raw` is called without the type of its result"
            );
        });
    });
}

#[test]
fn a_raw_is_a_value_of_its_table() {
    inside_of(&CODECS.world, |at| {
        let made = new_raw(&at.host(), at.world.desc(&T::Raw), "<b>").unwrap();
        assert_eq!(at.region.stats().live(), 1);
        assert_eq!(at.region.open_handles(), 0);
        drop(made);
        assert_eq!(at.region.stats().live(), 0);
        // Of another type, and of a table that is not the region's.
        let internal = |made: Result<_, Fault>| {
            let made: Result<Owned<'_>, _> = made;
            markup_support::internal(made)
        };
        internal(new_raw(&at.host(), at.world.desc(&T::Str), "<b>"));
        internal(new_raw(&at.host(), at.world.desc(&T::Door), "<b>"));
        internal(new_raw(&at.host(), WORLD.desc(&T::Raw), "<b>"));
        assert_eq!(at.region.stats().live(), 0);
    });
}

#[test]
fn a_raw_is_no_data() {
    // The library calls it a handle: it is neither compared nor written.
    inside_of(&CODECS.world, |at| {
        let one = || raw_at_the_top(at, "<b>", &T::Raw).unwrap();
        let (a, b) = (one(), one());
        let met = cmp::eq(&OwnerBodies, Item::Obj(a.val()), Item::Obj(b.val()));
        assert!(matches!(met, Err(CmpError::NotData { .. })), "{met:?}");
        for format in [Format::Text, Format::Json, Format::Column] {
            let step = at.host().cx().write_owned(one(), format, Output::new());
            assert!(matches!(step, WriteStep::NoForm(_)), "{step:?}");
        }
    });
}

#[test]
fn a_raw_that_is_kept_goes_with_its_region() {
    let region = Region::new();
    let at = At {
        region: &region,
        world: &CODECS.world,
    };
    // Its text is memory of the region, and nothing of it is elsewhere.
    let long = "<b>".repeat(1 << 18);
    let made = new_raw(&at.host(), at.world.desc(&T::Raw), &long).unwrap();
    std::mem::forget(made);
    let stats = region.stats();
    assert_eq!((stats.live(), stats.large, stats.handles), (1, 1, 0));
    drop(region);
}

// ── the records ──────────────────────────────────────────────────────────────

#[test]
fn the_symbols_are_those_of_the_library() {
    let symbols: Vec<_> = FUNCTIONS.iter().map(|f| f.symbol()).collect();
    assert_eq!(symbols, ["std_markup_json_json", "std_markup_json_raw"]);
    let [raw] = TYPES else {
        panic!("{} types", TYPES.len())
    };
    assert_eq!(raw.symbol(), "std_markup_types_raw");
    // Not that of a handle, which could not be frozen.
    assert_eq!(raw.class(), OpaqueClass::Function);
    assert!(raw.hooks().is_some_and(|h| std::ptr::eq(h, RAW_HOOKS)));
}
