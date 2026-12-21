//! Fixtures shared by the T-RT-02 tests: one descriptor table, values
//! built through the safe constructors, and readers that turn values back
//! into plain Rust data to compare.

// Compiled into each `rt02_*` test binary, and each uses only some of the
// fixtures.
#![allow(dead_code)]

use ryo_rt::abi::{Item, NativeCx, NewObj, Owned, Val};
use ryo_rt::desc::{DescBuilder, DescId, DescTable, FieldDecl, Kind, TyRef};
use ryo_rt::layout::Scalar;

/// The ids of the test table.
#[derive(Clone, Copy, Debug)]
pub struct Ids {
    /// `[int]`
    pub ints: DescId,
    /// `[int?]`: a list with a validity bitmap.
    pub nints: DescId,
    /// `[bool]`: one byte per element.
    pub bools: DescId,
    /// `[str]`
    pub strs: DescId,
    /// `[str?]`
    pub nstrs: DescId,
    /// `Line { sku: str, qty: int }`
    pub line: DescId,
    /// `[Line]`
    pub lines: DescId,
    /// `Cart { id: int, lines: [Line], note?: str, tag: str?, rating?: int? }`
    pub cart: DescId,
    /// `Node { v: int, next: Node? }`
    pub node: DescId,
    /// `Pair { a: str, b: str }`
    pub pair: DescId,
    /// `stream<str>`: a handle.
    pub stream: DescId,
    /// `[stream<str>]`
    pub streams: DescId,
    /// `Box { s: stream<str> }`: a record holding a handle.
    pub holder: DescId,
}

/// Field indexes of `Cart`.
pub mod cart {
    pub const ID: usize = 0;
    pub const LINES: usize = 1;
    pub const NOTE: usize = 2;
    pub const TAG: usize = 3;
    pub const RATING: usize = 4;
}

/// Field indexes of `Line`.
pub mod line {
    pub const SKU: usize = 0;
    pub const QTY: usize = 1;
}

fn list(elem: TyRef) -> Kind {
    Kind::List { elem }
}

fn record(fields: Vec<FieldDecl>) -> Kind {
    Kind::Record {
        fields: fields.into(),
        row_of: None,
    }
}

/// The test table.
pub fn table() -> (DescTable, Ids) {
    let mut b = DescBuilder::new();
    let ints = b.add("[int]", list(TyRef::of(DescId::INT)));
    let nints = b.add("[int?]", list(TyRef::nullable(DescId::INT)));
    let bools = b.add("[bool]", list(TyRef::of(DescId::BOOL)));
    let strs = b.add("[str]", list(TyRef::of(DescId::STR)));
    let nstrs = b.add("[str?]", list(TyRef::nullable(DescId::STR)));
    let line = b.add(
        "Line",
        record(vec![
            FieldDecl::new("sku", TyRef::of(DescId::STR)),
            FieldDecl::new("qty", TyRef::of(DescId::INT)),
        ]),
    );
    let lines = b.add("[Line]", list(TyRef::of(line)));
    let cart = b.add(
        "Cart",
        record(vec![
            FieldDecl::new("id", TyRef::of(DescId::INT)),
            FieldDecl::new("lines", TyRef::of(lines)),
            FieldDecl::optional("note", TyRef::of(DescId::STR)),
            FieldDecl::new("tag", TyRef::nullable(DescId::STR)),
            FieldDecl::optional("rating", TyRef::nullable(DescId::INT)),
        ]),
    );
    let node = b.reserve("Node");
    b.define(
        node,
        record(vec![
            FieldDecl::new("v", TyRef::of(DescId::INT)),
            FieldDecl::new("next", TyRef::nullable(node)),
        ]),
    )
    .unwrap();
    let pair = b.add(
        "Pair",
        record(vec![
            FieldDecl::new("a", TyRef::of(DescId::STR)),
            FieldDecl::new("b", TyRef::of(DescId::STR)),
        ]),
    );
    let stream = b.add(
        "stream<str>",
        Kind::Stream {
            item: TyRef::of(DescId::STR),
        },
    );
    let streams = b.add("[stream<str>]", list(TyRef::of(stream)));
    let holder = b.add(
        "Holder",
        record(vec![FieldDecl::new("s", TyRef::of(stream))]),
    );
    let ids = Ids {
        ints,
        nints,
        bools,
        strs,
        nstrs,
        line,
        lines,
        cart,
        node,
        pair,
        stream,
        streams,
        holder,
    };
    (b.build().unwrap(), ids)
}

/// A `str`.
pub fn s<'r>(cx: &mut NativeCx<'_, 'r>, text: &str) -> Owned<'r> {
    let desc = &cx.descs()[DescId::STR];
    NewObj::byte_string(cx, desc, text.as_bytes()).unwrap()
}

/// A list of `int` of type `ty` (`[int]`), with no spare capacity.
pub fn ints<'r>(cx: &mut NativeCx<'_, 'r>, ty: DescId, xs: &[i64]) -> Owned<'r> {
    let desc = &cx.descs()[ty];
    let mut l = NewObj::list(cx, desc, xs.len()).unwrap();
    for &x in xs {
        l.push_scalar(Scalar::Int(x)).unwrap();
    }
    l.finish().unwrap()
}

