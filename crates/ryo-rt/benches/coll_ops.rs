//! The Bench line of T-RT-07, with criterion: looking a 16-byte `str` key up
//! in a map (at most 40 ns at 1,000 entries), and pushing to a list held once
//! (at most 10 ns, amortised). Beside them: building maps of 10,000 to
//! 1,000,000 entries in random key order, which must grow as n log n does,
//! iterating 1,000 entries, a sub-list of 100, sorting 100,000 elements, and
//! the other changes.
//!
//! The keys of a lookup are asked for in random order, each a string of its
//! own and not the one in the map. They come in two forms: `random` keys
//! differ in their first bytes, `prefix` keys only in their last eight, as
//! the numbered keys of a cache do.
//!
//! The bytes that small maps take are printed first.
//!
//! Run it with `cargo bench -p ryo-rt --bench coll_ops`.

use std::hint::black_box;
use std::time::{Duration, Instant};

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use ryo_rt::abi::{Item, NativeCx, NewObj, Owned, Value};
use ryo_rt::cmp::MapCursor;
use ryo_rt::coll::testing::map_block;
use ryo_rt::coll::{
    AscendingBuilder, ListMut, MAP_HOOKS, MapBuilder, MapIter, MapMut, MapRef, RangeEnd,
    list_slice, list_with_capacity,
};
use ryo_rt::desc::{DescBuilder, DescId, DescTable, Kind, TyRef, TypeDesc};
use ryo_rt::layout::Scalar;
use ryo_rt::rc::make_unique;
use ryo_rt::region::{Region, RegionHost};

/// The types measured.
struct Types {
    descs: DescTable,
    str_int: DescId,
    str_str: DescId,
    int_int: DescId,
    ints: DescId,
    maybe_ints: DescId,
    strs: DescId,
}

fn types() -> Types {
    let mut b = DescBuilder::new();
    let (int, str) = (TyRef::of(DescId::INT), TyRef::of(DescId::STR));
    let mut map = |name: &str, key, value| {
        let id = b.add(name, Kind::Map { key, value });
        b.set_hooks(id, &MAP_HOOKS).expect("a map");
        id
    };
    let str_int = map("map<str, int>", str, int);
    let str_str = map("map<str, str>", str, str);
    let int_int = map("map<int, int>", int, int);
    let mut list = |name: &str, elem| b.add(name, Kind::List { elem });
    Types {
        ints: list("[int]", int),
        maybe_ints: list("[int?]", TyRef::nullable(DescId::INT)),
        strs: list("[str]", str),
        str_int,
        str_str,
        int_int,
        descs: b.build().expect("a table"),
    }
}

/// Numbers that look random and are the same in every run (splitmix64).
struct Numbers(u64);

impl Numbers {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            items.swap(i, (self.next() % (i as u64 + 1)) as usize);
        }
    }
}

/// The text of key `i`, 16 bytes.
fn key_text(form: &str, i: usize) -> String {
    match form {
        "random" => format!("{:016x}", Numbers(i as u64).next()),
        _ => format!("sessions{i:08}"),
    }
}

fn text<'r>(cx: &mut NativeCx<'_, 'r>, s: &str) -> Owned<'r> {
    let ty = &cx.descs()[DescId::STR];
    NewObj::byte_string(cx, ty, s.as_bytes()).expect("a str")
}

fn int<'r>(i: usize) -> Value<'r> {
    Value::Scalar(Scalar::Int(i as i64))
}

/// `n` keys in random order.
fn keys<'r>(cx: &mut NativeCx<'_, 'r>, form: &str, n: usize) -> Vec<Owned<'r>> {
    let mut keys: Vec<_> = (0..n).map(|i| text(cx, &key_text(form, i))).collect();
    Numbers(n as u64).shuffle(&mut keys);
    keys
}

fn str_int_map<'r>(cx: &mut NativeCx<'_, 'r>, ty: &TypeDesc, keys: &[Owned<'r>]) -> Owned<'r> {
    let mut b = MapBuilder::new(cx, ty).expect("a map type");
    for (i, k) in keys.iter().enumerate() {
        b.push(cx, Value::Obj(k.clone()), int(i)).expect("an entry");
    }
    b.finish()
}

fn small_maps(t: &Types) {
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    for ty in [t.str_str, t.str_int] {
        let ty = &t.descs[ty];
        print!("{}:", ty.name());
        for n in [0, 1, 4, 16] {
            let mut b = MapBuilder::with_capacity(&mut cx, ty, n).expect("a map type");
            for k in keys(&mut cx, "random", n) {
                let v = if ty.id() == t.str_int {
                    int(n)
                } else {
                    Value::Obj(k.clone())
                };
                b.push(&mut cx, Value::Obj(k), v).expect("an entry");
            }
            let m = b.finish();
            let block = map_block(m.val()).expect("a map");
            print!(" {} bytes with {n} entries;", block.bytes);
        }
        println!();
    }
}

