//! A small image that has something in every section, for `image_format.rs`
//! and `image_damage.rs`. It has no tests of its own.
#![allow(dead_code)]

use ryo_ir::image::{ConstValue, Constant, Image, ImageBuilder, MAGIC, Section, VERSION};
use ryo_ir::lir::abi::{
    CallTypes, NativeDecl, NativeParam, PlanSig, ResultShape, TypeArg, ValueOf,
};
use ryo_ir::lir::builder::FuncBuilder;
use ryo_ir::lir::func::{FuncKind, HandlerKind, Param, Pos, Signature};
use ryo_ir::lir::id::{FieldId, FuncId, PlanId, SourceId, TypeId};
use ryo_ir::lir::inst::Inst;
use ryo_ir::lir::operand::{CheckMode, FieldInit, TextPart};
use ryo_ir::lir::reg::{RegType, Use};
use ryo_ir::lir::rules::Env;
use ryo_ir::lir::ty::{Direction, FieldDecl, Format, IdKey, Kind, OpaqueClass, Ret, TyRef};
use ryo_ir::lir::wire::List;
use sha2::{Digest, Sha256};

/// Where the hash stands in the header, and where it ends.
pub const HASH: std::ops::Range<usize> = 44..76;

/// Puts the hash of the bytes into them.
pub fn correct(bytes: &mut [u8]) {
    let mut h = Sha256::new();
    h.update(&bytes[..HASH.start]);
    h.update(&bytes[HASH.end..]);
    let hash = h.finalize();
    bytes[HASH].copy_from_slice(&hash);
}

/// A file taken apart: the sections with their numbers.
#[derive(Debug)]
pub struct Taken {
    pub library: [u8; 32],
    pub sections: Vec<(u32, Vec<u8>)>,
    /// What stands after the last section.
    pub rest: Vec<u8>,
}

impl Taken {
    pub fn of(bytes: &[u8]) -> Taken {
        let word = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        assert_eq!(bytes[..8], MAGIC);
        assert_eq!(word(8), VERSION);
        let n = word(76) as usize;
        let mut from = 80 + 12 * n;
        let sections = (0..n).map(|i| {
            let at = 80 + 12 * i;
            let len = u64::from_le_bytes(bytes[at + 4..at + 12].try_into().unwrap()) as usize;
            from += len;
            (word(at), bytes[from - len..from].to_vec())
        });
        Taken {
            library: bytes[12..44].try_into().unwrap(),
            sections: sections.collect(),
            rest: Vec::new(),
        }
    }

    pub fn section(&mut self, s: Section) -> &mut Vec<u8> {
        let found = self.sections.iter_mut().find(|(n, _)| *n == s as u32);
        &mut found.unwrap().1
    }

    /// Where a section begins in the file.
    pub fn start(&self, s: Section) -> usize {
        let before = self.sections.iter().take_while(|(n, _)| *n != s as u32);
        80 + 12 * self.sections.len() + before.map(|(_, b)| b.len()).sum::<usize>()
    }

    /// The file, with a hash that fits.
    pub fn bytes(&self) -> Vec<u8> {
        let mut out = MAGIC.to_vec();
        out.extend(VERSION.to_le_bytes());
        out.extend(self.library);
        out.extend([0; 32]);
        out.extend((self.sections.len() as u32).to_le_bytes());
        for (n, b) in &self.sections {
            out.extend(n.to_le_bytes());
            out.extend((b.len() as u64).to_le_bytes());
        }
        self.sections.iter().for_each(|(_, b)| out.extend(b));
        out.extend(&self.rest);
        correct(&mut out);
        out
    }
}

