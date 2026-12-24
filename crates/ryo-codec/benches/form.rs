//! The bench of T-CD-02: a form of twenty fields of mixed types, from the
//! bytes of its body to the finished record in a region, in at most 3 µs.
//!
//! The program is prepared once, outside of that measurement, as an image does
//! when it is loaded; `prepare` says what it costs. Also measured are the
//! first step alone, the pairs alone, a form in which every value is wrong,
//! a list of records, and the way back from the record to its text.

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use std::hint::black_box;

use ryo_codec::form::{self, Keys, Pairs, Place};
use ryo_codec::text::{Findings, Image, Program, Step};
use ryo_plan::codec::{Boundary, Check, CodecPlan, Field, Limit, Node, Number, Presence, Shape};
use ryo_plan::common::{DefaultValue, Place as At, Ty};
use ryo_plan::id::{CodecId, ConstId, FuncId, TableId, TypeId};
use ryo_rt::abi::{NativeCx, Owned, Value};
use ryo_rt::desc::{DescBuilder, DescId, DescTable, FieldDecl, IdKey, Kind, TyRef};
use ryo_rt::layout::Scalar;
use ryo_rt::region::{Region, RegionHost};

struct Types {
    descs: DescTable,
    codecs: Vec<CodecPlan>,
}

impl<'r> Image<'r> for Types {
    fn codec(&self, id: CodecId) -> Option<&CodecPlan> {
        self.codecs.get(id.0 as usize)
    }

    fn constant(&self, _: ConstId) -> Option<Value<'r>> {
        Some(Value::Scalar(Scalar::Int(1)))
    }

    fn function(&self, _: FuncId) -> Option<Owned<'r>> {
        None
    }
}

/// The names, types and checks of the twenty fields, and what is submitted.
fn fields(id: DescId, stage: DescId) -> Vec<(&'static str, DescId, Vec<Check>, &'static str)> {
    let count = |low, high| {
        Check::Limit(Limit::Count {
            low,
            high: Some(high),
        })
    };
    let range = |low, high| {
        Check::Limit(Limit::Range {
            low: Some(Number::Int(low)),
            high: Some(Number::Int(high)),
            below: false,
        })
    };
    vec![
        ("first_name", DescId::STR, vec![count(1, 60)], "Ada"),
        ("last_name", DescId::STR, vec![count(1, 60)], "Lovelace"),
        (
            "email",
            DescId::STR,
            vec![count(3, 200)],
            "ada%40example.org",
        ),
        ("street", DescId::STR, vec![count(1, 200)], "12+Long+Street"),
        ("city", DescId::STR, vec![count(1, 60)], "London"),
        ("postcode", DescId::STR, vec![count(2, 10)], "N1"),
        ("country", DescId::STR, vec![count(2, 2)], "GB"),
        ("age", DescId::INT, vec![range(0, 150)], "36"),
        ("quantity", DescId::INT, vec![range(1, 100)], "12"),
        ("points", DescId::INT, vec![], "120934"),
        (
            "price",
            DescId::DECIMAL,
            vec![Check::Limit(Limit::Scale(2))],
            "19.99",
        ),
        ("weight", DescId::FLOAT, vec![], "2.5"),
        ("newsletter", DescId::BOOL, vec![], "on"),
        ("terms", DescId::BOOL, vec![], "true"),
        ("born", DescId::DATE, vec![], "1815-12-10"),
        ("at", DescId::TIME, vec![], "2024-05-31T08:30:00Z"),
        ("length", DescId::DURATION, vec![], "PT1H30M"),
        ("stage", stage, vec![], "planted"),
        ("species", id, vec![], "species_01hz8y3n5q7r9t1v3w5x7z9adz"),
        (
            "note",
            DescId::STR,
            vec![count(0, 500)],
            "Leave+it+at+the+door",
        ),
    ]
}

