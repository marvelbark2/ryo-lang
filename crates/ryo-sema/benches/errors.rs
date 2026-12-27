//! The time in which the error sets of a program are found grows like the
//! program, and so does the time in which every function is asked whether it turns
//! callers away.
//!
//! Two programs have 10,000 functions and 40,000. In each a function calls five
//! others: the next in its ring of five, and four of rings before its own,
//! anywhere in the program. It throws one of 60 errors, the same 60 in both
//! programs, and in every fourth function a `catch` with two arms takes two of
//! them from one of the calls. So nearly each set has nearly all errors, which is
//! the most that there is to do. One of the 60 is the library's `Forbidden`, so
//! nearly each function turns callers away. What is timed is `errors::infer` alone,
//! and then `errors::Refusals` alone, with one question for each function: the acts
//! of the program and its order are made before. No function is a value here; the
//! tests of the module count the steps for programs that hand functions on.
//!
//! The large program may take at most [`FACTOR`] times as long as the small one,
//! or the binary panics and `cargo bench` fails. Four would be the same for each
//! function, and the steps do grow by four: the tests of the module count them for
//! programs like these. The room is for the memory. Each step looks at a mark
//! anywhere in the program, so it takes longer the less of them a cache holds, and
//! that is so between any two sizes, not only where one level is full. The runs of
//! the two alternate, the best of each counts, and a factor that is too large is
//! measured again before it fails the bench.
//!
//! The figures are *local*: they say something about the machine that is printed
//! with them, and nothing is recorded to compare them with.
//!
//! Run with `cargo bench -p ryo-sema --bench errors`.

#![forbid(unsafe_code)]

use criterion::{Criterion, criterion_group, criterion_main};
use ryo_base::{SourceDb, Span, TextRange};
use ryo_sema::calls::library::Library;
use ryo_sema::calls::{Calls, Order};
use ryo_sema::errors::{Refusal, Refusals, infer};
use ryo_sema::hir::{
    Arm, Block, BodyBuilder, BodyKind, BodyOwner, Call, CallForm, Callee, DefKind, ExprId,
    ExprKind, FunctionDecl, Handler, HeaderPart, Literal, LiteralKind, ModuleFile, ModuleId,
    Otherwise, Parent, PartKind, PatKind, Program, ProgramBuilder, StmtKind, TypeDecl, Visibility,
};
use ryo_sema::ty::{
    Contents, DeclKind, DefId, ErrorDecl, Kind, LibraryPart, Name, OpaqueDecl, ResultType,
    Signature, Ty,
};
use std::hint::black_box;
use std::thread::sleep;
use std::time::{Duration, Instant};

const SMALL: usize = 10_000;
const LARGE: usize = 4 * SMALL;
const ERRORS: usize = 60;
const RING: usize = 5;

/// How much longer it may take for a program four times as large.
const FACTOR: f64 = 6.0;

/// The best of this many runs counts.
const RUNS: usize = 15;

/// How often the two are measured before the factor counts as too large.
const ATTEMPTS: usize = 4;

/// How long the machine gets between two attempts.
const PAUSE: Duration = Duration::from_secs(2);

/// A program that is being written.
struct Draft {
    p: ProgramBuilder,
    module: ModuleId,
    span: Span,
}

impl Draft {
    /// One with room for so many definitions: each has a place of its own.
    fn new(count: usize) -> Draft {
        let mut sources = SourceDb::new();
        let file = sources.add("a.ryo", " ".repeat(count));
        let file = file.expect("a source of spaces");
        let mut p = ProgramBuilder::new();
        let package = p.package("app", "1");
        let name = "a.ryo".into();
        let module = p.module(package, "", vec![ModuleFile { file, name }]);
        let span = Span::new(file, TextRange::new(0, 1));
        Draft { p, module, span }
    }

    fn define(&mut self, parent: Parent, text: &str) -> DefId {
        let start = u32::try_from(self.p.program().defs().len()).expect("it has room");
        let span = Span::new(self.span.file, TextRange::new(start, start + 1));
        let symbol = self.p.name(text);
        let name = Some(Name { symbol, span });
        self.p.def(parent, name, text, span, Visibility::Public)
    }

    /// The library's `Error`, which is the type of what an arm looks at.
    fn any_error(&mut self) -> Ty {
        let part = LibraryPart::Prelude(self.p.name("types"));
        let def = self.define(Parent::Library(part), "Error");
        let types = self.p.types_mut();
        types.declare(def, DeclKind::Opaque, "Error", &[]);
        let contents = Contents::Opaque(OpaqueDecl {
            kind: Kind::Data,
            encodable: true,
            fields: Some(types.record(&[])),
        });
        types.set_contents(def, contents);
        let ty = types.declared(def, &[]);
        let parts = Vec::new();
        self.p.set_kind(def, DefKind::Opaque(TypeDecl { parts }));
        ty
    }

