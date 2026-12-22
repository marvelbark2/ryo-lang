#![doc = include_str!("load_both.md")]

use super::{End, Example, Fails, FuncTable, Kit, Needs, SiteTable, run};
use crate::lir::func::{FuncKind, Param, Signature};
use crate::lir::id::{FieldId, FuncId, TypeId};
use crate::lir::inst::Inst;
use crate::lir::operand::{Branch, FieldInit, TextPart};
use crate::lir::reg::Use;
use crate::lir::ty::{FieldDecl, Kind, Ret, TyRef};
use crate::lir::wire::List;

/// The source.
pub const SOURCE: &str = "\
error Unnamed -> 400

fn load(name: str) -> str {
  require name != \"\" else Unnamed
  \"<{name}>\"
}

fn load_both(a: str, b: str) -> str {
  parallel {
    let first = load(a)
    let second = load(b)
  }
  \"{first} and {second}\"
}
";

/// The example.
pub fn example() -> Example {
    let mut kit = Kit::new("load_both", SOURCE);
    let str = TyRef::of(TypeId::STR);
    let unnamed = kit.image.add_type(
        "Unnamed",
        Kind::Error {
            status: 400,
            fields: [].into(),
            default_message: "Unnamed".into(),
        },
    );
    let function = kit.image.add_type(
        "fn() -> str",
        Kind::Function {
            params: [].into(),
            result: Ret::Value(str),
        },
    );
    let env = |kit: &mut Kit, name: &str, capture: &str| {
        kit.image.add_type(
            name,
            Kind::Closure {
                function,
                captures: [FieldDecl::new(capture, str)].into(),
            },
        )
    };
    let first_env = env(&mut kit, "load_both.first", "a");
    let second_env = env(&mut kit, "load_both.second", "b");
    let load_sig = Signature::direct([Param::borrowed(str)], [str]);
    let first_sig = Signature::direct([Param::borrowed(first_env)], [str]);
    let second_sig = Signature::direct([Param::borrowed(second_env)], [str]);
    let entry_sig = Signature::suspending([Param::borrowed(str), Param::borrowed(str)], [str]);
    let load = kit.image.declare(load_sig.clone());
    let first = kit.image.declare(first_sig.clone());
    let second = kit.image.declare(second_sig.clone());
    let id = kit.image.declare(entry_sig.clone());
    let texts = ["", "<", ">", " and "].map(|s| kit.str(s));

    let mut f = kit.func("load", FuncKind::Function, "fn ^load(", &load_sig);
    let name = f.param(0);
    let nothing = f.lasting(str);
    let cond = f.plain(TypeId::BOOL);
    let error = f.owned(unnamed);
    let result = f.owned(str);
    let (refused, fine) = (f.block(), f.block());
    f.konst(nothing, texts[0]);
    f.push(Inst::Eq {
        dst: cond,
        a: name,
        b: nothing,
    });
    f.branch(cond, refused, fine);
    f.start(refused);
    f.push(Inst::NewObject {
        dst: error,
        ty: unnamed,
        fields: List::<FieldInit>::EMPTY,
    });
    f.at(kit.at("^require name"));
    f.push(Inst::Throw { error });
    f.start(fine);
    f.at(kit.at("^\"<{name}>\""));
    f.push(Inst::TextBuild {
        dst: result,
        parts: List::of(&[
            TextPart::Const(texts[1]),
            TextPart::Value {
                reg: name,
                places: None,
            },
            TextPart::Const(texts[2]),
        ]),
    });
    f.ret(&[result]);
    kit.define(load, f);

    // Each branch is a function that captures what the branch reads.
    let branch = |kit: &mut Kit, func: FuncId, name: &str, sig: &Signature, at: &str| {
        let mut f = kit.func(name, FuncKind::Added, at, sig);
        let own = f.param(0);
        let arg = f.lasting(str);
        let result = f.owned(str);
        f.push(Inst::FieldGet {
            dst: arg,
            object: own,
            field: FieldId(0),
        });
        f.push(Inst::Call {
            results: List::of(&[result]),
            func: load,
            args: List::of(&[Use::read(arg)]),
        });
        f.ret(&[result]);
        kit.define(func, f);
    };
    branch(&mut kit, first, "load_both.first", &first_sig, "^load(a)");
    branch(
        &mut kit,
        second,
        "load_both.second",
        &second_sig,
        "^load(b)",
    );

    let mut f = kit.func("load_both", FuncKind::Function, "fn ^load_both", &entry_sig);
    let (a, b) = (f.param(0), f.param(1));
    let copy = f.owned(str);
    let (run_first, run_second) = (f.owned(first_env), f.owned(second_env));
    let (left, right) = (f.owned(str), f.owned(str));
    let result = f.owned(str);
    for (src, dst, func, ty) in [
        (a, run_first, first, first_env),
        (b, run_second, second, second_env),
    ] {
        f.push(Inst::Retain { dst: copy, src });
        f.push(Inst::NewClosure {
            dst,
            func,
            ty,
            captures: List::of(&[copy]),
        });
    }
    f.at(kit.at("^parallel"));
    f.push(Inst::Parallel {
        branches: List::of(&[
            Branch {
                body: run_first,
                result: Some(left),
            },
            Branch {
                body: run_second,
                result: Some(right),
            },
        ]),
    });
    f.push(Inst::Release { value: run_first });
    f.push(Inst::Release { value: run_second });
    f.at(kit.at("^\"{first} and"));
    let part = |reg| TextPart::Value { reg, places: None };
    f.push(Inst::TextBuild {
        dst: result,
        parts: List::of(&[part(left), TextPart::Const(texts[3]), part(right)]),
    });
    f.push(Inst::Release { value: left });
    f.push(Inst::Release { value: right });
    f.ret(&[result]);
    kit.define(id, f);

    let error = kit.object(unnamed, &[]);
    let refused = End::Failed(Fails::Error {
        error,
        at: kit.at("^require name"),
    });
    let [ann, bob] = ["ann", "bob"].map(|s| kit.str(s));
    let both = kit.str("<ann> and <bob>");
    let runs = vec![
        run("has both", vec![ann, bob], End::Done(vec![both])),
        run("fails with a branch", vec![ann, texts[0]], refused),
    ];
    Example {
        name: "load_both",
        source: SOURCE,
        image: kit.finish(),
        entry: id,
        needs: Needs {
            closures: true,
            tasks: true,
            ..Needs::NOTHING
        },
        runs,
        tables: TABLES,
    }
}