fn types() -> (Types, String, String) {
    let mut b = DescBuilder::new();
    let id = b.add(
        "id<Species>",
        Kind::Id {
            table: "Species".into(),
            key: IdKey::Generated,
        },
    );
    let cases = ["seed", "planted", "grown"].map(Box::from).into();
    let stage = b.add("Stage", Kind::PlainEnum { cases });
    let fields = fields(id, stage);
    let decls = fields.iter().map(|f| FieldDecl::new(f.0, TyRef::of(f.1)));
    let kind = Kind::Record {
        fields: decls.collect(),
        row_of: None,
    };
    let form = b.add("Form", kind);
    let line = b.add(
        "Line",
        Kind::Record {
            fields: ["sku", "count"]
                .map(|n| match n {
                    "sku" => FieldDecl::new(n, TyRef::of(DescId::STR)),
                    _ => FieldDecl::new(n, TyRef::of(DescId::INT)),
                })
                .into(),
            row_of: None,
        },
    );
    let list = b.add(
        "[Line]",
        Kind::List {
            elem: TyRef::of(line),
        },
    );
    let order = b.add(
        "Order",
        Kind::Record {
            fields: [FieldDecl::new("lines", TyRef::of(list))].into(),
            row_of: None,
        },
    );
    let descs = b.build().unwrap();

    let ty = |id: DescId| Ty {
        id: TypeId(id.0),
        nullable: false,
    };
    let node = |id: DescId, shape, checks: Vec<Check>| Node {
        ty: ty(id),
        shape,
        checks: checks.into(),
    };
    let field = |i: usize, name: &str| Field::required(name, i as u32, i as u32);
    let mut nodes = Vec::new();
    for (_, desc, checks, _) in &fields {
        let shape = match *desc == id {
            true => Shape::Id(TableId(0)),
            false => Shape::Leaf,
        };
        nodes.push(node(*desc, shape, checks.clone()));
    }
    let list_of = fields.iter().enumerate().map(|(i, f)| field(i, f.0));
    nodes.push(node(form, Shape::Record(list_of.collect()), vec![]));

    let count = Field {
        presence: Presence::Default(DefaultValue::Constant(ConstId(0))),
        ..field(1, "count")
    };
    let lines = vec![
        node(DescId::STR, Shape::Leaf, vec![]),
        node(DescId::INT, Shape::Leaf, vec![]),
        node(line, Shape::Record([field(0, "sku"), count].into()), vec![]),
        node(list, Shape::List(2), vec![]),
        node(
            order,
            Shape::Record([Field::required("lines", 0, 3)].into()),
            vec![],
        ),
    ];
    let plan = |nodes: Vec<Node>| CodecPlan {
        nodes: nodes.into(),
        place: At::new("bench.ryo", 0, 0),
    };
    let codecs = vec![plan(nodes), plan(lines)];
    let body: Vec<String> = fields.iter().map(|f| format!("{}={}", f.0, f.3)).collect();
    let bad: Vec<String> = fields.iter().map(|f| format!("{}=", f.0)).collect();
    (Types { descs, codecs }, body.join("&"), bad.join("&"))
}

const BODY: Place<'static> = Place {
    input: 0,
    boundary: Boundary::Form,
    keys: Keys::Fields,
};

/// Reads `text` to its end. Gives the record, or `None` if there are problems.
fn decode<'r>(
    cx: &mut NativeCx<'_, 'r>,
    types: &Types,
    program: &'r Program,
    text: &[u8],
) -> Option<Value<'r>> {
    let pairs = Pairs::strict(text).unwrap();
    let mut findings = Findings::new();
    let mut files = |_| None;
    let draft = form::read(cx, program, BODY, &pairs, &mut files, &mut findings);
    let draft = draft.unwrap().unwrap();
    match draft.finish(cx, types, findings.problems) {
        Step::Done(finished) => finished.value,
        _ => panic!("nothing waits here"),
    }
}

fn bench(c: &mut Criterion) {
    let (types, body, bad) = types();
    let program = Program::prepare(&types, &types.descs, CodecId(0)).unwrap();
    let order = Program::prepare(&types, &types.descs, CodecId(1)).unwrap();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &types.descs);
    let mut cx = host.cx();
    let mut group = c.benchmark_group("form");

    group.throughput(Throughput::Elements(20));
    group.bench_function("20_fields", |b| {
        b.iter(|| decode(&mut cx, &types, &program, black_box(body.as_bytes())).unwrap());
    });
    group.bench_function("20_fields/pairs_only", |b| {
        b.iter(|| Pairs::strict(black_box(body.as_bytes())).unwrap().len());
    });
    group.bench_function("20_fields/first_step", |b| {
        b.iter(|| {
            let pairs = Pairs::strict(black_box(body.as_bytes())).unwrap();
            let mut findings = Findings::new();
            let draft = form::read(
                &mut cx,
                &program,
                BODY,
                &pairs,
                &mut |_| None,
                &mut findings,
            );
            draft.unwrap().unwrap()
        });
    });
    group.bench_function("20_fields/all_empty", |b| {
        b.iter(|| decode(&mut cx, &types, &program, black_box(bad.as_bytes())).is_none());
    });
    let record = decode(&mut cx, &types, &program, body.as_bytes()).unwrap();
    group.bench_function("20_fields/back_to_text", |b| {
        let Value::Obj(record) = &record else {
            panic!("a record")
        };
        let item = ryo_rt::abi::Item::Obj(record.val());
        b.iter(|| {
            let pairs = form::pairs_of(&types.descs, &program, None, black_box(item));
            pairs.unwrap().to_query().len()
        });
    });

    group.throughput(Throughput::Elements(1000));
    let lines: Vec<String> = (0..1000).map(|i| format!("lines.{i}.sku=a{i}")).collect();
    let lines = lines.join("&");
    group.bench_function("1000_records", |b| {
        b.iter(|| decode(&mut cx, &types, &order, black_box(lines.as_bytes())).unwrap());
    });

    group.throughput(Throughput::Elements(1));
    group.bench_function("prepare", |b| {
        b.iter(|| Program::prepare(&types, &types.descs, black_box(CodecId(0))).unwrap());
    });
    group.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
