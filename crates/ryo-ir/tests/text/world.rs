//! The image that functions written as text are put into, and the way of a
//! text through the file.

#![allow(dead_code)]

use ryo_ir::image::{ConstValue, Constant, Image, ImageBuilder};
use ryo_ir::lir::abi::{NativeDecl, NativeParam, PlanSig, ResultShape, SlotType, ValueOf};
use ryo_ir::lir::func::{Function, Param, Signature};
use ryo_ir::lir::id::{FuncId, TypeId};
use ryo_ir::lir::ty::{FieldDecl, Kind, TyRef};
use ryo_ir::text::{self, ParseError};

/// What every text can call. The functions of a text begin with `f5`.
///
/// Types: t13 `[str]`, t14 `Pair` with the fields `name`, `count` and
/// `note?`, t15 `map<str, str>`, t16 `fn(str): int`, t17 an environment of
/// it, t18 `[int]`. Constants: k0 a `str`, k1 an `int`. And one of each other
/// table: a native that measures a `str`, a `let`, a context, a pattern and a
/// plan.
pub const HELPERS: &str = r#"
fn f0 "read" function src0:1:0 direct (t4 borrow) -> (t1)
  r0: ref t4
  r1: t1
b0:
  r1 = len r0
  return (r1)

fn f1 "take" function src0:2:0 direct (t4 move) -> ()
  r0: own t4
b0:
  release r0
  return ()

fn f2 "make" function src0:3:0 direct () -> (t4)
  r0: ref t4
  r1: own t4
b0:
  r0 = const k0
  r1 = retain r0
  return (r1)

fn f3 "wait" function src0:4:0 suspending () -> ()
b0:
  return ()

fn f4 "two" function src0:5:0 direct (t4 move, t4 move) -> ()
  r0: own t4
  r1: own t4
b0:
  release r0
  release r1
  return ()
"#;

/// A function `f5` with the signature of those in `shapes.rs`, for an image in
/// which they can be read.
pub const NOTHING: &str = r#"
fn f5 "it" function src0:9:0 suspending (t4 borrow, t1 borrow, t0 borrow, t13 move) -> (t1)
  r0: ref t4
  r1: t1
  r2: t0
  r3: own t13
b0:
  release r3
  return (r1)
"#;

/// A builder with the tables, in which the functions of these texts are
/// declared, by their first lines.
pub fn world(texts: &[&str]) -> ImageBuilder {
    let mut b = ImageBuilder::new([7; 32]);
    b.add_file("src/world.ryo");
    let [int, str] = [TypeId::INT, TypeId::STR].map(TyRef::of);
    b.add_type("[str]", Kind::List { elem: str });
    let fields = [
        FieldDecl::new("name", TypeId::STR),
        FieldDecl::new("count", TypeId::INT),
        FieldDecl::optional("note", TypeId::STR),
    ];
    b.add_type(
        "Pair",
        Kind::Record {
            fields: fields.into(),
            row_of: None,
        },
    );
    b.add_type(
        "map<str, str>",
        Kind::Map {
            key: str,
            value: str,
        },
    );
    let function = Kind::Function {
        params: [str].into(),
        result: ryo_ir::lir::ty::Ret::Value(int),
    };
    let function = b.add_type("fn(str): int", function);
    let captures = [FieldDecl::new("a", TypeId::STR)];
    b.add_type(
        "fn(str): int at 1:1",
        Kind::Closure {
            function,
            captures: captures.into(),
        },
    );
    b.add_type("[int]", Kind::List { elem: int });
    b.add_constant(Constant::new(TypeId::STR, ConstValue::Str("seven".into())));
    b.add_constant(Constant::new(TypeId::INT, ConstValue::Int(7)));
    b.add_native(NativeDecl {
        symbol: "std_text_width".into(),
        params: [NativeParam::ordinary(ValueOf::fixed(TypeId::STR))].into(),
        result: ResultShape::Value(SlotType::Fixed(int)),
        waits: false,
    });
    b.add_let("greeting", str, FuncId(2));
    b.add_context("req", str, None);
    b.add_pattern("[a-z]+");
    let plan = PlanSig {
        params: [int].into(),
        results: [str].into(),
        waits: false,
    };
    b.add_plan(plan, 3, b"bytes of a plan");
    for text in texts {
        for (i, line) in text.lines().filter(|l| l.starts_with("fn ")).enumerate() {
            let id = b.declare(signature(line));
            assert!(i > 0 || line.starts_with(&format!("fn {id} ")), "{line}");
        }
    }
    b
}