    fn error(&mut self, parent: Parent, name: &str) -> DefId {
        let def = self.define(parent, name);
        let types = self.p.types_mut();
        types.declare(def, DeclKind::Error, name, &[]);
        let fields = types.record(&[]);
        let status = 400;
        types.set_contents(def, Contents::Error(ErrorDecl { status, fields }));
        let parts = vec![HeaderPart {
            kind: PartKind::Status,
            name: None,
            ty: None,
            span: self.span,
        }];
        self.p.set_kind(def, DefKind::Error(TypeDecl { parts }));
        def
    }

    /// `fn name() -> int`, without its body.
    fn function(&mut self, name: &str) -> DefId {
        let def = self.define(Parent::Module(self.module), name);
        let signature = Signature {
            type_params: Vec::new(),
            params: Vec::new(),
            result: ResultType::Inferred(Some(Ty::INT)),
        };
        let decl = FunctionDecl {
            signature,
            component: false,
        };
        self.p.set_kind(def, DefKind::Function(decl));
        def
    }
}

/// One body that is being written.
struct Draw {
    b: BodyBuilder,
    span: Span,
}

impl Draw {
    fn expr(&mut self, ty: Ty, kind: ExprKind) -> ExprId {
        self.b.expr(ty, self.span, kind)
    }

    fn literal(&mut self, ty: Ty, kind: LiteralKind, text: &str) -> ExprId {
        let (text, value) = (text.into(), None);
        self.expr(ty, ExprKind::Literal(Literal { kind, text, value }))
    }

    fn call(&mut self, ty: Ty, callee: Callee) -> ExprId {
        let call = Call {
            callee,
            args: Vec::new(),
            defaults: Vec::new(),
            form: CallForm::Plain,
            name: self.span,
        };
        self.expr(ty, ExprKind::Call(call))
    }
}

/// Numbers by chance: SplitMix64.
struct Random(u64);