/// The image.
pub fn small() -> Image {
    let (int, str) = (TyRef::of(TypeId::INT), TyRef::of(TypeId::STR));
    let mut b = ImageBuilder::new([9; 32]);
    let main = b.add_file("a.ryo");
    let other = b.add_file("b.ryo");

    let strs = b.add_type("[str]", Kind::List { elem: str });
    let map = Kind::Map {
        key: str,
        value: int,
    };
    let counts = b.add_type("map<str, int>", map);
    let fields = [FieldDecl::new("n", int), FieldDecl::optional("s", str)];
    let row = b.add_type(
        "Row",
        Kind::Record {
            fields: fields.into(),
            row_of: Some("rows".into()),
        },
    );
    let color = Kind::PlainEnum {
        cases: ["red".into(), "blue".into()].into(),
    };
    let color = b.add_type("Color", color);
    let shape = b.reserve_type();
    let dot = b.add_type(
        "dot",
        Kind::Case {
            parent: shape,
            index: 0,
            fields: [FieldDecl::new("x", int)].into(),
        },
    );
    let cases = [dot].into();
    b.define_type(shape, "Shape", Kind::Enum { cases });
    b.add_type(
        "Bad",
        Kind::Error {
            status: 404,
            fields: [].into(),
            default_message: "bad".into(),
        },
    );
    let takes_none = b.add_type(
        "fn(): int",
        Kind::Function {
            params: [].into(),
            result: Ret::Value(int),
        },
    );
    let env = b.add_type(
        "fn(): int at 3:1",
        Kind::Closure {
            function: takes_none,
            captures: [].into(),
        },
    );
    let generated = b.add_type(
        "id<rows>",
        Kind::Id {
            table: "rows".into(),
            key: IdKey::Generated,
        },
    );
    b.add_type(
        "id<notes>",
        Kind::Id {
            table: "notes".into(),
            key: IdKey::Declared(TypeId::INT),
        },
    );
    b.add_type("query<Row>", Kind::Query { row: row.into() });
    b.add_type("stream<str>", Kind::Stream { item: str });
    let class = OpaqueClass::Data {
        encodable: false,
        constant_time: true,
    };
    let token = b.add_type("token", Kind::Opaque { class });
    let class = OpaqueClass::Function;
    let pattern = b.add_type("pattern", Kind::Opaque { class });
    b.set_codec(row, Format::Json, Direction::Encode, PlanId(0));
    b.set_codec(TypeId::STR, Format::Json, Direction::Decode, PlanId(1));

    let first = |s: &mut ImageBuilder, ty: TyRef, v| s.add_constant(Constant::new(ty, v));
    let text = first(&mut b, str, ConstValue::Str("hé".into()));
    let one = first(&mut b, int, ConstValue::Int(-1));
    let half = ConstValue::Decimal(500_000_000_000_000_000);
    let wide = ConstValue::Decimal(1 << 80);
    let constants = [
        (TypeId::BOOL, ConstValue::Bool(true)),
        (TypeId::DECIMAL, half),
        (TypeId::DECIMAL, wide),
        (TypeId::FLOAT, ConstValue::Float(0.5f64.to_bits())),
        (TypeId::TIME, ConstValue::Time(3)),
        (TypeId::DATE, ConstValue::Date(4)),
        (TypeId::DURATION, ConstValue::Duration(5)),
        (generated, ConstValue::Uuid(6)),
        (color, ConstValue::Case(1)),
        (TypeId::BYTES, ConstValue::Bytes([1, 2].into())),
        (strs, ConstValue::List([text].into())),
        (counts, ConstValue::Map([(text, one)].into())),
        (row, ConstValue::Object([Some(one), None].into())),
        (env, ConstValue::Function(FuncId(1))),
        (token, ConstValue::FromText("t".into())),
        (pattern, ConstValue::FromNumber(0)),
    ];
    for (ty, v) in constants {
        first(&mut b, ty.into(), v);
    }
    first(&mut b, TyRef::nullable(TypeId::INT), ConstValue::Null);

    let work = b.declare(Signature::suspending(
        [Param::borrowed(int), Param::moved(strs)],
        [str],
    ));
    let value = b.declare(Signature::direct([Param::borrowed(env)], [int]));
    let init = b.declare(Signature::direct([], [str]));
    let arg = ValueOf::Arg(TypeArg::new(0));
    let push = b.add_native(NativeDecl {
        symbol: "push".into(),
        params: [NativeParam::RECEIVER, NativeParam::ordinary(arg)].into(),
        result: ResultShape::Receiver,
        waits: false,
    });
    b.add_let("greeting", str, init);
    b.add_context("req", row.into(), None);
    let who = b.add_context("who", str, Some(init));
    b.add_pattern("a+");
    let sig = PlanSig {
        params: [int].into(),
        results: [row.into()].into(),
        waits: true,
    };
    let plan = b.add_plan(sig, 2, b"plan");
    b.add_plan(PlanSig::default(), 0, b"");
    for (s, bytes) in [
        (Section::Surface, "routes"),
        (Section::Tables, "t"),
        (Section::Sql, "select"),
        (Section::Assets, "logo"),
    ] {
        b.set_bytes(s, bytes);
    }

    let at = |file: SourceId, line, column| Pos::new(file, line, column);
    // One that has a loop, a handler, an inlined call, waits and moves.
    let sig = Env::signature(&b, work).unwrap().clone();
    let mut f = FuncBuilder::new(&b, "work", FuncKind::Entry, at(main, 2, 4), sig);
    let (n, list) = (f.param(0), f.param(1));
    let (longer, s) = (f.owned(strs), f.owned(str));
    let (word, found) = (f.borrowed(str, longer), f.owned(row));
    let (index, failure) = (f.plain(int), f.owned(RegType::Failure));
    let (head, body, done, entry) = (f.block(), f.block(), f.block(), f.block());
    let h = f.handler(HandlerKind::Catch { faults: true }, entry, failure, None);
    f.at(at(main, 3, 5));
    f.push(Inst::TextBuild {
        dst: s,
        parts: List::of(&[
            TextPart::Const(text),
            TextPart::Value {
                reg: n,
                places: None,
            },
        ]),
    });
    f.push(Inst::CallNative {
        results: List::of(&[longer]),
        native: push,
        types: CallTypes::updating(strs, Ret::Void).with_args(&[Ret::Value(str)]),
        args: List::of(&[Use::take(list), Use::read(s)]),
    });
    f.push(Inst::Copy { dst: index, src: n });
    f.push(Inst::Jump { to: head });
    f.start(head);
    f.push(Inst::ListNext {
        item: word,
        list: longer,
        at: index,
        body,
        done,
    });
    f.start(body);
    f.at(at(main, 4, 5));
    f.push(Inst::SignalCheck {
        mode: CheckMode::Deliver,
    });
    let call = f.inline(value, at(main, 5, 9));
    f.at(Pos {
        inlined: Some(call),
        ..at(other, 1, 1)
    });
    f.protect(Some(h));
    f.push(Inst::RunPlanWait {
        results: List::of(&[found]),
        plan,
        args: List::of(&[n]),
    });
    f.protect(None);
    f.push(Inst::Release { value: found });
    f.push(Inst::Jump { to: head });
    f.start(done);
    f.push(Inst::Release { value: longer });
    f.push(Inst::Return {
        values: List::of(&[s]),
    });
    f.start(entry);
    f.push(Inst::Release { value: failure });
    f.at(at(main, 6, 0));
    f.push(Inst::ContextGet {
        dst: s,
        context: who,
    });
    f.push(Inst::Jump { to: done });
    let f = f.finish(&b).unwrap_or_else(|e| panic!("{e}"));
    b.define(work, f);

    let sig = Env::signature(&b, value).unwrap().clone();
    let mut f = FuncBuilder::new(&b, "value", FuncKind::Added, at(other, 0, 0), sig);
    let n = f.plain(int);
    f.push(Inst::Const { dst: n, value: one });
    f.push(Inst::Return {
        values: List::of(&[n]),
    });
    let f = f.finish(&b).unwrap_or_else(|e| panic!("{e}"));
    b.define(value, f);

    let sig = Env::signature(&b, init).unwrap().clone();
    let mut f = FuncBuilder::new(&b, "greeting", FuncKind::Let, at(main, 0, 0), sig);
    let (r, n) = (f.owned(row), f.plain(int));
    let (part, s) = (f.borrowed(TyRef::nullable(TypeId::STR), r), f.owned(str));
    f.push(Inst::Const { dst: n, value: one });
    f.push(Inst::NewObject {
        dst: r,
        ty: row,
        fields: List::of(&[FieldInit::Value(n), FieldInit::Absent]),
    });
    f.push(Inst::FieldGet {
        dst: part,
        object: r,
        field: FieldId(1),
    });
    let given = f.borrowed(str, r);
    f.push(Inst::FromNullable {
        dst: given,
        src: Use::read(part),
    });
    f.push(Inst::Retain { dst: s, src: given });
    f.push(Inst::Release { value: r });
    f.push(Inst::Return {
        values: List::of(&[s]),
    });
    let f = f.finish(&b).unwrap_or_else(|e| panic!("{e}"));
    b.define(init, f);
    b.finish().unwrap_or_else(|e| panic!("{e}"))
}
