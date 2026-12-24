//! Functions written by hand in the text of LIR, with what must come out of
//! them: at least one for each instruction, each fault it can end with and
//! each kind of handler table.
//!
//! A [`Case`] is what [`ryo_ir::lir::examples::Example`] is, and each of its
//! runs has besides a [`Script`]: what the runtime answers on the way. This
//! module and those below use `ryo_ir` alone, so that whoever executes or
//! rewrites LIR can include them by their path.
//!
//! [`Kit`] has the notation in which they are written.

#![allow(dead_code)]

mod data;
mod failures;
mod functions;
mod numbers;
mod text;
mod values;
mod waits;
mod wide;

use std::collections::BTreeMap;
use std::sync::LazyLock;

use ryo_ir::image::{ConstValue, Constant, Image, ImageBuilder};
use ryo_ir::lir::abi::{FaultKind, NativeDecl, PlanSig, SignalKind};
use ryo_ir::lir::examples::{End, Example, Fails, Run, Wait};
use ryo_ir::lir::func::{Param, Pos, Signature};
use ryo_ir::lir::id::{ConstId, ContextId, FuncId, SiteId, SourceId, TypeId};
use ryo_ir::lir::inst::Inst;
use ryo_ir::lir::rules::Env;
use ryo_ir::lir::ty::{FieldDecl, IdKey, Kind, Repr, Ret, TyRef};
use ryo_ir::text::assemble;

/// A program, and runs of one of its functions.
#[derive(Clone, Debug)]
pub struct Case {
    /// Its name.
    pub name: String,
    /// The program.
    pub image: Image,
    /// The function that the runs call.
    pub entry: FuncId,
    /// What must come out.
    pub runs: Vec<CaseRun>,
}

/// One run of a case.
#[derive(Clone, Debug)]
pub struct CaseRun {
    /// The arguments, and what comes out. Every wait is there.
    pub run: Run,
    /// What the runtime answers.
    pub script: Script,
}

/// What the runtime does in a run. Whatever is not said here does not wait,
/// and gives nothing.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct Script {
    /// The steps that a turn on the worker has. 0 stands for more than any
    /// run takes.
    pub budget: u32,
    /// The steps, from 0, at which a signal comes.
    pub at_steps: Vec<(u64, SignalKind)>,
    /// The waits, from 0, in which a signal comes.
    pub at_waits: Vec<(usize, SignalKind)>,
    /// The answers to the plans that are run, in order.
    pub plans: Vec<Answer>,
    /// The answers to each `parallel`.
    pub parallel: Vec<Answer>,
    /// For each reader that is opened its items. After them it is at its
    /// end.
    pub readers: Vec<Vec<Answer>>,
    /// The contexts that are there, or are being computed by somebody else.
    pub contexts: Vec<(ContextId, Answer)>,
    /// The ends of savepoint instructions: for each kind of them in order,
    /// the first for the first that is executed.
    pub savepoints: Vec<(Mark, Answer)>,
}

/// A savepoint instruction.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mark {
    /// `savepoint`.
    Take,
    /// `release_savepoint`.
    Release,
    /// `rollback`.
    RollBack,
}

/// What the runtime answers to a question.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Answer {
    /// How often it waits before.
    pub waits: u32,
    /// What it says then.
    pub reply: Reply,
}

/// The end of an answer.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Reply {
    /// Values, in order.
    Values(Vec<ConstId>),
    /// A query of this type. There are no constants of one, and nothing is
    /// known of it but its type: what it gives is what the reader that is
    /// opened on it gives.
    Query(TypeId),
    /// An error.
    Error(ConstId),
    /// A fault.
    Fault(FaultKind),
}

/// Every case.
pub fn all() -> &'static [Case] {
    // Tests go through them again and again, and to write one down takes
    // longer than to run it.
    static ALL: LazyLock<Vec<Case>> = LazyLock::new(|| {
        let mut all = values::cases();
        all.extend(numbers::cases());
        all.extend(text::cases());
        all.extend(data::cases());
        all.extend(failures::cases());
        all.extend(functions::cases());
        all.extend(waits::cases());
        all.extend(wide::cases());
        all
    });
    &ALL
}

