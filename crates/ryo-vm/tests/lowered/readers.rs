//! Loops over streams and queries: what they make of the items, and that each
//! reader is closed on every way out.

use ryo_ir::image::Image;
use ryo_ir::lir::id::TypeId;
use ryo_rt::abi::testing::TestHost;
use ryo_rt::abi::{Failure, Fault, FaultKind, Host, NativeCx, NewBody, NewObj, Value};
use ryo_rt::desc::DescId;
use ryo_rt::handle::{Resource, is_handle_desc, new_object};
use ryo_rt::layout::Scalar;
use ryo_rt::region::{Region, RegionHost};
use ryo_vm::interp::Unwatched;
use ryo_vm::interp::testing::{
    Answer, Ended, GiveUp, Reply, ScriptedRuntime, run_chain, with_program,
};

use crate::cases::function;
use crate::chain::{opaque, value_as_text};
use crate::programs;

/// What a run is given.
#[derive(Clone, Copy)]
enum Given {
    Int(i64),
    Text(&'static str),
    Ints(&'static [i64]),
    /// A stream or a query, whose items the script has.
    Source,
    /// In place of an item, a fault.
    Fault,
}

use Given::{Int, Ints, Source, Text};

struct Nothing;

impl Resource for Nothing {
    fn close(self: Box<Self>) {}
}

/// A value of the type with this number.
fn value<'r>(host: &mut TestHost<'r>, region: &'r Region, given: Given, ty: TypeId) -> Value<'r> {
    let descs = host.descs();
    let desc = &descs[DescId(ty.0)];
    let mut cx = NativeCx::new(host);
    match given {
        Int(n) => Value::Scalar(Scalar::Int(n)),
        Text(text) => {
            let text = NewObj::byte_string(&mut cx, desc, text.as_bytes());
            Value::Obj(text.expect("a text"))
        }
        Ints(items) => {
            let mut list = NewObj::list(&mut cx, desc, items.len()).expect("a list");
            for &n in items {
                list.push_scalar(Scalar::Int(n)).expect("an item");
            }
            Value::Obj(list.finish().expect("a list"))
        }
        Source if is_handle_desc(desc) => {
            let host = RegionHost::new(region, descs);
            Value::Obj(new_object(&host, desc, Box::new(Nothing)).expect("a stream"))
        }
        Source => {
            let query = NewBody::new(&mut cx, desc, 0, 0).expect("a query");
            Value::Obj(query.finish())
        }
        Given::Fault => panic!("a fault is no value"),
    }
}

/// The end of a call. Each reader that is opened gets the next of `readers`, and
/// each of its items comes after `waits` waits.
fn call(image: &Image, name: &str, args: &[Given], readers: &[&[Given]], waits: u32) -> String {
    let func = function(image, name);
    let params = &image.functions()[func.index()].signature().params;
    with_program(image, &opaque(image), |program, patterns| {
        let region = Region::new();
        let end = {
            let descs = program.descs();
            let mut host = TestHost::over(&region, descs).with_service(patterns.clone());
            let given = args.iter().zip(params);
            let given = given
                .map(|(&arg, param)| value(&mut host, &region, arg, param.ty.ty))
                .collect();
            let mut runtime = ScriptedRuntime::new(1_000);
            for items in readers {
                let items = items.iter().map(|&item| {
                    let reply = match item {
                        Given::Fault => {
                            Reply::Fault(Fault::new(FaultKind::StoredData, "as the script says"))
                        }
                        item => Reply::Values(vec![value(&mut host, &region, item, TypeId::STR)]),
                    };
                    Answer::from(reply).after(waits)
                });
                runtime = runtime.reader(items.collect::<Vec<_>>());
            }
            let ended = run_chain(
                &mut host,
                program,
                &runtime,
                Unwatched,
                func,
                given,
                GiveUp::Never,
            );
            assert_eq!(runtime.depth(), 0, "{name} leaves a frame");
            assert_eq!(runtime.open_readers(), 0, "{name} leaves a reader open");
            runtime.clear();
            match ended {
                Ended::Done(value) => value_as_text(&value),
                Ended::Failed(Failure::Fault(fault)) => format!("fault {}", fault.kind.name()),
                other => panic!("{other:?}"),
            }
        };
        assert_eq!(region.stats().live(), 0, "{name} leaves objects");
        assert_eq!(region.open_handles(), 0, "{name} leaves a stream");
        end
    })
}

#[test]
fn what_arrives_is_read_and_closed() {
    let case = programs::all()
        .into_iter()
        .find(|case| case.name == "arriving");
    let (mut image, _) = programs::lower(&case.expect("a case").program()).expect("an image");
    programs::fill(&mut image);
    let image = image.finish().expect("an image");
    let total: &[(&[Given], &str)] = &[
        (&[], "0"),
        (&[Int(1), Int(2), Int(3)], "6"),
        // More than the most returns, zero ends the loop, less goes on.
        (&[Int(1), Int(9), Int(2)], "1"),
        (&[Int(1), Int(0), Int(2)], "1"),
        (&[Int(1), Int(-5), Int(2)], "3"),
        (&[Int(1), Given::Fault], "fault stored_data"),
        (&[Int(i64::MAX - 1), Int(1)], "0"),
    ];
    let texts: &[Given] = &[Text("ab"), Text("abcd"), Text("c")];
    let (some, more): (&[Given], &[Given]) = (&[Int(3), Int(5), Int(0), Int(4)], &[Int(5)]);
    let xs = Ints(&[10, 20]);
    for waits in [0, 1] {
        let run = |name: &str, args: &[Given], readers: &[&[Given]], end: &str| {
            let found = call(&image, name, args, readers, waits);
            assert_eq!(found, end, "{name}, after {waits} waits for each item");
        };
        for (items, end) in total {
            run("total", &[Source, Int(7)], &[items], end);
        }
        run("last", &[Source], &[&[]], "none");
        run("last", &[Source], &[texts], "c");
        run(
            "last",
            &[Source],
            &[&[Text("ab"), Given::Fault]],
            "fault stored_data",
        );
        run("behind", &[Source, Text("ab")], &[texts], "abcd!");
        run("behind", &[Source, Text("c")], &[texts], "c");
        run("place", &[xs, Source], &[&[Int(1), Int(0), Int(1)]], "50");
        run("place", &[xs, Source], &[&[Int(1), Int(2)]], "fault index");
        // The query is run once for each item of the stream.
        run("met", &[Source, Source], &[&[Int(5)], some], "52");
        run("met", &[Source, Source], &[&[Int(4)], some], "-4");
        run(
            "met",
            &[Source, Source],
            &[&[Int(8), Int(5)], some, more],
            "52",
        );
        run(
            "met",
            &[Source, Source],
            &[&[Int(4), Int(5)], more, more],
            "52",
        );
        let end = "fault stored_data";
        run(
            "met",
            &[Source, Source],
            &[&[Int(4)], &[Int(1), Given::Fault]],
            end,
        );
        run("met", &[Source, Source], &[&[]], "0");
    }
}
