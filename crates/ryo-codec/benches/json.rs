//! The bench of T-CD-01: how fast an order of twelve fields, a little over 300
//! bytes of JSON, becomes text, and how fast text becomes an order.
//!
//! The goals are 1 GiB/s one way and 400 MiB/s the other. A rate says as much of
//! the machine as of the code, so two things that every machine does as fast as
//! it can go over the same bytes in the same run: a copy, and the check that
//! they are UTF-8.
//!
//! The encoder appends to one buffer over and over. The decoder starts from
//! bytes and is done when the order stands in its region; giving it back is
//! part of the time. Programs are prepared once, as an image does when it is
//! loaded. Beside the two stand what they cannot go below as long as `ryo_rt`
//! does its part as it does (`values_alone`: the text forms, and the objects
//! for the strings), the first step of reading, a list of a thousand orders,
//! and a `json` made of the same bytes and written again.

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use std::hint::black_box;
use std::rc::Rc;

use ryo_codec::json::{self, JSON_HOOKS, Programs};
use ryo_codec::text::{Findings, Image, Program, Step};
use ryo_plan::codec::{Boundary, Check, CodecPlan, Field, Limit, Node, Number, Shape};
use ryo_plan::common::{Place, Ty};
use ryo_plan::id::{CodecId, ConstId, FuncId, TableId, TypeId};
use ryo_rt::abi::{Item, NativeCx, Output, Owned, Value, WriteStep};
use ryo_rt::desc::{
    DescBuilder, DescId, DescTable, Direction, FieldDecl, Format, IdKey, Kind, TyRef, TypeDesc,
};
use ryo_rt::region::{Region, RegionHost};
use ryo_rt::text::form::{self, Read};
use ryo_rt::text::{TextBuilder, value::new_str};

struct Types {
    descs: DescTable,
    codecs: Vec<CodecPlan>,
}

impl<'r> Image<'r> for &Types {
    fn codec(&self, id: CodecId) -> Option<&CodecPlan> {
        self.codecs.get(id.0 as usize)
    }

    fn constant(&self, _: ConstId) -> Option<Value<'r>> {
        None
    }

    fn function(&self, _: FuncId) -> Option<Owned<'r>> {
        None
    }
}

impl<'r> Programs<'r> for &Types {
    fn program(&self, _: &'r TypeDesc, _: Direction) -> Option<&'r Program> {
        None
    }

    fn invalid(&self) -> Option<&'r TypeDesc> {
        None
    }
}

/// The record as JSON, its members in the order of the declaration.
const ORDER: &str = concat!(
    r#"{"id":"order_01hz8y3n5q7r9t1v3w5x7z9adz","number":120934,"#,
    r#""customer":"Ada Lovelace","email":"ada@example.org","#,
    r#""address":"12 Long Street, London N1","status":"packed","#,
    r#""total":"219.90","weight":2.75,"paid":true,"#,
    r#""placed_at":"2024-05-31T08:30:00.000000Z","due":"2024-06-14","#,
    r#""note":"Leave it at the door if nobody is in."}"#,
);

const ORDER_ID: CodecId = CodecId(0);
const LIST_ID: CodecId = CodecId(1);