impl From<&Example> for Case {
    /// The runs of an example, whose waits are all at savepoint instructions
    /// and in natives. Whoever runs it brings the natives, and each of those
    /// that wait does so once.
    fn from(e: &Example) -> Case {
        let run = |run: &Run| {
            let mut script = Script::default();
            for (i, w) in run.waits.iter().enumerate() {
                script.at_waits.extend(w.signal.map(|s| (i, s)));
                let f = &e.image.functions()[w.func.index()];
                let site = f.site(w.site).expect("a site");
                let mark = match f.instr(site.at).expect("its instruction").inst {
                    Inst::Savepoint { .. } => Mark::Take,
                    Inst::ReleaseSavepoint { .. } => Mark::Release,
                    Inst::Rollback { .. } => Mark::RollBack,
                    Inst::CallNativeWait { .. } => continue,
                    inst => panic!("{inst:?} waits in an example"),
                };
                let done = Answer {
                    waits: 1,
                    reply: Reply::Values(Vec::new()),
                };
                script.savepoints.push((mark, done));
            }
            CaseRun {
                run: run.clone(),
                script,
            }
        };
        Case {
            name: e.name.into(),
            image: e.image.clone(),
            entry: e.entry,
            runs: e.runs.iter().map(run).collect(),
        }
    }
}

/// With what a case is written: the text of [`ryo_ir::text`], in which
///
/// - `$name` stands for the index of what the kit knows by that name, and a
///   function has its own from its first line: `fn $twice function @1:0 …`;
/// - `$12`, `$-1`, `$1.5` (a `decimal`), `$1.5f` (a `float`), `$true` and
///   `$"text"` are constants;
/// - `@3:4` is a place in the one file.
///
/// The types that are built in have their names, and so have a few others:
/// see [`Kit::new`].
pub struct Kit {
    name: String,
    image: ImageBuilder,
    names: BTreeMap<String, String>,
    text: String,
    runs: Vec<Draft>,
}

/// A run whose waits are known by their places only.
pub struct Draft {
    run: Run,
    waits: Vec<(Pos, u64, Option<SignalKind>)>,
    script: Script,
}

impl Kit {
    /// A kit with the built-in types and these: `$strs` and `$ints` are
    /// lists, `$counts` is `map<str, int>`, `$pair` a record of `name: str`
    /// and `count: int`, `$oops` an error with the field `what: str` and
    /// `$other` one without fields.
    pub fn new(name: &str) -> Kit {
        let mut image = ImageBuilder::new([0; 32]);
        image.add_file(format!("src/{name}.ryo"));
        let mut kit = Kit {
            name: name.into(),
            image,
            names: BTreeMap::new(),
            text: String::new(),
            runs: Vec::new(),
        };
        for (name, ty) in [
            ("bool", TypeId::BOOL),
            ("int", TypeId::INT),
            ("decimal", TypeId::DECIMAL),
            ("float", TypeId::FLOAT),
            ("str", TypeId::STR),
            ("bytes", TypeId::BYTES),
            ("time", TypeId::TIME),
            ("date", TypeId::DATE),
            ("duration", TypeId::DURATION),
            ("any_error", TypeId::ERROR),
        ] {
            kit.names.insert(name.into(), ty.to_string());
        }
        let (int, str) = (TyRef::of(TypeId::INT), TyRef::of(TypeId::STR));
        kit.ty("strs", Kind::List { elem: str });
        kit.ty("ints", Kind::List { elem: int });
        kit.ty(
            "counts",
            Kind::Map {
                key: str,
                value: int,
            },
        );
        let fields = [FieldDecl::new("name", str), FieldDecl::new("count", int)];
        kit.record("pair", &fields);
        kit.error("oops", &[FieldDecl::new("what", str)], None);
        kit.error("other", &[], Some("something else"));
        kit
    }

    /// Adds a type.
    pub fn ty(&mut self, name: &str, kind: Kind) -> TypeId {
        let id = self.image.add_type(name, kind);
        self.know(name, id);
        id
    }

    /// Adds a record.
    pub fn record(&mut self, name: &str, fields: &[FieldDecl]) -> TypeId {
        let kind = Kind::Record {
            fields: fields.into(),
            row_of: None,
        };
        self.ty(name, kind)
    }

    /// Adds an error with the status 400.
    pub fn error(&mut self, name: &str, fields: &[FieldDecl], message: Option<&str>) -> TypeId {
        let kind = Kind::Error {
            status: 400,
            fields: fields.into(),
            default_message: message.unwrap_or_default().into(),
        };
        self.ty(name, kind)
    }