/// As the builder gave them, kept so that a change shows. That they are right
/// is checked by `tests/lir_tables.rs`, which works them out another way.
const TABLES: &[FuncTable] = &[
    // load
    FuncTable {
        words: 8,
        results: &[2],
        regs: &[3, 4, 5, 6, 7],
        sites: &[
            SiteTable {
                op: "throw",
                at: (3, 2),
                handler: None,
                writes: &[],
                owned: &[],
                live: None,
            },
            SiteTable {
                op: "text_build",
                at: (4, 2),
                handler: None,
                writes: &[4],
                owned: &[],
                live: None,
            },
        ],
        kept: &[],
    },
    // load_both.first
    FuncTable {
        words: 6,
        results: &[2],
        regs: &[3, 4, 5],
        sites: &[SiteTable {
            op: "call",
            at: (9, 16),
            handler: None,
            writes: &[2],
            owned: &[],
            live: None,
        }],
        kept: &[],
    },
    // load_both.second
    FuncTable {
        words: 6,
        results: &[2],
        regs: &[3, 4, 5],
        sites: &[SiteTable {
            op: "call",
            at: (10, 17),
            handler: None,
            writes: &[2],
            owned: &[],
            live: None,
        }],
        kept: &[],
    },
    // load_both
    FuncTable {
        words: 11,
        results: &[2],
        regs: &[3, 4, 5, 6, 7, 8, 9, 10],
        sites: &[
            SiteTable {
                op: "parallel",
                at: (8, 2),
                handler: None,
                writes: &[5, 6],
                owned: &[3, 4],
                live: Some(&[3, 4]),
            },
            SiteTable {
                op: "text_build",
                at: (12, 2),
                handler: None,
                writes: &[7],
                owned: &[5, 6],
                live: None,
            },
        ],
        kept: &[],
    },
];
