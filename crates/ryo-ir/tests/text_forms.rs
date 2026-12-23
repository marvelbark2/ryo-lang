//! What is printed: every operation with every form of its operands, names
//! with anything in them, and the examples, whose text is in files.

#[path = "text/world.rs"]
mod world;

use ryo_ir::lir::abi::{CallTypes, FaultKind};
use ryo_ir::lir::examples;
use ryo_ir::lir::func::Function;
use ryo_ir::lir::id::{
    BlockId, ConstId, ContextId, FieldId, FuncId, LetId, NativeId, PatternId, PlanId, Reg, TypeId,
};
use ryo_ir::lir::inst::{Inst, Op};
use ryo_ir::lir::operand::{Branch, CheckMode, FieldInit, Operand, Pair, Step, TextPart};
use ryo_ir::lir::reg::Use;
use ryo_ir::lir::table::Access;
use ryo_ir::lir::ty::{Ret, TyRef};
use ryo_ir::lir::wire::{Bytes, List};
use ryo_ir::text;

// ---- every operation ----

const R1: Reg = Reg(1);
const R2: Reg = Reg(2);
const R3: Reg = Reg(3);

const fn used(moved: bool, reg: Reg) -> Use {
    Use { moved, reg }
}

const INT_OR_NULL: TyRef = TyRef {
    ty: TypeId::INT,
    nullable: true,
};