impl Random {
    fn below(&mut self, count: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut x = self.0;
        x = (x ^ (x >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        x = (x ^ (x >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        x ^= x >> 31;
        usize::try_from(x % count as u64).expect("a place in the program")
    }
}

fn program(count: usize) -> Program {
    let mut draft = Draft::new(count + ERRORS + 1);
    let any = draft.any_error();
    let library = Parent::Library(LibraryPart::Prelude(draft.p.name("errors")));
    let mut errors = vec![draft.error(library, "Forbidden")];
    let module = Parent::Module(draft.module);
    errors.extend((1..ERRORS).map(|n| draft.error(module, &format!("E{n}"))));
    let made = errors.iter().map(|&error| {
        let types = draft.p.types_mut();
        types.declared(error, &[])
    });
    let made: Vec<Ty> = made.collect();
    let functions: Vec<DefId> = (0..count)
        .map(|n| draft.function(&format!("f{n}")))
        .collect();
    let mut random = Random(1);
    for (n, &def) in functions.iter().enumerate() {
        let owner = BodyOwner::Def(def);
        let span = draft.span;
        let b = BodyBuilder::new(owner, BodyKind::Function, span);
        let mut d = Draw { b, span };
        // `require true else E()`.
        let error = random.below(ERRORS);
        let cond = d.literal(Ty::BOOL, LiteralKind::True, "true");
        let error = d.call(made[error], Callee::Error(errors[error]));
        let otherwise = Otherwise::Error(error);
        let require = StmtKind::Require { cond, otherwise };
        let mut stmts = vec![d.b.stmt(span, require)];
        // The first ring has nothing before it.
        let ring = n - n % RING;
        let before = [(); RING - 1].map(|()| random.below(ring.max(RING)));
        let in_ring = ring + (n + 1) % RING;
        let mut calls = Vec::new();
        for callee in before.into_iter().chain([in_ring]) {
            let callee = Callee::Function {
                def: functions[callee],
                type_args: Vec::new(),
            };
            calls.push(d.call(Ty::INT, callee));
        }
        if n % 4 == 0 {
            let arms = [(); 2].map(|()| {
                let pat = PatKind::ErrorType {
                    error: errors[random.below(ERRORS)],
                    name: span,
                    fields: Vec::new(),
                };
                Arm {
                    pat: d.b.pat(any, span, pat),
                    guard: None,
                    body: d.literal(Ty::INT, LiteralKind::Int, "1"),
                    span,
                }
            });
            let caught = ExprKind::Catch {
                operand: calls[0],
                handler: Handler::Arms(arms.into()),
            };
            calls[0] = d.expr(Ty::INT, caught);
        }
        let last = calls.pop();
        for value in calls {
            let pat = d.b.pat(Ty::INT, span, PatKind::Wildcard);
            let ty = None;
            stmts.push(d.b.stmt(span, StmtKind::Let { pat, ty, value }));
        }
        let block = Block { stmts, value: last };
        let root = d.expr(Ty::INT, ExprKind::Block(block));
        let body = d.b.finish(root, Ty::INT, draft.p.types());
        draft.p.body(body.expect("the body is a tree"));
    }
    assert_eq!(draft.p.types_mut().settle(), [], "there is no alias");
    let program = draft.p.finish();
    program.unwrap_or_else(|errors| panic!("{errors:#?}"))
}

/// How many errors all sets of a program have together.
fn members(calls: &Calls<'_>, order: &Order) -> usize {
    let inferred = infer(calls, order);
    let sets = inferred.bodies.iter();
    sets.map(|(_, set)| set.errors().len()).sum()
}

/// Asks for each body, and says how many turn callers away.
fn ask(calls: &Calls<'_>) -> usize {
    let mut refusals = Refusals::new(calls);
    let bodies = calls.program().bodies().iter();
    let answers = bodies.map(|(body, _)| refusals.of(body));
    answers.filter(|&answer| answer == Refusal::Can).count()
}

/// Seconds that this takes once. What it yields is dropped later.
fn once<T>(run: impl FnOnce() -> T) -> f64 {
    let start = Instant::now();
    let found = black_box(run());
    let time = start.elapsed().as_secs_f64();
    drop(found);
    time
}

/// Fails if this takes more than [`FACTOR`] times as long for the large program.
fn assert_linear(name: &str, small: impl Fn() -> f64, large: impl Fn() -> f64) {
    let is_linear = (0..ATTEMPTS).any(|attempt| {
        if attempt > 0 {
            sleep(PAUSE);
        }
        let (small, large) = (0..RUNS).fold((f64::MAX, f64::MAX), |(least, most), _| {
            (least.min(small()), most.min(large()))
        });
        let factor = large / small;
        eprintln!(
            "errors: {name}: {:.2} ms for {SMALL} functions, {:.2} ms for {LARGE}, factor {factor:.1} (at most {FACTOR})",
            small * 1e3,
            large * 1e3,
        );
        factor <= FACTOR
    });
    assert!(
        is_linear,
        "the time of `{name}` grows by more than {FACTOR} for a program four times as large"
    );
}

/// The processor, where the system says it.
fn machine() -> String {
    let info = std::fs::read_to_string("/proc/cpuinfo").unwrap_or_default();
    let mut lines = info.lines();
    let name = lines.find_map(|line| line.strip_prefix("model name"));
    let name = name.map_or("an unknown processor", |name| {
        name.trim_start_matches([' ', '\t', ':'])
    });
    let (arch, os) = (std::env::consts::ARCH, std::env::consts::OS);
    let threads = std::thread::available_parallelism().map_or(1, usize::from);
    format!("{arch} {os}, {name}, {threads} threads")
}

fn linear_time(c: &mut Criterion) {
    let (few, many) = (program(SMALL), program(LARGE));
    let library = Library::default();
    let few = Calls::new(&few, &library);
    let many = Calls::new(&many, &library);
    let few = (&few, &Order::of(&few));
    let many = (&many, &Order::of(&many));
    // The sets are nearly full, or this times something else.
    for ((calls, order), count) in [(few, SMALL), (many, LARGE)] {
        let mean = members(calls, order) as f64 / count as f64;
        assert!(mean > 0.9 * ERRORS as f64, "a set has {mean:.1} errors");
        let refusing = ask(calls) as f64 / count as f64;
        assert!(refusing > 0.9, "{refusing:.2} of the functions refuse");
    }
    eprintln!("errors: local figures, {}", machine());
    let sets =
        |(calls, order): (&Calls<'_>, &Order)| once(|| infer(black_box(calls), black_box(order)));
    assert_linear("infer", || sets(few), || sets(many));
    let asks = |(calls, _): (&Calls<'_>, &Order)| once(|| ask(black_box(calls)));
    assert_linear("refusals", || asks(few), || asks(many));
    let mut group = c.benchmark_group("errors");
    group.sample_size(20);
    for ((calls, order), count) in [(few, SMALL), (many, LARGE)] {
        group.bench_function(format!("infer/{count}"), |b| {
            b.iter(|| infer(calls, order));
        });
        group.bench_function(format!("refusals/{count}"), |b| {
            b.iter(|| ask(calls));
        });
    }
    group.finish();
}

criterion_group!(benches, linear_time);
criterion_main!(benches);
