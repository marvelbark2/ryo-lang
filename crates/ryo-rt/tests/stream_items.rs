//! The functions of streams with items of each kind: scalars, objects that are
//! counted, records, and each of them where `null` is one as well. And what
//! the function of a `map` or a `filter` may do with the stream it is for.

mod stream_support;
mod task_support;

use ryo_rt::abi::{
    CallArg, CallTypes, Called, Completion, Failure, Item, Native, NewObj, Owned, Status, Val,
    Value,
};
use ryo_rt::coll::list_get;
use ryo_rt::desc::{DescId, FieldDecl, Kind, Ret, TyRef};
use ryo_rt::layout::Scalar;
use ryo_rt::stream::{Reader, natives};
use ryo_rt::task::Task;
use stream_support::*;

/// One type of items, and what is made of it.
#[derive(Clone, Copy)]
struct Of {
    name: &'static str,
    item: TyRef,
    stream: DescId,
    list: DescId,
    /// `(T) -> T`, `(T) -> str?` and `(T) -> bool`.
    each: DescId,
    named: DescId,
    test: DescId,
}

struct Types {
    note: DescId,
    /// `stream<str?>`.
    names: DescId,
    all: Vec<Of>,
}

fn world() -> (World, Types) {
    World::with(|b, _| {
        let note = Kind::Record {
            fields: Box::new([
                FieldDecl::new("name", TyRef::of(DescId::STR)),
                FieldDecl::new("n", TyRef::of(DescId::INT)),
            ]),
            row_of: None,
        };
        let note = b.add("Note", note);
        let name = TyRef::nullable(DescId::STR);
        let names = b.add("a stream of names", Kind::Stream { item: name });
        let kinds = [
            ("int", TyRef::of(DescId::INT)),
            ("int?", TyRef::nullable(DescId::INT)),
            ("str", TyRef::of(DescId::STR)),
            ("str?", TyRef::nullable(DescId::STR)),
            ("Note", TyRef::of(note)),
            ("Note?", TyRef::nullable(note)),
        ];
        let all = kinds.map(|(name_of, item)| {
            let mut function = |what: &str, result: TyRef| {
                let result = Ret::Value(result);
                let params = Box::new([item]);
                let name = format!("({name_of}) -> {what}");
                let function = b.add(&*name, Kind::Function { params, result });
                let captures = Box::new([]);
                b.add(name, Kind::Closure { function, captures })
            };
            let each = function("the same", item);
            let named = function("its name", name);
            let test = function("bool", TyRef::of(DescId::BOOL));
            Of {
                name: name_of,
                item,
                stream: b.add(format!("a stream of {name_of}"), Kind::Stream { item }),
                list: b.add(format!("a list of {name_of}"), Kind::List { elem: item }),
                each,
                named,
                test,
            }
        });
        Types {
            note,
            names,
            all: all.into(),
        }
    })
}

/// The `n`-th item of a type: every third is `null` if one can be.
fn item<'r>(task: &Task<'r>, note: DescId, of: TyRef, n: i64) -> Value<'r> {
    if of.nullable && n % 3 == 0 {
        Value::Null
    } else if of.desc == DescId::INT {
        number(n)
    } else if of.desc == DescId::STR {
        text(task, &n.to_string())
    } else {
        let Value::Obj(name) = text(task, &n.to_string()) else {
            unreachable!()
        };
        task.with_cx(|cx| {
            let mut made = NewObj::fields(cx, &cx.descs()[note]).unwrap();
            made.set(0, name).unwrap();
            made.set_scalar(1, Scalar::Int(-n)).unwrap();
            Value::Obj(made.finish().unwrap())
        })
    }
}

fn object(v: Val<'_>) -> String {
    match (v.str(), v.field(0), v.field(1)) {
        (Some(s), ..) => s.to_owned(),
        (None, Some(Item::Obj(name)), Some(Item::Scalar(Scalar::Int(n)))) => {
            format!("{}{n}", name.str().unwrap())
        }
        _ => panic!("{v:?}"),
    }
}

fn value(v: &Value<'_>) -> String {
    match v {
        Value::Null => "null".to_owned(),
        Value::Scalar(Scalar::Int(n)) => n.to_string(),
        Value::Obj(o) => object(o.val()),
        other => panic!("{other:?}"),
    }
}