/// A list of `int?` of type `ty` (`[int?]`).
pub fn nints<'r>(cx: &mut NativeCx<'_, 'r>, ty: DescId, xs: &[Option<i64>]) -> Owned<'r> {
    let desc = &cx.descs()[ty];
    let mut l = NewObj::list(cx, desc, xs.len()).unwrap();
    for &x in xs {
        match x {
            Some(x) => l.push_scalar(Scalar::Int(x)).unwrap(),
            None => l.push_null().unwrap(),
        }
    }
    l.finish().unwrap()
}

/// A list of `str` of type `ty` (`[str]` or `[str?]`).
pub fn strs<'r>(cx: &mut NativeCx<'_, 'r>, ty: DescId, xs: &[Option<&str>]) -> Owned<'r> {
    let mut items = Vec::new();
    for x in xs {
        items.push(x.map(|t| s(cx, t)));
    }
    let desc = &cx.descs()[ty];
    let mut l = NewObj::list(cx, desc, xs.len()).unwrap();
    for x in items {
        match x {
            Some(o) => l.push(o).unwrap(),
            None => l.push_null().unwrap(),
        }
    }
    l.finish().unwrap()
}

/// A `Line`.
pub fn line<'r>(cx: &mut NativeCx<'_, 'r>, ids: &Ids, sku: &str, qty: i64) -> Owned<'r> {
    let sku = s(cx, sku);
    let desc = &cx.descs()[ids.line];
    let mut r = NewObj::fields(cx, desc).unwrap();
    r.set(line::SKU, sku).unwrap();
    r.set_scalar(line::QTY, Scalar::Int(qty)).unwrap();
    r.finish().unwrap()
}

/// A list of `Line`s.
pub fn lines<'r>(cx: &mut NativeCx<'_, 'r>, ids: &Ids, xs: Vec<Owned<'r>>) -> Owned<'r> {
    let desc = &cx.descs()[ids.lines];
    let mut l = NewObj::list(cx, desc, xs.len()).unwrap();
    for x in xs {
        l.push(x).unwrap();
    }
    l.finish().unwrap()
}

/// A `Cart` with no note, a null tag and no rating.
pub fn cart<'r>(cx: &mut NativeCx<'_, 'r>, ids: &Ids, id: i64, lines: Owned<'r>) -> Owned<'r> {
    let desc = &cx.descs()[ids.cart];
    let mut r = NewObj::fields(cx, desc).unwrap();
    r.set_scalar(cart::ID, Scalar::Int(id)).unwrap();
    r.set(cart::LINES, lines).unwrap();
    r.set_null(cart::TAG).unwrap();
    r.finish().unwrap()
}

/// A `Pair`.
pub fn pair<'r>(cx: &mut NativeCx<'_, 'r>, ids: &Ids, a: Owned<'r>, b: Owned<'r>) -> Owned<'r> {
    let desc = &cx.descs()[ids.pair];
    let mut r = NewObj::fields(cx, desc).unwrap();
    r.set(0, a).unwrap();
    r.set(1, b).unwrap();
    r.finish().unwrap()
}

/// A `Node` chain `v = 0, 1, …, n − 1`, the head holding 0.
pub fn chain<'r>(cx: &mut NativeCx<'_, 'r>, ids: &Ids, n: usize) -> Option<Owned<'r>> {
    let desc = &cx.descs()[ids.node];
    let mut next: Option<Owned<'r>> = None;
    for v in (0..n).rev() {
        let mut r = NewObj::fields(cx, desc).unwrap();
        r.set_scalar(0, Scalar::Int(v as i64)).unwrap();
        match next.take() {
            Some(o) => r.set(1, o).unwrap(),
            None => r.set_null(1).unwrap(),
        }
        next = Some(r.finish().unwrap());
    }
    next
}

/// The elements of an `[int]`.
pub fn read_ints(v: Val<'_>) -> Vec<i64> {
    (0..v.list_len().unwrap())
        .map(|i| match v.list_get(i).unwrap() {
            Item::Scalar(Scalar::Int(x)) => x,
            other => panic!("not an int: {other:?}"),
        })
        .collect()
}

/// The elements of an `[int?]`.
pub fn read_nints(v: Val<'_>) -> Vec<Option<i64>> {
    (0..v.list_len().unwrap())
        .map(|i| match v.list_get(i).unwrap() {
            Item::Scalar(Scalar::Int(x)) => Some(x),
            Item::Null => None,
            other => panic!("not an int?: {other:?}"),
        })
        .collect()
}

/// The elements of an `[str]` or `[str?]`.
pub fn read_strs(v: Val<'_>) -> Vec<Option<String>> {
    (0..v.list_len().unwrap())
        .map(|i| match v.list_get(i).unwrap() {
            Item::Obj(o) => Some(o.str().unwrap().to_owned()),
            Item::Null => None,
            other => panic!("not a str: {other:?}"),
        })
        .collect()
}

/// The `(sku, qty)` of each line of a `[Line]`.
pub fn read_lines(v: Val<'_>) -> Vec<(String, i64)> {
    (0..v.list_len().unwrap())
        .map(|i| {
            let l = v.list_get(i).unwrap().as_obj().unwrap();
            let sku = l.field(line::SKU).unwrap().as_obj().unwrap().str().unwrap();
            let Item::Scalar(Scalar::Int(q)) = l.field(line::QTY).unwrap() else {
                panic!("qty")
            };
            (sku.to_owned(), q)
        })
        .collect()
}

/// Some owned strings, from string literals.
pub fn texts(xs: &[&str]) -> Vec<Option<String>> {
    xs.iter().map(|t| Some((*t).to_owned())).collect()
}