fn types() -> Types {
    let count = |low, high| {
        Check::Limit(Limit::Count {
            low,
            high: Some(high),
        })
    };
    let positive = Check::Limit(Limit::Range {
        low: Some(Number::Int(1)),
        high: None,
        below: false,
    });
    let mut b = DescBuilder::new();
    let id = b.add(
        "id<Order>",
        Kind::Id {
            table: "shop.Order".into(),
            key: IdKey::Generated,
        },
    );
    let cases = ["placed", "packed", "sent"].map(Box::from).into();
    let status = b.add("Status", Kind::PlainEnum { cases });
    let fields = [
        ("id", id, vec![]),
        ("number", DescId::INT, vec![positive]),
        ("customer", DescId::STR, vec![count(1, 100)]),
        ("email", DescId::STR, vec![count(3, 200)]),
        ("address", DescId::STR, vec![count(1, 200)]),
        ("status", status, vec![]),
        (
            "total",
            DescId::DECIMAL,
            vec![Check::Limit(Limit::Scale(2))],
        ),
        ("weight", DescId::FLOAT, vec![]),
        ("paid", DescId::BOOL, vec![]),
        ("placed_at", DescId::TIME, vec![]),
        ("due", DescId::DATE, vec![]),
        ("note", DescId::STR, vec![count(0, 500)]),
    ];
    let decls = fields.iter().map(|f| FieldDecl::new(f.0, TyRef::of(f.1)));
    let kind = Kind::Record {
        fields: decls.collect(),
        row_of: None,
    };
    let order = b.add("Order", kind);
    let elem = TyRef::of(order);
    let list = b.add("[Order]", Kind::List { elem });
    b.set_hooks(DescId::JSON, &JSON_HOOKS).unwrap();
    let descs = b.build().unwrap();

    let ty = |id: DescId| Ty {
        id: TypeId(id.0),
        nullable: false,
    };
    let mut nodes: Vec<Node> = Vec::new();
    for (_, desc, checks) in &fields {
        let shape = match *desc == id {
            true => Shape::Id(TableId(0)),
            false => Shape::Leaf,
        };
        nodes.push(Node::new(ty(*desc), shape).with(checks.clone()));
    }
    let all = (0..).zip(&fields).map(|(i, f)| Field::required(f.0, i, i));
    nodes.push(Node::new(ty(order), Shape::Record(all.collect())));
    let plan = |nodes: Vec<Node>| CodecPlan {
        nodes: nodes.into(),
        place: Place::new("bench.ryo", 0, 0),
    };
    let lists = vec![
        Node::new(ty(order), Shape::Program(ORDER_ID)),
        Node::new(ty(list), Shape::List(0)),
    ];
    Types {
        descs,
        codecs: vec![plan(nodes), plan(lists)],
    }
}

fn decode<'r>(
    cx: &mut NativeCx<'_, 'r>,
    types: &&'r Types,
    program: &'r Program,
    json: &[u8],
) -> Value<'r> {
    let mut findings = Findings::new();
    let draft = json::read(cx, program, Boundary::Body, 0, json, &mut findings);
    match draft.unwrap().finish(cx, types, findings.problems) {
        Step::Done(finished) => finished.value.expect("a sound record"),
        _ => panic!("nothing waits here"),
    }
}

fn encode<'r>(
    cx: &mut NativeCx<'_, 'r>,
    programs: &Rc<dyn Programs<'r> + 'r>,
    program: &'r Program,
    value: &Owned<'r>,
    mut buffer: Vec<u8>,
) -> Vec<u8> {
    buffer.clear();
    let (value, out) = (Value::Obj(value.clone()), Output::from(buffer));
    match json::write(cx, programs, program, Boundary::Response, value, out) {
        WriteStep::Done(out) => out.into_bytes(),
        _ => panic!("nothing waits here"),
    }
}