fn lookup(c: &mut Criterion, t: &Types) {
    let mut g = c.benchmark_group("map lookup, 16-byte str");
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    for form in ["random", "prefix"] {
        for n in [10, 16, 32, 33, 1_000, 100_000, 1_000_000] {
            let held = keys(&mut cx, form, n);
            let m = str_int_map(&mut cx, &t.descs[t.str_int], &held);
            drop(held);
            // Strings of their own, allocated in the order they are asked
            // for: what is measured is the map's memory, not theirs.
            let mut order: Vec<_> = (0..n).collect();
            Numbers(7).shuffle(&mut order);
            order.truncate(1 << 16);
            let asked: Vec<_> = order
                .iter()
                .map(|&i| text(&mut cx, &key_text(form, i)))
                .collect();
            let mut at = 0;
            g.bench_function(BenchmarkId::new(form, n), |b| {
                b.iter(|| {
                    let k = &asked[at];
                    at = if at + 1 == asked.len() { 0 } else { at + 1 };
                    let m = MapRef::of(black_box(m.val())).expect("a map");
                    let v = m.get(Item::Obj(k.val())).expect("a str");
                    assert!(v.is_some());
                    v.is_none()
                });
            });
        }
    }
    g.finish();
}

fn push(c: &mut Criterion, t: &Types) {
    const N: usize = 10_000;
    let mut g = c.benchmark_group("list push, held once");
    g.throughput(Throughput::Elements(N as u64));
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    let word = text(&mut cx, "a word");
    let kinds: [(&str, DescId); 3] = [("int", t.ints), ("str", t.strs), ("int?", t.maybe_ints)];
    for (name, ty) in kinds {
        let ty = &t.descs[ty];
        g.bench_function(name, |b| {
            b.iter_custom(|rounds| {
                let mut spent = Duration::ZERO;
                for _ in 0..rounds {
                    let mut xs = list_with_capacity(&mut cx, ty, 0).expect("a list");
                    let mut m = ListMut::of(&cx, &mut xs).expect("a list");
                    // Each loop with values of its own kind, as a caller has
                    // them.
                    let start = Instant::now();
                    match name {
                        "int" => {
                            for i in 0..N {
                                m.push(&mut cx, int(i)).expect("an int");
                            }
                        }
                        "str" => {
                            for _ in 0..N {
                                m.push(&mut cx, Value::Obj(word.clone())).expect("a str");
                            }
                        }
                        _ => {
                            for i in 0..N {
                                let v = if i % 3 == 0 { Value::Null } else { int(i) };
                                m.push(&mut cx, v).expect("an int or null");
                            }
                        }
                    }
                    spent += start.elapsed();
                    black_box(&xs);
                }
                spent
            });
        });
    }
    g.finish();
}

fn build(c: &mut Criterion, t: &Types) {
    let mut g = c.benchmark_group("map building");
    g.sample_size(10);
    for n in [10_000, 100_000, 1_000_000] {
        g.throughput(Throughput::Elements(n as u64));
        let region = Region::new();
        let mut host = RegionHost::new(&region, &t.descs);
        let mut cx = host.cx();
        let strings = keys(&mut cx, "random", n);
        g.bench_function(BenchmarkId::new("str, random order", n), |b| {
            b.iter(|| str_int_map(&mut cx, &t.descs[t.str_int], &strings));
        });
        let mut order: Vec<_> = (0..n).collect();
        Numbers(3).shuffle(&mut order);
        g.bench_function(BenchmarkId::new("int, random order", n), |b| {
            b.iter(|| {
                let mut b = MapBuilder::new(&mut cx, &t.descs[t.int_int]).expect("a map type");
                for &i in &order {
                    b.push(&mut cx, int(i), int(i)).expect("an entry");
                }
                b.finish()
            });
        });
        g.bench_function(BenchmarkId::new("int, ascending", n), |b| {
            b.iter(|| {
                let mut b =
                    AscendingBuilder::new(&mut cx, &t.descs[t.int_int]).expect("a map type");
                for i in 0..n {
                    b.push(&mut cx, int(i), int(i)).expect("an entry");
                }
                b.finish()
            });
        });
    }
    g.finish();
}

fn change(c: &mut Criterion, t: &Types) {
    let mut g = c.benchmark_group("map held once, remove and add");
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    for n in [10, 1_000, 100_000] {
        let keys = keys(&mut cx, "random", n);
        let mut m = str_int_map(&mut cx, &t.descs[t.str_int], &keys);
        let mut at = 0;
        g.bench_function(BenchmarkId::from_parameter(n), |b| {
            b.iter(|| {
                let k = &keys[at];
                at = if at + 1 == keys.len() { 0 } else { at + 1 };
                let mut m = MapMut::of(&cx, &mut m).expect("a map");
                let v = m.remove(&mut cx, Item::Obj(k.val())).expect("a str");
                let v = v.expect("an entry");
                m.insert(&mut cx, Value::Obj(k.clone()), v)
                    .expect("an entry");
            });
        });
    }
    g.finish();
}