    /// Adds an enum with cases that have fields, and each case under
    /// `enum.case`.
    pub fn sum(&mut self, name: &str, cases: &[(&str, &[FieldDecl])]) -> TypeId {
        let parent = self.image.reserve_type();
        let ids = cases.iter().enumerate().map(|(i, (case, fields))| {
            let kind = Kind::Case {
                parent,
                index: i as u32,
                fields: (*fields).into(),
            };
            let name = format!("{name}.{case}");
            let id = self.image.add_type(name.clone(), kind);
            self.names.insert(name, id.to_string());
            id
        });
        let kind = Kind::Enum {
            cases: ids.collect(),
        };
        self.image.define_type(parent, name, kind);
        self.know(name, parent);
        parent
    }

    /// Adds the type of the ids of a table.
    pub fn id(&mut self, name: &str, table: &str, key: IdKey) -> TypeId {
        let table = table.into();
        self.ty(name, Kind::Id { table, key })
    }

    /// Adds a function type without parameters, and an environment of it
    /// with nothing captured, as `name.env`.
    pub fn function(&mut self, name: &str, result: Ret) -> TypeId {
        let kind = Kind::Function {
            params: [].into(),
            result,
        };
        let function = self.ty(name, kind);
        let captures = [].into();
        self.ty(&format!("{name}.env"), Kind::Closure { function, captures });
        function
    }

    /// Adds `name`: what function values of the type `function` are if they
    /// capture all this.
    pub fn env(&mut self, name: &str, function: &str, captures: &[(&str, &str)]) -> TypeId {
        let function = self.ty_ref(function).ty;
        let captures = captures.iter().map(|(name, ty)| {
            let ty = self.ty_ref(ty);
            FieldDecl::new(*name, ty)
        });
        let captures = captures.collect();
        self.ty(name, Kind::Closure { function, captures })
    }

    /// Adds the constant `f_value`: the function `f` as a function value of an
    /// environment without captures.
    pub fn value_of(&mut self, f: &str, env: &str) -> ConstId {
        let (id, env) = (self.func(f), self.ty_ref(env));
        self.constant(&format!("{f}_value"), env, ConstValue::Function(id))
    }

    /// Adds a native.
    pub fn native(&mut self, name: &str, decl: NativeDecl) {
        let id = self.image.add_native(decl);
        self.know(name, id);
    }

    fn know(&mut self, name: &str, id: impl ToString) {
        let before = self.names.insert(name.into(), id.to_string());
        assert_eq!(before, None, "`{name}` is there twice");
    }

    /// Adds a constant.
    pub fn constant(&mut self, name: &str, ty: impl Into<TyRef>, value: ConstValue) -> ConstId {
        let id = self.image.add_constant(Constant::new(ty, value));
        self.know(name, id);
        id
    }

    /// Adds a constant that is a list of these.
    pub fn list(&mut self, name: &str, ty: &str, items: &str) -> ConstId {
        let items = self.ids(items).into();
        let ty = self.ty_ref(ty);
        self.constant(name, ty, ConstValue::List(items))
    }

    /// Adds a constant that is a map: a key, its value, the next key.
    pub fn map(&mut self, name: &str, ty: &str, entries: &str) -> ConstId {
        let all = self.ids(entries);
        let entries = all.chunks(2).map(|e| (e[0], e[1])).collect();
        let ty = self.ty_ref(ty);
        self.constant(name, ty, ConstValue::Map(entries))
    }

    /// Adds a constant that is a record, a case or an error. `-` is an
    /// absent field.
    pub fn object(&mut self, name: &str, ty: &str, fields: &str) -> ConstId {
        let fields = pieces(fields)
            .into_iter()
            .map(|p| (p != "-").then(|| self.one(p)))
            .collect();
        let ty = self.ty_ref(ty);
        self.constant(name, ty, ConstValue::Object(fields))
    }

    /// Adds a pattern.
    pub fn pattern(&mut self, name: &str, text: &str) {
        let id = self.image.add_pattern(text);
        self.know(name, id);
    }

    /// Adds a plan.
    pub fn plan(&mut self, name: &str, kind: u32, params: &str, results: &str, waits: bool) {
        let mut types = |list: &str| pieces(list).into_iter().map(|t| self.ty_ref(t)).collect();
        let sig = PlanSig {
            params: types(params),
            results: types(results),
            waits,
        };
        let id = self.image.add_plan(sig, kind, b"a plan");
        self.know(name, id);
    }

    /// Adds a `let` whose initialiser is this function.
    pub fn top_let(&mut self, name: &str, ty: &str, init: &str) {
        let (ty, init) = (self.ty_ref(ty), self.func(init));
        let id = self.image.add_let(name, ty, init);
        self.know(name, id);
    }

