//! Small programs, and what they do.
//!
//! Each stands here once. The tests of `ryo-ir` print and verify the code of
//! its functions, and those of `ryo-vm` run it **(I)**. A run is an expression;
//! it stands in a function of its own behind the program, so the code that is
//! printed is that of the program alone, and a place in a trace is one of its
//! text.

#![allow(dead_code, reason = "each program of tests uses a part")]

pub mod read;

mod basics;
mod change;
mod fail;
mod flow;
mod functions;
pub mod rows;
mod whole;

use ryo_ir::image::{ConstValue, Constant, ImageBuilder};
use ryo_ir::lir::abi::FaultKind;
use ryo_ir::lir::builder::FuncBuilder;
use ryo_ir::lir::func::{FuncKind, Pos};
use ryo_ir::lir::id::{FuncId, SourceId, TypeId};
use ryo_ir::lir::inst::Inst;
use ryo_ir::lir::rules::Env;
use ryo_ir::lir::ty::TyRef;
use ryo_ir::lower::call::{LowerError, Made, close, functions};
use ryo_ir::lower::{Lowering, Missing};
use ryo_plan::Plans;
use ryo_sema::calls::library::Library;
use ryo_sema::calls::{Calls, Order};
use ryo_sema::effects::infer;
use ryo_sema::hir::fixtures::Fixture;
use ryo_sema::hir::{Value, ValueSlot};
use ryo_sema::ty::Ty;
use std::collections::HashMap;

pub const LIBRARY: &str = include_str!("library.ryo");

/// A program with a name, which is that of its golden file.
#[derive(Debug, Clone, Copy)]
pub struct Case {
    pub name: &'static str,
    pub text: &'static str,
    pub runs: &'static [Run],
    /// What it needs of later tasks.
    pub missing: &'static [&'static str],
    /// Whether it runs without a task, and so without natives: it has a `let` or
    /// the constant of an opaque type, or all that is in a value is to be seen.
    pub is_alone: bool,
}

/// An expression, and how it ends.
#[derive(Debug, Clone, Copy)]
pub struct Run {
    pub code: &'static str,
    /// Its type; `void` for none.
    pub ty: &'static str,
    /// Its value as text, or its failure.
    pub end: &'static str,
    /// Where it failed, from the inside out, the run itself left out.
    pub trace: &'static [&'static str],
    /// What the natives have written until then, if that matters.
    pub said: Option<&'static [&'static str]>,
    /// The failures that went to the log, each with its trace, which ends where
    /// another one took its place, if that matters.
    pub logged: Option<&'static [&'static str]>,
    /// The objects that the turn still has: the values of contexts.
    pub kept: u64,
}

impl Run {
    /// The same, after which the turn has this many objects.
    const fn keeps(self, kept: u64) -> Run {
        Run { kept, ..self }
    }

    /// The same, which writes this.
    const fn says(self, said: &'static [&'static str]) -> Run {
        Run {
            said: Some(said),
            ..self
        }
    }

    /// The same, which gives this to the log.
    const fn logs(self, logged: &'static [&'static str]) -> Run {
        Run {
            logged: Some(logged),
            ..self
        }
    }
}

/// A run that ends with a value.
const fn run(code: &'static str, ty: &'static str, end: &'static str) -> Run {
    Run {
        code,
        ty,
        end,
        trace: &[],
        said: None,
        logged: None,
        kept: 0,
    }
}

/// A run that fails.
const fn fails(
    code: &'static str,
    ty: &'static str,
    end: &'static str,
    trace: &'static [&'static str],
) -> Run {
    Run {
        code,
        ty,
        end,
        trace,
        said: None,
        logged: None,
        kept: 0,
    }
}

const fn case(name: &'static str, text: &'static str, runs: &'static [Run]) -> Case {
    Case {
        name,
        text,
        runs,
        missing: &[],
        is_alone: false,
    }
}

/// All of them, by their names.
pub fn all() -> Vec<Case> {
    let mut all: Vec<Case> = Vec::new();
    all.extend(basics::CASES);
    all.extend(change::CASES);
    all.extend(fail::CASES);
    all.extend(flow::CASES);
    all.extend(functions::CASES);
    all.extend(whole::CASES);
    all.sort_by_key(|case| case.name);
    all
}

