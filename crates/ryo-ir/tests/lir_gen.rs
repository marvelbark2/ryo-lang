//! Programs made at random, for the tests that need many. It has no tests of
//! its own: `lir_tables.rs` and `image_programs.rs` have it as a module.
//!
//! A program is a tree of statements, which is lowered as a front end would
//! do it: a variable has a register that is always full, what can fail
//! writes to a fresh register before the variable changes, and whoever
//! leaves a scope gives back what it holds. So every one is well formed, and
//! the builder must take it.
#![allow(dead_code)]

use proptest::collection::vec;
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};
use ryo_ir::image::{ConstValue, Constant, Image, ImageBuilder};
use ryo_ir::lir::abi::{CallTypes, FaultKind, NativeDecl, NativeParam, ResultShape, ValueOf};
use ryo_ir::lir::builder::{BuildError, FuncBuilder};
use ryo_ir::lir::func::{FuncKind, HandlerKind, Param, Pos, Signature};
use ryo_ir::lir::id::{BlockId, ConstId, FieldId, FuncId, NativeId, Reg, SourceId, TypeId};
use ryo_ir::lir::inst::Inst;
use ryo_ir::lir::operand::{CheckMode, FieldInit, Step, TextPart};
use ryo_ir::lir::reg::{RegType, Use};
use ryo_ir::lir::ty::{FieldDecl, Kind, TyRef};
use ryo_ir::lir::wire::List;

/// A statement. A number names a variable, or something else, by its rest.
#[derive(Clone, Debug)]
pub enum Stmt {
    /// `ints[a] = ints[b] op ints[c]`
    Math(u8, u8, u8, u8),
    /// `texts[a] = "{ints[b]}{texts[c]}"`
    Text(u8, u8, u8),
    /// `texts[a] = texts[b]`
    Assign(u8, u8),
    /// `names.push(texts[a])`
    Push(u8),
    /// `pair.name = texts[a]`, or the whole record anew
    Store(u8, bool),
    /// `ints[a] = names[ints[b]].len()`
    Index(u8, u8),
    /// `names.push(texts[c])`, after an element was borrowed from the list,
    /// `names[ints[b]]`. If it fails, a handler reads the element,
    /// `ints[a] = item.len()`, and goes on or fails too
    Grow(u8, u8, u8, bool),
    /// `item = own[ints[b]]`, where `own` is one more name of the list, and
    /// `ints[c] * ints[c]`. If that fails, a handler gives `own` the list
    /// anew, reads `ints[a] = item.len()`, and goes on or fails too. It
    /// borrows `item` anew before that, or the program is wrong
    Renew(u8, u8, u8, bool, Borrows),
    If(u8, u8, Vec<Stmt>, Vec<Stmt>),
    While(u8, u8, Vec<Stmt>),
    /// `for name in names`
    For(Vec<Stmt>),
    /// `{ … } catch { … }`, whose arms take faults or not, or take nothing
    /// if a condition fails
    Try(bool, Option<u8>, Vec<Stmt>, Vec<Stmt>),
    /// The first with the second deferred until its end
    Defer(Vec<Stmt>, Vec<Stmt>),
    /// `texts[a] = f(…)`
    Call(u8, u8),
    Sleep,
    Break,
    Continue,
    Return(u8),
    Throw(u8),
    Fault,
}

/// Whether a handler borrows anew from an owner that it has filled anew.
/// Only [`Borrows::Anew`] is ever made at random.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Borrows {
    Anew,
    Not,
}

/// A function: whether it can wait, whether it takes its text as its own,
/// and its body.
#[derive(Clone, Debug)]
pub struct Func {
    pub suspending: bool,
    pub moves: bool,
    pub body: Vec<Stmt>,
}

pub type Program = Vec<Func>;