    /// Adds a context, whose body is this function.
    pub fn context(&mut self, name: &str, ty: &str, body: Option<&str>) -> ContextId {
        let ty = self.ty_ref(ty);
        let body = body.map(|f| self.func(f));
        let id = self.image.add_context(name, ty, body);
        self.know(name, id);
        id
    }

    /// Adds functions. Those that are called stand in the same text or in one
    /// before.
    pub fn code(&mut self, text: &str) -> &mut Kit {
        for line in text.lines().filter_map(|l| l.trim().strip_prefix("fn $")) {
            let (name, rest) = line.split_once(' ').expect("the kind of a function");
            let rest = self.resolve(rest);
            let id = self.image.declare(signature(&rest));
            self.know(name, id);
        }
        for line in text.lines() {
            if let Some(line) = line.trim().strip_prefix("fn $") {
                let (name, rest) = line.split_once(' ').expect("the kind of a function");
                let (id, rest) = (self.names[name].clone(), self.resolve(rest));
                let rest = rest.replacen("@ src0", "src0", 1);
                self.text.push_str(&format!("fn {id} \"{name}\" {rest}\n"));
            } else {
                let line = self.resolve(line);
                self.text.push_str(&line);
                self.text.push('\n');
            }
        }
        self
    }

    /// Replaces what a `$` or an `@` begins.
    fn resolve(&mut self, text: &str) -> String {
        let text = text.split(';').next().expect("a line");
        let mut out = String::new();
        let mut rest = text;
        while let Some(i) = rest.find(['$', '@']) {
            out.push_str(&rest[..i]);
            let from = &rest[i + 1..];
            if rest[i..].starts_with('@') {
                out.push_str("@ src0:");
                rest = from;
                continue;
            }
            let len = match from.strip_prefix('"') {
                Some(quoted) => quoted.find('"').expect("the end of a text") + 2,
                None => {
                    let part = |c: char| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '-');
                    let len = from.find(|c| !part(c)).unwrap_or(from.len());
                    // Behind a name `.0` is a field.
                    let name = from.starts_with(|c: char| c.is_ascii_alphabetic());
                    let mut dots = from[..len].match_indices('.').map(|(i, _)| i);
                    let digit = |i: &usize| from[i + 1..].starts_with(|c: char| c.is_ascii_digit());
                    dots.find(|i| name && digit(i)).unwrap_or(len)
                }
            };
            let id = self.index(&from[..len]);
            out.push_str(&id);
            rest = &from[len..];
        }
        out.push_str(rest);
        out
    }

    /// The index of a name, or of the constant that it writes.
    fn index(&mut self, name: &str) -> String {
        if let Some(id) = self.names.get(name) {
            return id.clone();
        }
        let constant = if let Some(text) = name.strip_prefix('"') {
            let text = text.strip_suffix('"').expect("the end of a text");
            Constant::new(TypeId::STR, ConstValue::Str(text.into()))
        } else if let Ok(b) = name.parse() {
            Constant::new(TypeId::BOOL, ConstValue::Bool(b))
        } else if let Ok(n) = name.parse() {
            Constant::new(TypeId::INT, ConstValue::Int(n))
        } else if let Some(f) = name.strip_suffix('f').and_then(|f| f.parse::<f64>().ok()) {
            Constant::new(TypeId::FLOAT, ConstValue::Float(f.to_bits()))
        } else if let Some(d) = decimal(name) {
            Constant::new(TypeId::DECIMAL, ConstValue::Decimal(d))
        } else {
            panic!("nothing is called `{name}` in `{}`", self.name);
        };
        let id = self.image.add_constant(constant).to_string();
        self.names.insert(name.into(), id.clone());
        id
    }

    /// The constant that is written so.
    pub fn one(&mut self, text: &str) -> ConstId {
        let id = self.resolve(text);
        let number = id.strip_prefix('k').and_then(|n| n.parse().ok());
        ConstId(number.unwrap_or_else(|| panic!("`{text}` is no constant")))
    }

    /// The constants of a list.
    pub fn ids(&mut self, list: &str) -> Vec<ConstId> {
        pieces(list).into_iter().map(|p| self.one(p)).collect()
    }

    /// The function of this name.
    pub fn func(&self, name: &str) -> FuncId {
        let id = self.names[name.trim_start_matches('$')].strip_prefix('f');
        FuncId(id.and_then(|n| n.parse().ok()).expect("a function"))
    }

    /// The type that is written so, `$int?`.
    pub fn ty_ref(&mut self, text: &str) -> TyRef {
        let text = self.resolve(text);
        written_type(&text)
    }

    /// Adds a run of the function `it`: `args => end`, where an end is
    /// constants, or `error $e 3:4`, `fault index 3:4`, `signal cancel`.
    pub fn run(&mut self, about: &'static str, what: &str) -> &mut Draft {
        let (args, end) = what.split_once("=>").expect("an end");
        let args = self.ids(args);
        let end = match self.fails(end.trim()) {
            Some(fails) => End::Failed(fails),
            None => End::Done(self.ids(end)),
        };
        self.runs.push(Draft {
            run: Run {
                about,
                args,
                end,
                logged: Vec::new(),
                waits: Vec::new(),
            },
            waits: Vec::new(),
            script: Script::default(),
        });
        self.runs.last_mut().expect("the run just added")
    }

    /// The failure that is written so.
    pub fn fails(&mut self, text: &str) -> Option<Fails> {
        let words: Vec<_> = text.split_whitespace().collect();
        Some(match words[..] {
            ["error", error, at] => Fails::Error {
                error: self.one(error),
                at: place(at),
            },
            ["fault", kind, at] => Fails::Fault {
                kind: fault_kind(kind),
                at: place(at),
            },
            ["signal", signal] => Fails::Signal(signal_kind(signal)),
            _ => return None,
        })
    }

    /// The answer that is written so: values, `error $e`, `fault index` or
    /// `query $rows`, and before that `after 2:` if it waits.
    pub fn answer(&mut self, text: &str) -> Answer {
        let (waits, text) = match text.trim().strip_prefix("after ") {
            Some(rest) => {
                let (n, text) = rest.split_once(':').expect("an answer");
                (n.trim().parse().expect("a number"), text)
            }
            None => (0, text),
        };
        let words: Vec<_> = text.split_whitespace().collect();
        let reply = match words[..] {
            ["error", error] => Reply::Error(self.one(error)),
            ["fault", kind] => Reply::Fault(fault_kind(kind)),
            ["query", ty] => Reply::Query(self.ty_ref(ty).ty),
            _ => Reply::Values(self.ids(text)),
        };
        Answer { waits, reply }
    }

    /// `counted` if values of this type are objects, or nothing.
    fn hold(&mut self, ty: &str, counted: &'static str) -> &'static str {
        let ty = self.ty_ref(ty).ty;
        match self.image.types().repr(ty) {
            Some(Repr::Ref) => counted,
            _ => "",
        }
    }

    /// The case. The runs call the function `it`.
    pub fn finish(mut self) -> Case {
        let made = assemble(&self.text, &self.image);
        let made = made.unwrap_or_else(|e| panic!("{}: {e}\n{}", self.name, self.text));
        for (id, f) in made {
            self.image.define(id, f);
        }
        let entry = self.func("it");
        let names = &self.names;
        let image = self.image.finish();
        let image = image.unwrap_or_else(|e| panic!("{}: {e}\n{names:?}", self.name));
        let runs = self.runs.into_iter().map(|draft| {
            let Draft {
                mut run,
                waits,
                script,
            } = draft;
            let wait = |(pos, steps, signal)| wait(&image, pos, steps, signal);
            run.waits = waits.into_iter().map(wait).collect();
            CaseRun { run, script }
        });
        Case {
            name: self.name,
            entry,
            runs: runs.collect(),
            image,
        }
    }
}