/// The forms of an operand of the case that `case` has, with the text that
/// the notes of the module give for each. Lists are empty in the first.
fn forms(case: Operand<'_>, name: &str) -> Vec<(Operand<'static>, String)> {
    fn list<T>(items: &'static [T]) -> List<'static, T>
    where
        List<'static, T>: Sized,
        T: ryo_ir::lir::wire::Wire<'static> + Copy,
    {
        List::of(items)
    }
    const USES: &[Use] = &[used(false, R1), used(true, R2)];
    const PARTS: &[TextPart] = &[
        TextPart::Const(ConstId(0)),
        TextPart::Value {
            reg: R1,
            places: None,
        },
        TextPart::Value {
            reg: R2,
            places: Some(3),
        },
    ];
    const FIELDS: &[FieldInit] = &[
        FieldInit::Value(R1),
        FieldInit::Absent,
        FieldInit::Of {
            record: R3,
            field: FieldId(2),
        },
    ];
    const PAIRS: &[Pair] = &[Pair { key: R1, value: R2 }, Pair { key: R3, value: R1 }];
    const BRANCHES: &[Branch] = &[
        Branch {
            body: R1,
            result: None,
        },
        Branch {
            body: R3,
            result: Some(R2),
        },
    ];
    const PATH: &[Step] = &[
        Step::Field(FieldId(0)),
        Step::Index {
            proved: false,
            at: R1,
        },
        Step::Index {
            proved: true,
            at: R2,
        },
        Step::Case(TypeId(4)),
        Step::Field(FieldId(2)),
        Step::Key(R3),
    ];
    const RETS: &[Ret] = &[Ret::Value(TyRef::of(TypeId::INT)), Ret::Value(INT_OR_NULL)];
    let types = |type_args: &'static [Ret], result, value| {
        Operand::Types(CallTypes {
            type_args: List::of(type_args),
            result,
            value,
        })
    };
    let forms: Vec<(Operand<'static>, &str)> = match case {
        Operand::Reg(_) => vec![(Operand::Reg(R3), "r3")],
        Operand::Use(_) => vec![
            (Operand::Use(used(false, R3)), "r3"),
            (Operand::Use(used(true, R3)), "move r3"),
        ],
        Operand::Regs(_) => vec![
            (Operand::Regs(list(&[])), "()"),
            (Operand::Regs(list(&[R1, R3])), "(r1, r3)"),
        ],
        Operand::Uses(_) => vec![
            (Operand::Uses(list(&[])), "()"),
            (Operand::Uses(list(USES)), "(r1, move r2)"),
        ],
        Operand::Parts(_) => vec![
            (Operand::Parts(list(&[])), "[]"),
            (Operand::Parts(list(PARTS)), "[k0, r1, r2:3]"),
        ],
        Operand::Fields(_) => vec![
            (Operand::Fields(list(&[])), "{}"),
            (Operand::Fields(list(FIELDS)), "{r1, absent, r3.2}"),
        ],
        Operand::Pairs(_) => vec![
            (Operand::Pairs(list(&[])), "{}"),
            (Operand::Pairs(list(PAIRS)), "{r1: r2, r3: r1}"),
        ],
        Operand::Path(_) => vec![
            (Operand::Path(list(&[])), "[]"),
            (
                Operand::Path(list(PATH)),
                ".0[r1][proved r2] as t4.2[key r3]",
            ),
        ],
        Operand::Branches(_) => vec![
            (Operand::Branches(list(&[])), "[]"),
            (Operand::Branches(list(BRANCHES)), "[r1, r2 = r3]"),
        ],
        Operand::Blocks(_) => vec![
            (Operand::Blocks(list(&[])), "[]"),
            (Operand::Blocks(list(&[BlockId(1), BlockId(2)])), "[b1, b2]"),
        ],
        Operand::Types(_) => vec![
            (types(&[], None, None), "<>"),
            (
                types(RETS, Some(TypeId(5)), Some(Ret::Void)),
                "<t1, t1? -> t5 & void>",
            ),
            (types(&[], Some(TypeId(5)), None), "< -> t5>"),
            (types(&[], None, Some(Ret::Never)), "< & never>"),
            (types(&[Ret::Void], None, None), "<void>"),
        ],
        Operand::Block(_) => vec![(Operand::Block(BlockId(1)), "b1")],
        Operand::Type(_) => vec![(Operand::Type(TypeId(13)), "t13")],
        Operand::Field(_) => vec![(Operand::Field(FieldId(2)), ".2")],
        Operand::Const(_) => vec![(Operand::Const(ConstId(1)), "k1")],
        Operand::Let(_) => vec![(Operand::Let(LetId(0)), "let0")],
        Operand::Context(_) => vec![(Operand::Context(ContextId(0)), "ctx0")],
        Operand::Func(_) => vec![(Operand::Func(FuncId(3)), "f3")],
        Operand::Native(_) => vec![(Operand::Native(NativeId(0)), "n0")],
        Operand::Pattern(_) => vec![(Operand::Pattern(PatternId(0)), "re0")],
        Operand::Plan(_) => vec![(Operand::Plan(PlanId(0)), "p0")],
        Operand::Fault(_) => {
            let all = FaultKind::ALL.into_iter();
            return all
                .map(|k| (Operand::Fault(k), k.name().to_string()))
                .collect();
        }
        Operand::Check(_) => vec![
            (Operand::Check(CheckMode::Deliver), "deliver"),
            (Operand::Check(CheckMode::Hold), "hold"),
        ],
        Operand::Flag(_) => {
            let form = |on| (Operand::Flag(on), format!("{name}={on}"));
            return [true, false].map(form).into();
        }
    };
    let forms = forms.into_iter();
    forms.map(|(o, text)| (o, text.to_string())).collect()
}