fn stmt() -> impl Strategy<Value = Stmt> {
    use Stmt::*;
    let n = any::<u8>;
    let leaf = prop_oneof![
        3 => (n(), n(), n(), n()).prop_map(|(a, b, c, d)| Math(a, b, c, d)),
        3 => (n(), n(), n()).prop_map(|(a, b, c)| Text(a, b, c)),
        2 => (n(), n()).prop_map(|(a, b)| Assign(a, b)),
        2 => n().prop_map(Push),
        2 => (n(), any::<bool>()).prop_map(|(a, b)| Store(a, b)),
        2 => (n(), n()).prop_map(|(a, b)| Index(a, b)),
        2 => (n(), n(), n(), any::<bool>()).prop_map(|(a, b, c, d)| Grow(a, b, c, d)),
        2 => (n(), n(), n(), any::<bool>())
            .prop_map(|(a, b, c, d)| Renew(a, b, c, d, Borrows::Anew)),
        3 => (n(), n()).prop_map(|(a, b)| Call(a, b)),
        2 => Just(Sleep),
        1 => Just(Break),
        1 => Just(Continue),
        1 => n().prop_map(Return),
        1 => n().prop_map(Throw),
        1 => Just(Fault),
    ];
    leaf.prop_recursive(5, 60, 6, move |inner| {
        let block = || vec(inner.clone(), 0..6);
        prop_oneof![
            (n(), n(), block(), block()).prop_map(|(a, b, x, y)| If(a, b, x, y)),
            (n(), n(), block()).prop_map(|(a, b, x)| While(a, b, x)),
            block().prop_map(For),
            (any::<bool>(), any::<Option<u8>>(), block(), block())
                .prop_map(|(a, b, x, y)| Try(a, b, x, y)),
            (block(), block()).prop_map(|(x, y)| Defer(x, y)),
        ]
    })
}

pub fn program() -> impl Strategy<Value = Program> {
    let func = (any::<bool>(), any::<bool>(), vec(stmt(), 0..10));
    let func = func.prop_map(|(suspending, moves, body)| Func {
        suspending,
        moves,
        body,
    });
    vec(func, 1..4)
}

/// Calls `f` with 400 programs and their images, on four threads. One that
/// fails is made smaller and shown. A program has a few hundred statements
/// at most, so this takes seconds, also without optimisation.
pub fn for_each_program(f: impl Fn(&Program, &Image) + Sync) {
    let run = || {
        let config = Config {
            cases: 100,
            failure_persistence: None,
            ..Config::default()
        };
        let result = TestRunner::new(config).run(&program(), |p| {
            f(&p, &image(&p));
            Ok(())
        });
        if let Err(e) = result {
            panic!("{e}");
        }
    };
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(run);
        }
    });
}

/// What the functions of a program name.
struct Names {
    file: SourceId,
    list: TypeId,
    pair: TypeId,
    error: TypeId,
    zero: ConstId,
    one: ConstId,
    before: ConstId,
    empty: ConstId,
    pause: ConstId,
    sleep: NativeId,
    funcs: Vec<(FuncId, Signature, bool)>,
}

/// The image of a program.
pub fn image(p: &Program) -> Image {
    try_image(p).unwrap_or_else(|e| panic!("{e}"))
}

/// The image of a program, or why one of its functions is refused.
pub fn try_image(p: &Program) -> Result<Image, BuildError> {
    let mut b = ImageBuilder::new([7; 32]);
    let str = TyRef::of(TypeId::STR);
    let file = b.add_file("src/program.ryo");
    let list = b.add_type("[str]", Kind::List { elem: str });
    let fields = [
        FieldDecl::new("name", str),
        FieldDecl::new("count", TypeId::INT),
    ];
    let pair = b.add_type(
        "Pair",
        Kind::Record {
            fields: fields.into(),
            row_of: None,
        },
    );
    let error = b.add_type(
        "Bad",
        Kind::Error {
            status: 400,
            fields: [FieldDecl::new("what", str)].into(),
            default_message: "Bad".into(),
        },
    );
    let mut int = |n| b.add_constant(Constant::new(TypeId::INT, ConstValue::Int(n)));
    let (zero, one, before) = (int(0), int(1), int(-1));
    let empty = b.add_constant(Constant::new(str, ConstValue::Str("".into())));
    let pause = b.add_constant(Constant::new(TypeId::DURATION, ConstValue::Duration(5)));
    let sleep = b.add_native(NativeDecl {
        symbol: "std_turns_sleep".into(),
        params: [NativeParam::ordinary(ValueOf::fixed(TypeId::DURATION))].into(),
        result: ResultShape::Void,
        waits: true,
    });
    let funcs = p.iter().map(|f| {
        let text = if f.moves {
            Param::moved(str)
        } else {
            Param::borrowed(str)
        };
        let params = [Param::borrowed(TypeId::INT), text];
        let sig = if f.suspending {
            Signature::suspending(params, [str])
        } else {
            Signature::direct(params, [str])
        };
        (b.declare(sig.clone()), sig, f.moves)
    });
    let names = Names {
        file,
        list,
        pair,
        error,
        zero,
        one,
        before,
        empty,
        pause,
        sleep,
        funcs: funcs.collect(),
    };
    for (i, func) in p.iter().enumerate() {
        let (id, sig, _) = &names.funcs[i];
        let kind = FuncKind::Function;
        let pos = Pos::new(file, i as u32, 3);
        let f = FuncBuilder::new(&b, format!("f{i}"), kind, pos, sig.clone());
        let f = Lower::run(f, &names, func);
        let f = f.finish(&b)?;
        b.define(*id, f);
    }
    Ok(b.finish().unwrap_or_else(|e| panic!("{e}")))
}