impl Draft {
    /// It logs this failure, after the others.
    pub fn log(&mut self, fails: Fails) -> &mut Draft {
        self.run.logged.push(fails);
        self
    }

    /// It waits at this place, after so many steps, and after the other
    /// waits.
    pub fn wait(&mut self, at: &str, steps: u64) -> &mut Draft {
        self.waits.push((place(at), steps, None));
        self
    }

    /// It waits as in [`Draft::wait`], and a signal comes meanwhile.
    pub fn wait_for(&mut self, at: &str, steps: u64, signal: SignalKind) -> &mut Draft {
        self.script.at_waits.push((self.waits.len(), signal));
        self.waits.push((place(at), steps, Some(signal)));
        self
    }

    /// The runtime does this.
    pub fn given(&mut self, change: impl FnOnce(&mut Script)) -> &mut Draft {
        change(&mut self.script);
        self
    }
}

/// A case of one instruction: a function that takes values of the types
/// `from`, executes `line` with them in `r0` and so on, and returns `r9`, of
/// the type `to`. Arguments are borrowed.
fn small(name: &str, from: &str, to: &str, line: &str, runs: &[(&'static str, &str)]) -> Case {
    small_with(Kit::new(name), from, to, line, runs)
}

/// The same with a kit that has more in it.
fn small_with(
    mut kit: Kit,
    from: &str,
    to: &str,
    line: &str,
    runs: &[(&'static str, &str)],
) -> Case {
    let from = pieces(from);
    let mut code = String::from("fn $it function @1:0 direct (");
    let params: Vec<_> = from.iter().map(|t| format!("{t} borrow")).collect();
    code.push_str(&format!("{}) -> ({to})\n", params.join(", ")));
    for i in 0..9 {
        // The registers that `line` does not use are there all the same, so
        // that the result is always the tenth.
        let ty = from.get(i).copied().unwrap_or("$bool");
        code.push_str(&format!("r{i}: {}{ty}\n", kit.hold(ty, "ref ")));
    }
    let ending = "return (r9)";
    code.push_str(&format!(
        "r9: {}{to}\nb0:\n{line}\n{ending}\n",
        kit.hold(to, "own ")
    ));
    kit.code(&code);
    for (about, what) in runs {
        kit.run(about, what);
    }
    kit.finish()
}

/// The wait at the first site of the image that stands at this place and can
/// wait.
fn wait(image: &Image, pos: Pos, steps: u64, signal: Option<SignalKind>) -> Wait {
    for (i, f) in image.functions().iter().enumerate() {
        for (j, s) in f.sites().iter().enumerate() {
            if let (true, Some(live)) = (s.pos == pos, s.wait) {
                return Wait {
                    func: FuncId(i as u32),
                    site: SiteId(j as u32),
                    live: f.live().to_vec(live as usize),
                    steps,
                    signal,
                };
            }
        }
    }
    panic!("nothing waits at {pos:?}");
}

/// The parts of a list with commas, of which none is in a text.
fn pieces(list: &str) -> Vec<&str> {
    let mut quoted = false;
    let parts = list.split(|c| {
        quoted ^= c == '"';
        c == ',' && !quoted
    });
    parts.map(str::trim).filter(|p| !p.is_empty()).collect()
}

/// A place, `3:4`.
fn place(text: &str) -> Pos {
    let (line, column) = text.split_once(':').expect("a line and a column");
    let number = |n: &str| n.parse().expect("a number");
    Pos::new(SourceId(0), number(line), number(column))
}

fn fault_kind(name: &str) -> FaultKind {
    let found = FaultKind::ALL.into_iter().find(|k| k.name() == name);
    found.unwrap_or_else(|| panic!("no fault is called `{name}`"))
}

fn signal_kind(name: &str) -> SignalKind {
    match name {
        "cancel" => SignalKind::Cancel,
        "deadline" => SignalKind::Deadline,
        "retry" => SignalKind::Retry,
        _ => panic!("no signal is called `{name}`"),
    }
}

/// `1.5` in units of 10⁻¹⁸.
fn decimal(text: &str) -> Option<i128> {
    let (whole, part) = text.split_once('.')?;
    let digits = format!("{whole}{part:0<18}");
    (part.len() <= 18).then(|| digits.parse().ok()).flatten()
}

/// `t4` or `t4?`.
fn written_type(text: &str) -> TyRef {
    let number = text.trim_start_matches('t').trim_end_matches('?').parse();
    TyRef {
        ty: TypeId(number.unwrap_or_else(|_| panic!("`{text}` is no type"))),
        nullable: text.ends_with('?'),
    }
}

/// The signature in the first line of a function, behind its name.
fn signature(line: &str) -> Signature {
    let list = |text: &str| -> Vec<String> {
        let text = text.trim().trim_start_matches('(').trim_end_matches(')');
        pieces(text).into_iter().map(Into::into).collect()
    };
    let (head, results) = line.split_once("->").expect("results");
    let (head, params) = head.split_once('(').expect("parameters");
    let params = list(params).into_iter().map(|p| {
        let (ty, pass) = p.split_once(' ').expect("`borrow` or `move`");
        match pass.trim() {
            "move" => Param::moved(written_type(ty)),
            _ => Param::borrowed(written_type(ty)),
        }
    });
    let results = list(results).into_iter().map(|t| written_type(&t));
    let (params, results): (Vec<_>, Vec<_>) = (params.collect(), results.collect());
    if head.trim().ends_with("suspending") {
        Signature::suspending(params, results)
    } else {
        Signature::direct(params, results)
    }
}