/// The signature in a first line, which a test needs before there is a
/// builder to parse it with.
fn signature(line: &str) -> Signature {
    let types = |list: &str| -> Vec<(TyRef, bool)> {
        let one = |p: &str| {
            let mut words = p.split_whitespace();
            let ty = words.next().expect("a type").trim_start_matches('t');
            let ty = TyRef {
                ty: TypeId(ty.trim_end_matches('?').parse().expect("its number")),
                nullable: ty.ends_with('?'),
            };
            (ty, words.next() == Some("move"))
        };
        let list = list.trim().trim_start_matches('(').trim_end_matches(')');
        let parts = list.split(',').filter(|p| !p.trim().is_empty());
        parts.map(one).collect()
    };
    let line = line.split(';').next().expect("a line");
    let (head, results) = line.split_once("->").expect("results");
    let (head, params) = head.rsplit_once('(').expect("parameters");
    let params = types(params).into_iter().map(|(ty, moved)| {
        if moved {
            Param::moved(ty)
        } else {
            Param::borrowed(ty)
        }
    });
    let results = types(results).into_iter().map(|(ty, _)| ty);
    let (params, results): (Vec<Param>, Vec<TyRef>) = (params.collect(), results.collect());
    match head.split_whitespace().last() {
        Some("suspending") => Signature::suspending(params, results),
        _ => Signature::direct(params, results),
    }
}

type Parser = fn(&str, &ImageBuilder) -> Result<Vec<(FuncId, Function)>, ParseError>;

/// The image of the helpers and of a text, which has gone through a file.
fn image_by(parser: Parser, text: &str) -> Result<Image, ParseError> {
    let mut b = world(&[HELPERS, text]);
    for (id, f) in text::parse(HELPERS, &b).expect("the helpers") {
        b.define(id, f);
    }
    for (id, f) in parser(text, &b)? {
        b.define(id, f);
    }
    let image = b.finish().unwrap_or_else(|e| panic!("{e}\n{text}"));
    let read = Image::read(&image.to_bytes()).unwrap_or_else(|e| panic!("{e}\n{text}"));
    assert_eq!(read.functions(), image.functions());
    Ok(read)
}

/// By [`text::parse`].
pub fn image(text: &str) -> Image {
    image_by(text::parse, text).unwrap_or_else(|e| panic!("{e}\n{text}"))
}

/// By [`text::assemble`].
pub fn assembled(text: &str) -> Image {
    image_by(text::assemble, text).unwrap_or_else(|e| panic!("{e}\n{text}"))
}

/// All functions of an image as text.
pub fn print(image: &Image) -> String {
    let mut out = String::new();
    text::print(&mut out, image).expect("a string takes everything");
    out
}

/// Prints an image, reads the text and prints again: the text and the
/// functions are the same.
pub fn there_and_back(image: &Image) -> String {
    let text = print(image);
    let functions = text::parse(&text, image).unwrap_or_else(|e| panic!("{e}\n{text}"));
    assert_eq!(functions.len(), image.functions().len());
    let mut again = image.clone().into_builder();
    for (i, (id, f)) in functions.into_iter().enumerate() {
        assert_eq!(id, FuncId(i as u32));
        assert_eq!(&f, &image.functions()[i]);
        again.define(id, f);
    }
    let again = again.finish().expect("the same image");
    assert!(print(&again) == text, "{text}");
    text
}

/// The text of functions without their maps, as [`text::assemble`] asks for.
/// Nothing else in the text may look like one.
pub fn without_maps(text: &str) -> String {
    let mut out = String::new();
    for line in text.lines() {
        // A name can hold anything, and the first line has no map.
        let maps = [" keeps (", " owned (", " live ("];
        let start = maps.iter().filter_map(|m| line.find(m)).min();
        let start = start.filter(|_| !line.starts_with("fn "));
        out += &line[..start.unwrap_or(line.len())];
        out.push('\n');
    }
    out
}