/// What a scope holds that is given back when it is left, and where `break`
/// and `continue` lead.
struct Scope {
    owned: Option<Reg>,
    /// The code deferred until its end.
    deferred: Option<Vec<Stmt>>,
    /// Around the scope, for what leaves it.
    handler: Option<ryo_ir::lir::id::HandlerId>,
    exits: Option<(BlockId, BlockId)>,
}

struct Lower<'a> {
    f: FuncBuilder,
    n: &'a Names,
    suspending: bool,
    ints: [Reg; 3],
    texts: [Reg; 3],
    names: Reg,
    pair: Reg,
    scopes: Vec<Scope>,
    handler: Option<ryo_ir::lir::id::HandlerId>,
    /// Deferred code has no `break`, `continue` or `return` out of it.
    deferred: bool,
    line: u32,
}

impl Lower<'_> {
    fn run(mut f: FuncBuilder, n: &Names, func: &Func) -> FuncBuilder {
        let (int, str) = (TypeId::INT, TypeId::STR);
        let (first, given) = (f.param(0), f.param(1));
        let ints = [(); 3].map(|()| f.plain(int));
        let texts = [(); 3].map(|()| f.owned(str));
        let (names, pair) = (f.owned(n.list), f.owned(n.pair));
        let mut l = Lower {
            f,
            n,
            suspending: func.suspending,
            ints,
            texts,
            names,
            pair,
            scopes: Vec::new(),
            handler: None,
            deferred: false,
            line: 0,
        };
        l.push(Inst::Copy {
            dst: ints[0],
            src: first,
        });
        for (r, value) in [(ints[1], n.one), (ints[2], n.zero)] {
            l.push(Inst::Const { dst: r, value });
        }
        // The one that takes the text is the last.
        for r in texts.into_iter().rev() {
            l.push(if func.moves && r == texts[0] {
                Inst::Move { dst: r, src: given }
            } else {
                Inst::Retain { dst: r, src: given }
            });
        }
        l.push(Inst::NewList {
            dst: names,
            items: List::EMPTY,
        });
        let name = l.copy_of(texts[1]);
        l.push(Inst::NewObject {
            dst: pair,
            ty: n.pair,
            fields: List::of(&[FieldInit::Value(name), FieldInit::Value(ints[1])]),
        });
        l.block(&func.body);
        l.leave(texts[2]);
        l.f
    }

    fn push(&mut self, inst: Inst<'_>) {
        // Only a site has a position, and each has another one.
        self.line += 1;
        let pos = Pos::new(self.n.file, self.line / 3, self.line % 40);
        self.f.at(pos);
        self.f.push(inst);
    }

    /// A new owned register with a count of a text.
    fn copy_of(&mut self, src: Reg) -> Reg {
        let dst = self.f.owned(TypeId::STR);
        self.push(Inst::Retain { dst, src });
        dst
    }

    fn release(&mut self, value: Reg) {
        self.push(Inst::Release { value });
    }

    /// The variable `r` gets what is in `src`.
    fn assign(&mut self, r: Reg, src: Reg) {
        self.release(r);
        self.push(Inst::Move { dst: r, src });
    }

    fn jump(&mut self, to: BlockId) {
        self.push(Inst::Jump { to });
    }

    fn protect(&mut self, h: Option<ryo_ir::lir::id::HandlerId>) {
        self.handler = h;
        self.f.protect(h);
    }

    fn less(&mut self, a: u8, b: u8) -> Reg {
        let dst = self.f.plain(TypeId::BOOL);
        let (a, b) = (self.int(a), self.int(b));
        self.push(Inst::Lt { dst, a, b });
        dst
    }

    fn int(&self, n: u8) -> Reg {
        self.ints[usize::from(n) % self.ints.len()]
    }

    fn text(&self, n: u8) -> Reg {
        self.texts[usize::from(n) % self.texts.len()]
    }

    /// Begins a block that nothing reaches, for what follows a jump away.
    fn nowhere(&mut self) {
        let b = self.f.block();
        self.f.start(b);
    }

    /// Runs what the scopes from `to` on have deferred and gives back what
    /// they hold, the inner ones first.
    fn end_scopes(&mut self, to: usize) {
        let around = self.handler;
        for i in (to..self.scopes.len()).rev() {
            let deferred = self.scopes[i].deferred.clone();
            let handler = self.scopes[i].handler;
            if let Some(code) = deferred {
                // It runs with the handler that is around its scope.
                self.protect(handler);
                self.deferred_block(&code);
            }
            if let Some(r) = self.scopes[i].owned {
                self.release(r);
            }
        }
        self.protect(around);
    }

    /// Leaves all scopes and returns the text in `r`.
    fn leave(&mut self, r: Reg) {
        // The result is held while deferred code runs, which may fail.
        let result = self.copy_of(r);
        self.end_scopes(0);
        for r in self.texts {
            self.release(r);
        }
        self.release(self.names);
        self.release(self.pair);
        self.push(Inst::Return {
            values: List::of(&[result]),
        });
        self.nowhere();
    }

    fn block(&mut self, code: &[Stmt]) {
        code.iter().for_each(|s| self.stmt(s));
    }

    /// Deferred code: nothing in it leads out of it.
    fn deferred_block(&mut self, code: &[Stmt]) {
        let scopes = std::mem::take(&mut self.scopes);
        let was = std::mem::replace(&mut self.deferred, true);
        self.block(code);
        self.deferred = was;
        self.scopes = scopes;
    }

    fn scoped(&mut self, scope: Scope, code: &[Stmt]) {
        self.scopes.push(scope);
        self.block(code);
        self.scopes.pop();
    }

    fn check(&mut self) {
        self.push(Inst::SignalCheck {
            mode: if self.deferred {
                CheckMode::Hold
            } else {
                CheckMode::Deliver
            },
        });
    }

    fn stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Math(op, dst, a, b) => {
                let (dst, a, b) = (self.int(*dst), self.int(*a), self.int(*b));
                // The variable keeps its value if this fails.
                let new = self.f.plain(TypeId::INT);
                self.push(match op % 3 {
                    0 => Inst::IntAdd { dst: new, a, b },
                    1 => Inst::IntMul { dst: new, a, b },
                    _ => Inst::IntRem { dst: new, a, b },
                });
                self.push(Inst::Copy { dst, src: new });
            }
            Stmt::Text(dst, a, b) => {
                let new = self.f.owned(TypeId::STR);
                let part = |reg| TextPart::Value { reg, places: None };
                self.push(Inst::TextBuild {
                    dst: new,
                    parts: List::of(&[
                        part(self.int(*a)),
                        TextPart::Const(self.n.empty),
                        part(self.text(*b)),
                    ]),
                });
                self.assign(self.text(*dst), new);
            }
            Stmt::Assign(dst, src) => {
                let new = self.copy_of(self.text(*src));
                self.assign(self.text(*dst), new);
            }
            Stmt::Push(text) => {
                let value = self.copy_of(self.text(*text));
                let list = self.names;
                self.push(Inst::ListAppend { list, value });
            }
            Stmt::Store(text, whole) => {
                let name = self.copy_of(self.text(*text));
                if *whole {
                    let new = self.f.owned(self.n.pair);
                    let count = FieldInit::Of {
                        record: self.pair,
                        field: FieldId(1),
                    };
                    self.push(Inst::NewObject {
                        dst: new,
                        ty: self.n.pair,
                        fields: List::of(&[FieldInit::Value(name), count]),
                    });
                    self.assign(self.pair, new);
                } else {
                    self.push(Inst::Store {
                        root: self.pair,
                        path: List::of(&[Step::Field(FieldId(0))]),
                        value: name,
                    });
                }
            }
            Stmt::Index(dst, at) => {
                let item = self.f.borrowed(TypeId::STR, self.names);
                self.push(Inst::ListGet {
                    dst: item,
                    list: self.names,
                    index: self.int(*at),
                    proved: false,
                });
                self.push(Inst::Len {
                    dst: self.int(*dst),
                    value: item,
                });
            }
            Stmt::Grow(dst, at, text, goes_on) => {
                let item = self.f.borrowed(TypeId::STR, self.names);
                self.push(Inst::ListGet {
                    dst: item,
                    list: self.names,
                    index: self.int(*at),
                    proved: false,
                });
                let value = self.copy_of(self.text(*text));
                let [entry, join] = [(); 2].map(|()| self.f.block());
                let failure = self.f.owned(RegType::Failure);
                let kind = HandlerKind::Catch { faults: true };
                let around = self.handler;
                let h = self.f.handler(kind, entry, failure, around);
                self.protect(Some(h));
                let list = self.names;
                self.push(Inst::ListAppend { list, value });
                self.protect(around);
                self.jump(join);
                self.f.start(entry);
                self.push(Inst::Len {
                    dst: self.int(*dst),
                    value: item,
                });
                if *goes_on {
                    self.release(failure);
                    self.jump(join);
                } else {
                    self.push(Inst::Rethrow { failure });
                }
                self.f.start(join);
            }
            Stmt::Renew(dst, at, number, goes_on, borrows) => {
                let own = self.f.owned(self.n.list);
                let item = self.f.borrowed(TypeId::STR, own);
                let fill = Inst::Retain {
                    dst: own,
                    src: self.names,
                };
                let index = self.int(*at);
                let get = Inst::ListGet {
                    dst: item,
                    list: own,
                    index,
                    proved: false,
                };
                self.push(fill);
                self.push(get);
                let [entry, join] = [(); 2].map(|()| self.f.block());
                let failure = self.f.owned(RegType::Failure);
                let kind = HandlerKind::Catch { faults: true };
                let around = self.handler;
                let h = self.f.handler(kind, entry, failure, around);
                self.protect(Some(h));
                let new = self.f.plain(TypeId::INT);
                let n = self.int(*number);
                self.push(Inst::IntMul {
                    dst: new,
                    a: n,
                    b: n,
                });
                self.protect(around);
                self.push(Inst::Len {
                    dst: self.int(*dst),
                    value: item,
                });
                self.jump(join);
                self.f.start(entry);
                self.push(fill);
                if *borrows == Borrows::Anew {
                    self.push(get);
                }
                self.push(Inst::Len {
                    dst: self.int(*dst),
                    value: item,
                });
                if *goes_on {
                    self.release(failure);
                    self.jump(join);
                } else {
                    self.push(Inst::Rethrow { failure });
                }
                self.f.start(join);
                self.release(own);
            }
            Stmt::If(a, b, yes, no) => {
                let cond = self.less(*a, *b);
                let [then, otherwise, join] = [(); 3].map(|()| self.f.block());
                self.push(Inst::Branch {
                    cond,
                    then,
                    otherwise,
                });
                for (at, code) in [(then, yes), (otherwise, no)] {
                    self.f.start(at);
                    self.block(code);
                    self.jump(join);
                }
                self.f.start(join);
            }
            Stmt::While(a, b, code) => {
                let [head, body, end] = [(); 3].map(|()| self.f.block());
                self.jump(head);
                self.f.start(head);
                let cond = self.less(*a, *b);
                self.push(Inst::Branch {
                    cond,
                    then: body,
                    otherwise: end,
                });
                self.f.start(body);
                self.check();
                let scope = Scope {
                    owned: None,
                    deferred: None,
                    handler: self.handler,
                    exits: Some((end, head)),
                };
                self.scoped(scope, code);
                self.jump(head);
                self.f.start(end);
            }
            Stmt::For(code) => {
                let [head, body, end] = [(); 3].map(|()| self.f.block());
                let list = self.f.owned(self.n.list);
                self.push(Inst::Retain {
                    dst: list,
                    src: self.names,
                });
                let at = self.f.plain(TypeId::INT);
                let item = self.f.borrowed(TypeId::STR, list);
                self.push(Inst::Const {
                    dst: at,
                    value: self.n.before,
                });
                self.jump(head);
                self.f.start(head);
                self.push(Inst::ListNext {
                    item,
                    list,
                    at,
                    body,
                    done: end,
                });
                self.f.start(body);
                self.check();
                self.push(Inst::Len {
                    dst: self.ints[2],
                    value: item,
                });
                // `break` and `continue` go to blocks where the list is held.
                let scope = |owned, exits| Scope {
                    owned,
                    deferred: None,
                    handler: self.handler,
                    exits,
                };
                let (outer, inner) = (scope(Some(list), None), scope(None, Some((end, head))));
                self.scopes.push(outer);
                self.scoped(inner, code);
                self.scopes.pop();
                self.jump(head);
                self.f.start(end);
                self.release(list);
            }
            Stmt::Try(faults, only_if, code, arm) => {
                let [entry, other, join] = [(); 3].map(|()| self.f.block());
                let failure = self.f.owned(RegType::Failure);
                let kind = HandlerKind::Catch { faults: *faults };
                let around = self.handler;
                let h = self.f.handler(kind, entry, failure, around);
                self.protect(Some(h));
                self.block(code);
                self.protect(around);
                self.jump(join);
                self.f.start(entry);
                if let Some(n) = only_if {
                    let (cond, then) = (self.less(*n, 1), self.f.block());
                    self.push(Inst::Branch {
                        cond,
                        then,
                        otherwise: other,
                    });
                    self.f.start(then);
                }
                self.release(failure);
                self.block(arm);
                self.jump(join);
                self.f.start(other);
                self.push(Inst::Rethrow { failure });
                self.f.start(join);
            }
            Stmt::Defer(code, last) => {
                let [entry, again, after] = [(); 3].map(|()| self.f.block());
                let first = self.f.owned(RegType::Failure);
                let later = self.f.owned(RegType::Failure);
                let around = self.handler;
                let on = self.f.handler(HandlerKind::Cleanup, entry, first, around);
                let inside = self.f.handler(HandlerKind::Cleanup, again, later, around);
                self.protect(Some(on));
                let scope = |deferred| Scope {
                    owned: None,
                    deferred,
                    handler: around,
                    exits: None,
                };
                self.scoped(scope(Some(last.clone())), code);
                self.protect(around);
                self.deferred_block(last);
                let done = self.f.block();
                self.jump(done);
                // And the same while a failure unwinds.
                self.f.start(entry);
                self.protect(Some(inside));
                self.deferred_block(last);
                self.protect(around);
                self.jump(after);
                self.f.start(again);
                self.push(Inst::JoinFailures {
                    dst: first,
                    earlier: first,
                    later,
                });
                self.jump(after);
                self.f.start(after);
                self.push(Inst::Rethrow { failure: first });
                self.f.start(done);
            }
            Stmt::Call(dst, which) => {
                let n = self.n;
                let (func, sig, moves) = &n.funcs[usize::from(*which) % n.funcs.len()];
                if sig.suspending && !self.suspending {
                    return;
                }
                let new = self.f.owned(TypeId::STR);
                let text = self.text(*which);
                let text = if *moves {
                    Use::take(self.copy_of(text))
                } else {
                    Use::read(text)
                };
                let results = [new];
                let args = [Use::read(self.int(*dst)), text];
                let (results, args) = (List::of(&results), List::of(&args));
                self.push(if sig.suspending || self.suspending && dst % 2 == 0 {
                    Inst::CallWait {
                        results,
                        func: *func,
                        args,
                    }
                } else {
                    Inst::Call {
                        results,
                        func: *func,
                        args,
                    }
                });
                self.assign(self.text(*dst), new);
            }
            Stmt::Sleep => {
                if !self.suspending {
                    return;
                }
                let pause = self.f.plain(TypeId::DURATION);
                self.push(Inst::Const {
                    dst: pause,
                    value: self.n.pause,
                });
                self.push(Inst::CallNativeWait {
                    results: List::EMPTY,
                    native: self.n.sleep,
                    types: CallTypes::NONE,
                    args: List::of(&[Use::read(pause)]),
                });
            }
            Stmt::Break | Stmt::Continue => {
                let loops = self.scopes.iter().rposition(|s| s.exits.is_some());
                let Some(i) = loops else { return };
                let (end, head) = self.scopes[i].exits.unwrap();
                self.end_scopes(i + 1);
                self.jump(if matches!(s, Stmt::Break) { end } else { head });
                self.nowhere();
            }
            Stmt::Return(text) => {
                if !self.deferred {
                    self.leave(self.text(*text));
                }
            }
            Stmt::Throw(text) => {
                let name = self.copy_of(self.text(*text));
                let error = self.f.owned(self.n.error);
                self.push(Inst::NewObject {
                    dst: error,
                    ty: self.n.error,
                    fields: List::of(&[FieldInit::Value(name)]),
                });
                self.push(Inst::Throw { error });
                self.nowhere();
            }
            Stmt::Fault => {
                let message = self.f.lasting(TypeId::STR);
                self.push(Inst::Const {
                    dst: message,
                    value: self.n.empty,
                });
                self.push(Inst::Fault {
                    kind: FaultKind::Internal,
                    message,
                });
                self.nowhere();
            }
        }
    }
}