/// Every operation, with every form of each operand beside the first form of
/// the others and beside the last, in a direct function and in one that can
/// wait. The code asks for nothing that the verifier would take: only the
/// form is right.
#[test]
fn every_operation_is_read_as_it_is_printed() {
    let env = ["direct", "suspending"].map(|how| {
        let head = format!("fn f5 \"op\" function src0:9:0 {how} () -> ()");
        (head.clone(), how, world::world(&[world::HELPERS, &head]))
    });
    let mut seen = 0;
    for op in Op::ALL.iter().copied() {
        let info = op.info();
        // The cases of the operands, from an instruction that is all zeros.
        let mut zeros = [0; 64];
        zeros[0] = op as u8;
        let cases = Inst::decode(&mut Bytes::new(&zeros)).expect("an instruction");
        let mut operands = Vec::new();
        cases.for_each_operand(|info, case| {
            let written = matches!(info.access, Access::Write(_) | Access::WriteOnFirst(_));
            operands.push((written, forms(case, info.name)));
        });
        assert_eq!(operands.len(), info.operands.len(), "{op:?}");

        let most = operands.iter().map(|(_, f)| f.len()).max().unwrap_or(1);
        for n in 0..most {
            for others_last in [false, true] {
                for (head, how, env) in &env {
                    let chosen: Vec<_> = operands
                        .iter()
                        .map(|(w, f)| {
                            let other = if others_last { f.len() - 1 } else { 0 };
                            (*w, f.get(n).unwrap_or(&f[other]))
                        })
                        .collect();
                    let given: Vec<_> = chosen.iter().map(|(_, (o, _))| *o).collect();
                    let inst = Inst::from_operands(op, &given).expect("its operands");
                    let writes = chosen.iter().filter(|(w, _)| *w);
                    let writes: Vec<_> = writes
                        .map(|(_, (_, t))| t.trim_matches(['(', ')']))
                        .filter(|t| !t.is_empty())
                        .collect();
                    let rest = chosen.iter().filter(|(w, _)| !*w);
                    let rest: Vec<_> = rest.map(|(_, (_, t))| t.as_str()).collect();
                    let mut line = String::from("  ");
                    if !writes.is_empty() {
                        line += &format!("{} = ", writes.join(", "));
                    }
                    line += info.name;
                    if !rest.is_empty() {
                        line += &format!(" {}", rest.join(", "));
                    }
                    if info.is_site() {
                        line += " @ src0:9:1 h0 owned (r2, r3)";
                    }
                    if info.is_site() && info.waits_in(*how == "suspending") {
                        line += " live (r0, r1)";
                    }
                    try_one(head, env, &line, &inst);
                    seen += 1;
                }
            }
        }
    }
    assert!(seen > 4 * Op::ALL.len(), "{seen}");
}

/// Puts the line into a function, reads it, and compares what was read and
/// what is printed.
fn try_one(head: &str, env: &ryo_ir::image::ImageBuilder, line: &str, inst: &Inst<'_>) {
    let mut code = format!(
        "{head}\n  r0: t1\n  r1: t1?\n  r2: own t4\n  r3: own failure\n  h0: catch b2 r3\nb0:\n{line}\n"
    );
    if !inst.info().ends {
        code += "  return ()\n";
    }
    code += "b1:\n  return ()\nb2:\n  return ()\n";
    let read = text::parse(&code, env).unwrap_or_else(|e| panic!("{e}\n{code}"));
    let (id, f) = &read[0];
    assert_eq!(f.code(BlockId(0)).next().unwrap().inst, *inst, "{code}");

    let mut b = env.clone();
    for (id, f) in text::parse(world::HELPERS, env).unwrap() {
        b.define(id, f);
    }
    b.define(*id, f.clone());
    let image = b.finish().unwrap_or_else(|e| panic!("{e}\n{code}"));
    let mut printed = String::new();
    text::print_function(&mut printed, &image, *id, f).unwrap();
    let without_comments = |t: &str| -> Vec<String> {
        let lines = t.lines().map(|l| l.split(" ;").next().unwrap().to_string());
        lines.collect()
    };
    assert_eq!(without_comments(&printed), without_comments(&code));
    let again = text::parse(&printed, &image).unwrap_or_else(|e| panic!("{e}\n{printed}"));
    assert_eq!(again, read, "{printed}");
}

// ---- names and constants with anything in them ----

/// Everything that could end a line, a quoted text or a comment, or that a
/// reader would not see.
const STRANGE: &str =
    "a\"b\\c;d\ne\rf\tg\0h\u{7f}i\u{85}j\u{200f}k\u{2028}l\u{2029}m\u{feff}n\u{202e}é→\u{1f600}";
const ESCAPED: &str = "\"a\\\"b\\\\c;d\\ne\\rf\\tg\\u{0}h\\u{7f}i\\u{85}j\\u{200f}k\\u{2028}l\\u{2029}m\\u{feff}n\\u{202e}é→\u{1f600}\"";