impl Case {
    /// The same, which needs this of later tasks.
    const fn without(self, missing: &'static [&'static str]) -> Case {
        Case { missing, ..self }
    }

    const fn alone(self) -> Case {
        Case {
            is_alone: true,
            ..self
        }
    }

    /// The program as the checker leaves it.
    pub fn program(&self) -> Fixture {
        program(self.name, self.text)
    }

    /// The same with a function for each run, which is called `run` and its
    /// number.
    pub fn with_runs(&self) -> Fixture {
        let mut text = self.text.to_owned();
        for (n, run) in self.runs.iter().enumerate() {
            let result = match run.ty {
                "void" => String::new(),
                ty => format!("-> {ty} "),
            };
            text += &format!("\nfn run{n}() {result}{{ {} }}\n", run.code);
        }
        program(self.name, &text)
    }
}

/// Reads a program with the library of these tests.
pub fn program(name: &'static str, text: &str) -> Fixture {
    read::read(name, LIBRARY, text)
}

/// The same without what `complete` adds, whose time and room grow with the
/// square of a program's depth. Of the literals in it only those of an `int`
/// have their value, and every function counts as one that can wait.
pub fn plain_program(name: &'static str, text: &str) -> Fixture {
    let mut fixture = read::plain(name, LIBRARY, text);
    let program = &mut fixture.program;
    for id in program.bodies().ids() {
        let filled = program.edit(id, |edit, types| {
            edit.each_value(types, &mut |slot| {
                if let ValueSlot::Literal {
                    literal,
                    ty: Ty::INT,
                } = slot
                {
                    literal.value = literal.text.parse().ok().map(Value::Int);
                }
            });
        });
        filled.expect("the body stays a tree");
    }
    fixture
}

/// The library of a program, with a symbol for each entry.
pub fn library(fixture: &Fixture) -> Library {
    let mut library = Library::of_fixture(&fixture.program, &fixture.library);
    for fact in &fixture.library {
        let name = fixture.program.types.text(fact.entry.name);
        let mut symbol = format!("t_{name}");
        if fact.entry.overload > 0 {
            symbol += &format!("_{}", fact.entry.overload + 1);
        }
        let mut info = library.get(fact.entry).expect("an entry").clone();
        info.symbol = Some(symbol.into());
        library.insert(fact.entry, info);
    }
    library
}

/// A program whose slots say what the analysis of effects finds. Those of
/// [`program`] lack the default of a field that a conversion fills.
pub fn inferred(name: &'static str, text: &str) -> Fixture {
    let mut fixture = program(name, text);
    let library = library(&fixture);
    let calls = Calls::new(&fixture.program, &library);
    let inferred = infer(&calls, &Order::of(&calls));
    inferred.fill(&mut fixture.program);
    fixture
}

/// Before anything of the program is lowered.
pub fn lowering<'a, 'p>(
    fixture: &'a Fixture,
    calls: &'a Calls<'p>,
    image: &'a mut ImageBuilder,
) -> Lowering<'a, 'p> {
    Lowering {
        calls,
        image,
        funcs: HashMap::new(),
        sources: &fixture.sources,
        plans: Plans::new(),
        codecs: HashMap::new(),
        statements: HashMap::new(),
        missing: Vec::new(),
        made: Made::default(),
    }
}

/// The image of a program, and what is missing in it.
pub fn lower(fixture: &Fixture) -> Result<(ImageBuilder, Vec<Missing>), LowerError> {
    let library = library(fixture);
    let calls = Calls::new(&fixture.program, &library);
    let mut image = ImageBuilder::new([0; 32]);
    let mut whole = lowering(fixture, &calls, &mut image);
    functions(&mut whole)?;
    close(&mut whole)?;
    let missing = whole.missing;
    Ok((image, missing))
}

/// Puts a fault wherever a body is missing, so that there is an image.
pub fn fill(image: &mut ImageBuilder) {
    for n in 0.. {
        let id = FuncId(n);
        let Some(signature) = image.signature(id).cloned() else {
            return;
        };
        if image.function(id).is_some() {
            continue;
        }
        let what = ConstValue::Str("not lowered yet".into());
        let what = image.add_constant(Constant::new(TyRef::of(TypeId::STR), what));
        let pos = Pos::new(SourceId(1), 0, 0);
        let mut f = FuncBuilder::new(&*image, "missing", FuncKind::Added, pos, signature);
        let message = f.lasting(TyRef::of(TypeId::STR));
        f.push(Inst::Const {
            dst: message,
            value: what,
        });
        let kind = FaultKind::Internal;
        f.push(Inst::Fault { kind, message });
        let f = f.finish(&*image).expect("a function");
        image.define(id, f);
    }
}