fn iterate(c: &mut Criterion, t: &Types) {
    const N: usize = 1_000;
    let mut g = c.benchmark_group("iterate 1,000 entries");
    g.throughput(Throughput::Elements(N as u64));
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    let keys = keys(&mut cx, "random", N);
    let m = str_int_map(&mut cx, &t.descs[t.str_int], &keys);
    let read = |k: Item<'_>, v: Item<'_>| match (k, v) {
        (Item::Obj(k), Item::Scalar(Scalar::Int(v))) => k.aux() as i64 + v,
        _ => unreachable!("a str and an int"),
    };
    g.bench_function("borrowed", |b| {
        b.iter(|| {
            let mut at = MapCursor::START;
            let m = MapRef::of(black_box(m.val())).expect("a map");
            let mut sum = 0;
            while let Some((k, v)) = m.entry(&mut at) {
                sum += read(k, v);
            }
            sum
        });
    });
    g.bench_function("owned, as a `for` does", |b| {
        b.iter(|| {
            let mut sum = 0;
            for (k, v) in MapIter::new(m.clone()).expect("a map") {
                match (k, v) {
                    (Value::Obj(k), Value::Scalar(Scalar::Int(v))) => {
                        sum += k.val().aux() as i64 + v;
                    }
                    _ => unreachable!("a str and an int"),
                }
            }
            sum
        });
    });
    g.finish();
}

fn slice(c: &mut Criterion, t: &Types) {
    let mut g = c.benchmark_group("sub-list of 100");
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    let word = text(&mut cx, "a word");
    for (name, ty) in [("int", t.ints), ("str", t.strs), ("int?", t.maybe_ints)] {
        let mut xs = list_with_capacity(&mut cx, &t.descs[ty], 1_000).expect("a list");
        let mut m = ListMut::of(&cx, &mut xs).expect("a list");
        for i in 0..1_000 {
            let v = match name {
                "str" => Value::Obj(word.clone()),
                "int?" if i % 3 == 0 => Value::Null,
                _ => int(i),
            };
            m.push(&mut cx, v).expect("an element");
        }
        g.bench_function(name, |b| {
            b.iter(|| {
                list_slice(&mut cx, black_box(&xs), 451, 551, RangeEnd::Excluded).expect("a list")
            });
        });
    }
    g.finish();
}

/// Elements in random order, in a list held once: numbers, and strings that
/// differ in their first eight bytes or only after them.
fn sort(c: &mut Criterion, t: &Types) {
    const N: usize = 100_000;
    let mut g = c.benchmark_group("sort 100,000 elements");
    g.sample_size(20);
    g.throughput(Throughput::Elements(N as u64));
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    for (name, ty) in [
        ("int", t.ints),
        ("int?", t.maybe_ints),
        ("str, random", t.strs),
        ("str, prefix", t.strs),
    ] {
        let mut xs = list_with_capacity(&mut cx, &t.descs[ty], N).expect("a list");
        let mut m = ListMut::of(&cx, &mut xs).expect("a list");
        if let Some((_, form)) = name.split_once(", ") {
            for k in keys(&mut cx, form, N) {
                m.push(&mut cx, Value::Obj(k)).expect("a str");
            }
        } else {
            let mut numbers = Numbers(5);
            for i in 0..N {
                let v = if ty == t.maybe_ints && i % 3 == 0 {
                    Value::Null
                } else {
                    Value::Scalar(Scalar::Int(numbers.next() as i64))
                };
                m.push(&mut cx, v).expect("an int or null");
            }
        }
        g.bench_function(name, |b| {
            b.iter_custom(|rounds| {
                let mut spent = Duration::ZERO;
                for _ in 0..rounds {
                    // `xs` keeps the list, so this is a copy of it.
                    let ys = make_unique(&mut cx, xs.clone()).expect("a list");
                    let mut ys = ys.into_owned();
                    let mut m = ListMut::of(&cx, &mut ys).expect("a list");
                    let start = Instant::now();
                    m.sort(&mut cx).expect("an ordered type");
                    spent += start.elapsed();
                    black_box(&ys);
                }
                spent
            });
        });
    }
    g.finish();
}

fn all(c: &mut Criterion) {
    let t = types();
    small_maps(&t);
    lookup(c, &t);
    push(c, &t);
    change(c, &t);
    iterate(c, &t);
    slice(c, &t);
    sort(c, &t);
    build(c, &t);
}

criterion_group! {
    name = benches;
    config = Criterion::default()
        .warm_up_time(Duration::from_millis(500))
        .measurement_time(Duration::from_secs(2));
    targets = all
}
criterion_main!(benches);