fn bench(c: &mut Criterion) {
    let types = types();
    let prepare = |id| Program::prepare(&&types, &types.descs, id).unwrap();
    let (order, list) = (prepare(ORDER_ID), prepare(LIST_ID));
    let region = Region::new();
    let mut host = RegionHost::new(&region, &types.descs);
    let mut cx = host.cx();
    let programs: Rc<dyn Programs<'_> + '_> = Rc::new(&types);
    let mut group = c.benchmark_group("json");

    let bytes = ORDER.as_bytes();
    let record = decode(&mut cx, &&types, &order, bytes);
    let Value::Obj(record) = record else {
        panic!("a record")
    };
    let mut buffer = encode(&mut cx, &programs, &order, &record, Vec::new());
    assert_eq!(str::from_utf8(&buffer), Ok(ORDER));

    group.throughput(Throughput::Bytes(bytes.len() as u64));
    group.bench_function("12_fields/copy", |b| {
        let mut to = Vec::new();
        b.iter(|| {
            to.clear();
            to.extend_from_slice(black_box(bytes));
            black_box(&to);
        });
    });
    group.bench_function("12_fields/from_utf8", |b| {
        b.iter(|| std::str::from_utf8(black_box(bytes)).unwrap().len());
    });
    group.bench_function("12_fields/encode", |b| {
        b.iter(|| {
            let old = std::mem::take(&mut buffer);
            buffer = encode(&mut cx, &programs, &order, black_box(&record), old);
        });
    });
    // The text form of each value that is no text, one after the other.
    group.bench_function("12_fields/encode/values_alone", |b| {
        let mut text = TextBuilder::new();
        let record = record.val();
        b.iter(|| {
            text.clear();
            for (i, field) in record.desc().field_decls().iter().enumerate() {
                let item = record.field(i).unwrap();
                if let Item::Scalar(_) = item {
                    let desc = &types.descs[field.ty.desc];
                    assert!(form::write(desc, black_box(item), None, &mut text));
                }
            }
            text.finish().unwrap().len()
        });
    });
    group.bench_function("12_fields/decode", |b| {
        b.iter(|| decode(&mut cx, &&types, &order, black_box(bytes)));
    });
    group.bench_function("12_fields/decode/first_step", |b| {
        b.iter(|| {
            let mut findings = Findings::new();
            let json = black_box(bytes);
            json::read(&mut cx, &order, Boundary::Body, 0, json, &mut findings).unwrap()
        });
    });
    // Each value from its own text, already cut out, as a scalar or an object.
    group.bench_function("12_fields/decode/values_alone", |b| {
        let record = record.val();
        let mut texts = Vec::new();
        for (i, field) in record.desc().field_decls().iter().enumerate() {
            let desc = &types.descs[field.ty.desc];
            let mut text = TextBuilder::new();
            assert!(form::write(desc, record.field(i).unwrap(), None, &mut text));
            texts.push((desc, text.finish().unwrap().to_owned()));
        }
        b.iter(|| {
            for (desc, text) in &texts {
                if let Read::Text(t) = form::read(desc, black_box(text)).unwrap() {
                    drop(black_box(new_str(&mut cx, t).unwrap()));
                }
            }
        });
    });
    group.bench_function("12_fields/as_json", |b| {
        b.iter(|| {
            let mut findings = Findings::new();
            json::read_value(&mut cx, 0, black_box(bytes), &mut findings).unwrap()
        });
    });
    let mut findings = Findings::new();
    let value = json::read_value(&mut cx, 0, bytes, &mut findings).unwrap();
    let value = value.unwrap();
    group.bench_function("12_fields/json_to_text", |b| {
        b.iter(|| {
            let mut out = Output::from(std::mem::take(&mut buffer));
            let value = black_box(&value).clone();
            out = match cx.write_owned(value, Format::Json, out) {
                WriteStep::Done(out) => out,
                _ => panic!("a `json` never waits"),
            };
            buffer = out.into_bytes();
            buffer.clear();
        });
    });

    let many = format!("[{}]", [ORDER; 1000].join(","));
    group.throughput(Throughput::Bytes(many.len() as u64));
    let Value::Obj(records) = decode(&mut cx, &&types, &list, many.as_bytes()) else {
        panic!("a list")
    };
    group.bench_function("1000_records/encode", |b| {
        b.iter(|| {
            let old = std::mem::take(&mut buffer);
            buffer = encode(&mut cx, &programs, &list, black_box(&records), old);
        });
    });
    group.bench_function("1000_records/decode", |b| {
        b.iter(|| decode(&mut cx, &&types, &list, black_box(many.as_bytes())));
    });
    group.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