/// Calls a native with the type arguments `types`, whose result is of the type
/// `result` if it has one.
fn call<'r, N: Native>(
    task: &Task<'r>,
    types: &[TyRef],
    args: &[CallArg<'_, 'r>],
    result: Option<DescId>,
) -> Called<'r> {
    let types: Vec<Ret> = types.iter().map(|t| Ret::Value(*t)).collect();
    let types = CallTypes::new(&types);
    let types = result.map_or(types, |ty| types.with_result(ty));
    task.with_cx(|cx| cx.call_native_with::<N>(args, types).unwrap())
}

/// Reads all of `s` in both ways, by turns.
async fn all<'r>(task: &Task<'r>, s: Owned<'r>) -> Vec<String> {
    let mut reader = Reader::open(s);
    let mut all = Vec::new();
    loop {
        let read = match all.len() % 2 {
            0 => next(task, &mut reader).await,
            _ => reader.read(task).await,
        };
        match read.unwrap() {
            Some(item) => all.push(value(&item)),
            None => return all,
        }
    }
}

/// Every function with every kind of items. What comes out is what went in, and
/// no count is lost on the way ([`World::turn`]).
#[test]
fn items_of_every_kind_come_through() {
    let (w, types) = world();
    let (note, names) = (types.note, types.names);
    for of in types.all.iter().copied() {
        let ty = of.item;
        let sends = w.code(move |task, given| {
            Box::pin(async move {
                let out = sink_of(&given);
                for n in 1..=5 {
                    let item = item(&task, note, ty, n);
                    let args = [CallArg::owned(&out), CallArg::value(&item)];
                    let sent = call::<natives::SendItem>(&task, &[ty], &args, None);
                    finish(&task, sent).await?;
                }
                Ok(())
            })
        });
        let same = w.program().function(|_, mut given, out| {
            out.put_value(given.args.remove(0)).unwrap();
            Status::Done
        });
        let named = w.program().function(|cx, given, out| {
            let name = value(&given.args[0]);
            let name = (name != "null").then(|| text(cx.task().unwrap(), &name));
            out.put_value(name.unwrap_or(Value::Null)).unwrap();
            Status::Done
        });
        let not_two = w.program().function(|_, given, out| {
            let keeps = !value(&given.args[0]).starts_with('2');
            out.put_value(Value::Scalar(Scalar::Bool(keeps))).unwrap();
            Status::Done
        });
        // As they are, and what `named` makes of a `null`.
        let shown = |n: i64| match (ty.nullable && n % 3 == 0, ty.desc == note) {
            (true, _) => "null".to_owned(),
            (false, true) => format!("{n}-{n}"),
            (false, false) => n.to_string(),
        };
        let what = of.name;
        let numbered = |ns: &[i64]| ns.iter().map(|n| shown(*n)).collect::<Vec<_>>();
        w.done(async |task| {
            let made = |called| made(called).unwrap();
            let stream = || {
                let block = w.closure(task, w.ids.block, sends, vec![]);
                let args = [CallArg::owned(&block)];
                made(call::<natives::Make>(task, &[ty], &args, Some(of.stream)))
            };
            let with = |s: &Owned<'_>| s.val().desc().name().to_owned();
            assert_eq!(with(&stream()), format!("a stream of {what}"));
            assert_eq!(all(task, stream()).await, numbered(&[1, 2, 3, 4, 5]));

            let function = |ty, f| w.closure(task, ty, f, vec![]);
            let (s, f) = (stream(), function(of.each, same));
            let args = [CallArg::owned(&s), CallArg::owned(&f)];
            let s = call::<natives::Map>(task, &[ty, ty], &args, Some(of.stream));
            assert_eq!(all(task, made(s)).await, numbered(&[1, 2, 3, 4, 5]));

            let (s, f) = (stream(), function(of.named, named));
            let args = [CallArg::owned(&s), CallArg::owned(&f)];
            let name = TyRef::nullable(DescId::STR);
            let s = call::<natives::Map>(task, &[ty, name], &args, Some(names));
            assert_eq!(all(task, made(s)).await, numbered(&[1, 2, 3, 4, 5]));

            let (s, f) = (stream(), function(of.test, not_two));
            let args = [CallArg::owned(&s), CallArg::owned(&f)];
            let s = call::<natives::Filter>(task, &[ty], &args, Some(of.stream));
            assert_eq!(all(task, made(s)).await, numbered(&[1, 3, 4, 5]));

            let (s, n) = (stream(), number(3));
            let args = [CallArg::owned(&s), CallArg::value(&n)];
            let s = call::<natives::Take>(task, &[ty], &args, Some(of.stream));
            assert_eq!(all(task, made(s)).await, numbered(&[1, 2, 3]));

            let (a, b) = (stream(), stream());
            let args = [CallArg::owned(&a), CallArg::owned(&b)];
            let s = call::<natives::Merge>(task, &[ty], &args, Some(of.stream));
            let mut merged = all(task, made(s)).await;
            merged.sort_unstable();
            let mut twice = numbered(&[1, 1, 2, 2, 3, 3, 4, 4, 5, 5]);
            twice.sort_unstable();
            assert_eq!(merged, twice);

            let s = stream();
            let args = [CallArg::owned(&s)];
            let list = call::<natives::Collect>(task, &[ty], &args, Some(of.list));
            let Value::Obj(list) = finish(task, list).await? else {
                panic!("`collect` gives a list");
            };
            assert_eq!(with(&list), format!("a list of {what}"));
            let elements = (0..).map_while(|i| list_get(list.val(), i).ok());
            let elements = elements.map(|item| match item {
                Item::Null => "null".to_owned(),
                Item::Scalar(Scalar::Int(n)) => n.to_string(),
                Item::Obj(o) => object(o),
                other => panic!("{other:?}"),
            });
            let elements: Vec<_> = elements.collect();
            assert_eq!(elements, numbered(&[1, 2, 3, 4, 5]));
            Ok(())
        });
    }
}