#[test]
fn a_name_is_quoted_whatever_is_in_it() {
    use ryo_ir::image::{ConstValue, Constant, ImageBuilder};
    use ryo_ir::lir::func::Signature;
    use ryo_ir::lir::ty::Kind;

    let mut b = ImageBuilder::new([0; 32]);
    b.add_file("a.ryo");
    let elem = TyRef::of(TypeId::STR);
    let list = b.add_type(STRANGE, Kind::List { elem });
    let short = b.add_constant(Constant::new(TypeId::STR, ConstValue::Str("x\ny".into())));
    let long = "é\n".repeat(100_000);
    let long = b.add_constant(Constant::new(TypeId::STR, ConstValue::Str(long.into())));
    let parts = ConstValue::List([short, long].into());
    let parts = b.add_constant(Constant::new(list, parts));
    let lists = b.add_type(
        "[[str]]",
        Kind::List {
            elem: TyRef::of(list),
        },
    );
    let nested = ConstValue::List([parts, parts].into());
    let nested = b.add_constant(Constant::new(lists, nested));
    b.declare(Signature::direct([], []));
    let code = format!(
        "fn f0 {ESCAPED} added src0:1:0 direct () -> ()\n  r0: ref t4\n  r1: ref t13\n  r2: ref t14\nb0:\n  \
         r0 = const {short}\n  r0 = const {long}\n  r1 = const {parts}\n  r2 = const {nested}\n  \
         call f0, () @ src0:1:1\n  return ()\n"
    );
    let read = text::parse(&code, &b).unwrap_or_else(|e| panic!("{e}\n{code}"));
    assert_eq!(read[0].1.name(), STRANGE);
    for (id, f) in read {
        b.define(id, f);
    }
    let image = b.finish().unwrap();
    let text = world::there_and_back(&image);
    // One line for each that was written: no name has made one more.
    assert_eq!(text.lines().count(), code.lines().count(), "{text}");
    assert!(
        text.starts_with(&format!("fn f0 {ESCAPED} added ")),
        "{text}"
    );
    let comment = |line: usize| text.lines().nth(line).and_then(|l| l.split_once(" ; "));
    assert_eq!(comment(5).unwrap().1, "\"x\\ny\"");
    // The beginning of a long one, and the ids of the parts.
    let long = comment(6).unwrap().1;
    assert!(
        long.starts_with("\"é\\né\\n") && long.ends_with("..."),
        "{long}"
    );
    assert!(long.chars().count() < 60, "{long}");
    assert!(comment(7).unwrap().1.starts_with("[\"x\\ny\", \"é"));
    assert_eq!(comment(8).unwrap().1, "[k2, k2]");
    // The name of the function that is called, and of a type, in part.
    assert!(comment(2).unwrap().1.starts_with("\"a\\\"b\\\\c;d\\ne"));
    assert!(comment(9).unwrap().1.starts_with("\"a\\\"b\\\\c;d\\ne"));
}

// ---- the examples ----

/// The text of each example is that of its file, byte for byte. With
/// `UPDATE_TEXT` in the environment the files are written.
#[test]
fn the_examples_are_as_in_their_files() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/text");
    let mut names = Vec::new();
    for e in examples::all() {
        let text = world::there_and_back(&e.image);
        let name = format!("{}.lir", e.name);
        let path = dir.join(&name);
        if std::env::var_os("UPDATE_TEXT").is_some() {
            std::fs::write(&path, &text).unwrap();
        }
        let file = std::fs::read(&path).unwrap_or_else(|e| panic!("{name}: {e}"));
        if file != text.as_bytes() {
            let file = String::from_utf8_lossy(&file);
            let mut lines = file.lines().zip(text.lines()).enumerate();
            let first = lines.find(|(_, (a, b))| a != b);
            panic!("{name} is another text, from line {first:?}");
        }
        names.push(name);
    }
    assert_eq!(names.len(), 10);
    // No file is left over from an example that is gone.
    let files = std::fs::read_dir(&dir).unwrap();
    let files = files.map(|f| f.unwrap().file_name().into_string().unwrap());
    let mut files: Vec<_> = files.filter(|f| f.ends_with(".lir")).collect();
    files.sort();
    names.sort();
    assert_eq!(files, names);
}

/// The text of a function does not hang on the functions around it.
#[test]
fn an_image_is_its_functions_one_after_the_other() {
    for e in examples::all() {
        let functions = e.image.functions().iter().enumerate();
        let texts = functions.map(|(i, f): (usize, &Function)| {
            let mut text = String::new();
            text::print_function(&mut text, &e.image, FuncId(i as u32), f).unwrap();
            text
        });
        let texts: Vec<String> = texts.collect();
        assert_eq!(world::print(&e.image), texts.join("\n"), "{}", e.name);
    }
}
