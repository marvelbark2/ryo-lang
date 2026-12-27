//! The examples of `ryo_ir` that need neither tasks nor marks, lowered from their
//! sources. Their code is written by hand there, and so is what comes of each run.

use ryo_ir::image::{ConstValue, Image};
use ryo_ir::lir::examples::{self, End, Example, Fails};
use ryo_ir::lir::id::ConstId;
use ryo_ir::lir::ty::Kind;

use crate::{cases, chain, programs};

/// A constant as the source writes it.
fn written(image: &Image, id: ConstId) -> String {
    let constant = &image.constants()[id.index()];
    let entry = image.types().get(constant.ty.ty).expect("a type");
    let list = |parts: Vec<String>| parts.join(", ");
    match &constant.value {
        ConstValue::Null => "null".into(),
        ConstValue::Bool(holds) => holds.to_string(),
        // It is no literal with a sign.
        ConstValue::Int(i64::MIN) => format!("-{} - 1", i64::MAX),
        ConstValue::Int(n) => n.to_string(),
        ConstValue::Decimal(units) => {
            let hundredths = units / 10_i128.pow(16);
            format!("{}.{:02}", hundredths / 100, hundredths % 100)
        }
        ConstValue::Str(text) => format!("{text:?}"),
        ConstValue::List(items) => {
            let items = items.iter().map(|&item| written(image, item));
            format!("[{}]", list(items.collect()))
        }
        ConstValue::Map(entries) if entries.is_empty() => "[:]".into(),
        ConstValue::Map(entries) => {
            let one = |&(k, v): &(ConstId, ConstId)| {
                format!("{}: {}", written(image, k), written(image, v))
            };
            format!("[{}]", list(entries.iter().map(one).collect()))
        }
        ConstValue::Object(values) => {
            let fields = entry.kind.fields().iter().zip(values);
            let fields = fields.map(|(decl, value)| {
                let value = value.expect("no field is optional");
                format!("{}: {}", decl.name, written(image, value))
            });
            let fields = list(fields.collect());
            match &entry.kind {
                Kind::Case { .. } if values.is_empty() => entry.name.to_string(),
                Kind::Case { .. } => format!("{}({fields})", entry.name),
                _ => format!("{{ {fields} }}"),
            }
        }
        other => panic!("{other:?} is not written"),
    }
}

/// A constant as [`chain::call`] shows a value.
fn shown(image: &Image, id: ConstId) -> String {
    let constant = &image.constants()[id.index()];
    match &constant.value {
        ConstValue::Null => "null".into(),
        ConstValue::Int(n) => n.to_string(),
        ConstValue::Str(text) => text.to_string(),
        ConstValue::Map(entries) => {
            let mut entries: Vec<(String, String)> = entries
                .iter()
                .map(|&(k, v)| (shown(image, k), shown(image, v)))
                .collect();
            entries.sort();
            let entries = entries.iter().map(|(k, v)| format!("{k}: {v}"));
            format!("[{}]", entries.collect::<Vec<_>>().join(", "))
        }
        ConstValue::Object(values) => {
            let entry = image.types().get(constant.ty.ty).expect("a type");
            let fields = entry.kind.fields().iter().zip(values);
            let fields = fields.map(|(decl, value)| {
                let value = value.expect("no field is optional");
                format!("{}: {}", decl.name, shown(image, value))
            });
            let fields = fields.collect::<Vec<_>>().join(", ");
            format!("{}({fields})", entry.name)
        }
        other => panic!("{other:?} is not shown"),
    }
}

/// Lowers the source with a function for each run, and compares what comes of
/// them. `changed` are the places in which the reader of these tests wants a
/// mark that the language does not have.
fn ends_as_it_says(e: &Example, result: &str, changed: &[(&str, &str)]) {
    let mut text = e.source.to_owned();
    for (from, to) in changed {
        assert_eq!(text.matches(from).count(), 1, "{}: {from}", e.name);
        text = text.replace(from, to);
    }
    for (n, run) in e.runs.iter().enumerate() {
        let args = run.args.iter().map(|&arg| written(&e.image, arg));
        let args = args.collect::<Vec<_>>().join(", ");
        text += &format!("\nfn run{n}() -> {result} {{ {}({args}) }}\n", e.name);
    }
    let (image, missing) = programs::lower(&programs::program(e.name, &text)).expect("an image");
    assert_eq!(missing, [], "{}", e.name);
    let image = image.finish().expect("an image");
    ryo_ir::verify::verify(&image).expect("it holds");
    for (n, run) in e.runs.iter().enumerate() {
        let what = format!("{}: {}", e.name, run.about);
        let name = format!("run{n}");
        if let End::Done(values) = &run.end {
            let end = shown(&e.image, values[0]);
            assert_eq!(chain::call(&image, &name), end, "{what}");
            if run.logged.is_empty() {
                continue;
            }
        }
        let out = cases::call(&image, &name, 0);
        if let End::Failed(end) = &run.end {
            let first = out.traces.first().expect("a trace");
            assert!(began(&e.image, end, first), "{what}: {first}, not {end:?}");
        }
        let mut both = out.logged.iter().zip(&run.logged);
        let is_logged = both.all(|(trace, end)| began(&e.image, end, trace));
        assert!(is_logged, "{what} logs {:?}", out.logged);
        assert_eq!(out.logged.len(), run.logged.len(), "{what}");
    }
}

/// Whether a trace is that of a failure, by what it is and where it began.
fn began(image: &Image, end: &Fails, trace: &str) -> bool {
    let (what, at) = match end {
        Fails::Error { error, at } => {
            let ty = image.constants()[error.index()].ty.ty;
            let name = &image.types().get(ty).expect("a type").name;
            (format!("error {name} at "), at)
        }
        Fails::Fault { kind, at } => (format!("fault {} at ", kind.name()), at),
        Fails::Signal(kind) => panic!("a signal {kind:?}"),
    };
    let place = format!(":{}:{}", at.at.line, at.at.column);
    trace.strip_prefix(&what).is_some_and(|places| {
        let first = places.split(", ").next();
        first.is_some_and(|first| first.ends_with(&place))
    })
}

#[test]
fn the_examples_end_as_they_say() {
    let all = examples::all();
    let example = |name: &str| all.iter().find(|e| e.name == name).expect("an example");
    ends_as_it_says(example("digit_sum"), "int", &[]);
    ends_as_it_says(example("find_name"), "int?", &[]);
    ends_as_it_says(example("describe"), "str", &[]);
    ends_as_it_says(example("count_words"), "Tally", &[]);
    ends_as_it_says(
        example("make_and_call"),
        "int",
        &[("> limit {", "> limit! {")],
    );
    ends_as_it_says(example("parse_or_zero"), "int", &[]);
    ends_as_it_says(example("close_in_order"), "int", &[]);
}