/// `s.filter(f)` if it `keeps` items, or `s.map(f)`.
fn through<'r>(
    w: &World,
    task: &Task<'r>,
    keeps: bool,
    s: &Owned<'r>,
    f: &Owned<'r>,
) -> Result<Owned<'r>, Failure<'r>> {
    let args = [CallArg::owned(s), CallArg::owned(f)];
    made(match keeps {
        false => op::<natives::Map>(task, &args, w.ids.ints),
        true => op::<natives::Filter>(task, &args, w.ids.ints),
    })
}

/// The function of a `map` or a `filter` has a stream of its own to read: all of
/// another, or the one that it is called for, which was passed on already.
#[test]
fn a_function_can_read_a_stream() {
    let (w, of) = World::with(|b, ids| {
        [("each over", DescId::INT), ("test over", DescId::BOOL)].map(|(name, result)| {
            let function = Kind::Function {
                params: Box::new([TyRef::of(DescId::INT)]),
                result: Ret::Value(TyRef::of(result)),
            };
            let function = b.add(name, function);
            let captures = Box::new([FieldDecl::new("s", TyRef::of(ids.ints))]);
            b.add(name, Kind::Closure { function, captures })
        })
    });
    let few = w.sends("few", [1, 2, 3]);
    // Counts what it reads, and yields that, or whether it is more than none.
    let counts = |keeps: bool| {
        w.program().function(move |cx, given, _| {
            let (task, s) = (cx.task().unwrap().clone(), given.captured(0));
            cx.wait(Box::pin(async move {
                let mut reader = Reader::open(s);
                let mut read = 0;
                loop {
                    match reader.read(&task).await {
                        Ok(Some(_)) => read += 1,
                        Ok(None) if keeps => {
                            return Completion::Ready(Value::Scalar(Scalar::Bool(read > 0)));
                        }
                        Ok(None) => return Completion::Ready(number(read)),
                        Err(failure) => return Completion::Failed(failure),
                    }
                }
            }))
        })
    };
    let functions = [counts(false), counts(true)];
    for keeps in [false, true] {
        let (ty, f) = (of[usize::from(keeps)], functions[usize::from(keeps)]);
        w.done(async |task| {
            // Another: the first call reads that, and the second finds nothing.
            let (s, other) = (w.stream(task, few), w.stream(task, few));
            let over = w.closure(task, ty, f, vec![other]);
            let first = if keeps { "1" } else { "3" };
            let read = read_all(task, through(&w, task, keeps, &s, &over)?).await;
            assert_eq!(read, [first, "internal"]);
            // The same.
            let s = w.stream(task, few);
            let over = w.closure(task, ty, f, vec![s.clone()]);
            let read = read_all(task, through(&w, task, keeps, &s, &over)?).await;
            assert_eq!(read, ["internal"]);
            Ok(())
        });
    }
}
