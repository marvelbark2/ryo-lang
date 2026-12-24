//! From a function of the image to its [`Body`].
//!
//! It runs once for each function, at its first call. What it relies on is
//! what [`super::Program::new`] was promised, so a register, a block or a
//! type that is not there is a panic and not an error.
//!
//! The instructions are matched without a wildcard, so that a new one does
//! not compile before it is translated.
//!
//! ## Alternatives rejected
//!
//! - **Translating a block when it is first reached**: blocks are short, and
//!   the ops of a branch would have to be patched when its target is there.
//! - **Leaving out what does nothing** (a jump to the next place, a `move` in
//!   a register of its own): the places would no longer be those of the
//!   instructions, by which another back end is compared.

use std::collections::HashMap;

use ryo_ir::lir::abi::{FailureClass, Pass};
use ryo_ir::lir::frame::FrameLayout;
use ryo_ir::lir::func::{Function, Instr};
use ryo_ir::lir::id::{BlockId, ConstId, FieldId, FuncId, HandlerId, Reg, SiteId, TypeId};
use ryo_ir::lir::inst::{Inst, Role};
use ryo_ir::lir::operand::{CheckMode, FieldInit, Step as Path, TextPart};
use ryo_ir::lir::reg::{Hold, RegDecl, RegType, Use};
use ryo_ir::lir::ty::{IdKey, Kind, TyRef, TypeTable};
use ryo_rt::desc::{DescId, DescTable};
use ryo_rt::layout::{Repr, ScalarKind, Slot, Word};
use ryo_rt::signal;

use super::form::*;
use super::forms;
use super::program::{Frozen, Program};

/// The kinds of plans that are run. Any other is no program: the entry of a
/// shape, or what only another plan refers to.
const RUN_KINDS: core::ops::RangeInclusive<u32> = 4..=9;

/// The descriptor of a type: a program's table has them under the same
/// numbers.
pub(super) fn desc(t: TypeId) -> DescId {
    DescId(t.0)
}

/// What a debug build only needs.
const CHECKED: bool = cfg!(debug_assertions);

/// What a set of `n` registers counts for in the room of a function: more than
/// the list and the time to read the map, which both grow with `n` alone. The
/// room goes to small sets first. A failure that finds a dozen registers full
/// would take several times as long if it had to read the map for them. Where
/// hundreds are full, it is their release that takes long, with a list too.
fn reading(n: usize) -> usize {
    n.saturating_add(n.saturating_mul(n) / 64)
}

/// The room of a function for what it writes out of sets that have `most`
/// registers at most. The last set can take more than what is left, so there
/// is no room if one could take several times all of it.
fn room(f: &Function, most: usize) -> usize {
    match ROOM.saturating_mul(f.sites().len()) {
        room if reading(most) <= room.saturating_mul(OVER) => room,
        _ => 0,
    }
}

/// How many times the room of a function one set may take.
const OVER: usize = 4;

/// Translates a function.
pub(super) fn translate(program: &Program<'_>, func: FuncId) -> Body {
    let f = program
        .image()
        .function(func)
        .expect("a function of the image");
    let types = program.image().types();
    let layout = FrameLayout::of(types, f.signature(), f.regs()).expect("types of the image");
    let owned = f.regs().iter().filter(|r| r.hold == Hold::Owned).count();
    let mut t = Translator {
        program,
        f,
        types,
        descs: program.descs(),
        body: Body::empty(func, f.kind(), f.signature().suspending),
        blocks: Vec::new(),
        catches: Vec::new(),
        set: Vec::new(),
        room: room(f, owned),
        room_for_dead: room(f, f.regs().len()),
        prefixes: HashMap::new(),
    };
    t.frame(&layout);
    t.handlers();
    t.code();
    t.body
}

struct Translator<'a, 'f> {
    program: &'a Program<'f>,
    f: &'a Function,
    types: &'a TypeTable,
    descs: &'a DescTable,
    body: Body,
    /// The place of the first instruction of each block.
    blocks: Vec<u32>,
    /// For each handler and each of the three classes of failures: the first
    /// one from it outwards that takes the class.
    catches: Vec<[Option<HandlerId>; 3]>,
    /// The last set of registers read from a map.
    set: Vec<Reg>,
    /// What may still be spent on writing out what is full, and what is dead
    /// in a wait: [`reading`] for each site. With none left no map is read any
    /// more, so both the lists and the time that they take are bounded by the
    /// number of sites.
    room: usize,
    room_for_dead: usize,
    /// The number of the prefix of each type of ids that is written or read.
    prefixes: HashMap<TypeId, u32>,
}

const CLASSES: [FailureClass; 3] = [
    FailureClass::Error,
    FailureClass::Fault,
    FailureClass::Signal,
];

impl Translator<'_, '_> {
    // ---- the frame ----

    fn frame(&mut self, layout: &FrameLayout) {
        let sig = self.f.signature();
        let results = sig.results.iter().enumerate();
        self.body.results = results
            .map(|(i, t)| {
                let at = layout.result(i).expect("a result");
                self.place(at, RegType::Value(*t), false)
            })
            .collect();
        let regs = self.f.regs().iter().enumerate();
        self.body.places = regs
            .map(|(i, r)| {
                let at = layout.reg(Reg(i as u32)).expect("a register");
                self.place(at, r.ty, r.hold == Hold::Owned)
            })
            .collect();
        self.body.words = layout.words();
        self.body.result_words = self.body.results.iter().map(|p| p.words).sum();
        let params = &self.body.places[..sig.params.len()];
        self.body.param_words = params.iter().map(|p| p.words).sum();
        self.body.moved_params = sig
            .params
            .iter()
            .zip(params)
            .filter(|(p, place)| p.pass == Pass::Move && place.is_ref())
            .map(|(_, place)| Release {
                at: place.at,
                what: Counted::Object,
            })
            .collect();
        if CHECKED {
            let places = self.body.places.iter().enumerate();
            let owned = places.filter(|(_, p)| p.owned);
            self.body.owned = owned.map(|(i, p)| (Reg(i as u32), p.at)).collect();
        }
    }

    fn place(&self, at: u32, ty: RegType, owned: bool) -> Place {
        let holds = match ty {
            RegType::Value(t) => self.value(t),
            RegType::Failure => Holds::Failure,
            RegType::Mark => Holds::Mark,
            RegType::Cursor => Holds::Cursor,
            RegType::Reader(_) => Holds::Reader,
        };
        Place {
            at,
            words: ty.words(self.types).expect("a type of the image"),
            holds,
            owned,
        }
    }

    fn value(&self, t: TyRef) -> Holds {
        Holds::Value {
            slot: self.descs[desc(t.ty)].slot(t.nullable),
            ty: desc(t.ty),
        }
    }

    fn decl(&self, r: Reg) -> RegDecl {
        self.f.reg(r).expect("a register of the function")
    }

    fn at(&self, r: Reg) -> u32 {
        self.body.places[r.index()].at
    }

    fn words(&self, r: Reg) -> u32 {
        self.body.places[r.index()].words
    }

    fn ty(&self, r: Reg) -> TyRef {
        self.decl(r).ty.value().expect("a value of the language")
    }

    fn kind(&self, t: TypeId) -> &Kind {
        self.types.kind(t).expect("a type of the image")
    }

    /// What has to be given back of an owned register.
    fn release(&self, r: Reg) -> Release {
        self.body.places[r.index()].release()
    }

    // ---- lists ----

    fn regs(&mut self, regs: impl IntoIterator<Item = Reg>) -> List<R> {
        List::add(&mut self.body.regs, regs.into_iter().map(|r| R(r.0)))
    }

    /// The offsets of every word of these registers, one after the other.
    fn flat(&mut self, regs: impl IntoIterator<Item = Reg>) -> List<u32> {
        let mut words = Vec::new();
        for r in regs {
            let at = self.at(r);
            words.extend(at..at + self.words(r));
        }
        List::add(&mut self.body.offsets, words)
    }

    /// Those of these uses that are moves.
    fn moved(&mut self, uses: impl IntoIterator<Item = Use>) -> List<Release> {
        let moved = uses.into_iter().filter(|u| u.moved);
        let releases: Vec<_> = moved.map(|u| self.release(u.reg)).collect();
        List::add(&mut self.body.releases, releases)
    }

    /// The registers that receive what the runtime answers.
    fn wanted(&mut self, regs: impl IntoIterator<Item = Reg>) -> List<Place> {
        let places: Vec<_> = regs
            .into_iter()
            .map(|r| self.body.places[r.index()])
            .collect();
        List::add(&mut self.body.wanted, places)
    }

    fn path(&mut self, path: ryo_ir::lir::wire::List<'_, Path>, root: Reg) -> List<Step> {
        // The type of the level that a step begins at.
        let mut ty = self.ty(root).ty;
        let mut steps = Vec::with_capacity(path.len());
        for s in path.iter() {
            steps.push(match s {
                Path::Field(FieldId(field)) => {
                    let from = desc(ty);
                    ty = self.types.fields(ty)[field as usize].ty.ty;
                    Step::Field { ty: from, field }
                }
                Path::Index { at, proved } => {
                    if let Kind::List { elem } = self.kind(ty) {
                        ty = elem.ty;
                    }
                    Step::Index {
                        at: self.at(at),
                        proved,
                    }
                }
                Path::Key(r) => Step::Key(R(r.0)),
                Path::Case(case) => {
                    ty = case;
                    Step::Case(desc(case))
                }
            });
        }
        List::add(&mut self.body.steps, steps)
    }

    // ---- failures ----

    fn handlers(&mut self) {
        for h in self.f.handlers() {
            let outer = h.outer.map_or([None; 3], |o| self.catches[o.index()]);
            let me = HandlerId(self.catches.len() as u32);
            self.catches.push(core::array::from_fn(|i| {
                if h.kind.takes(CLASSES[i]) {
                    Some(me)
                } else {
                    outer[i]
                }
            }));
        }
    }

    /// The registers of the set, but for those that are kept.
    fn releases(&mut self, kept: &[Reg]) -> List<Release> {
        let gone = self.set.iter().filter(|r| kept.binary_search(r).is_err());
        let releases: Vec<_> = gone.map(|r| self.release(*r)).collect();
        List::add(&mut self.body.releases, releases)
    }

    /// Writes out what is full at a site, if there is room.
    fn full(&mut self, id: SiteId, catches: &[Option<HandlerId>; 3]) -> Option<Full> {
        if self.room == 0 {
            return None;
        }
        self.f.owned().get(id.index(), &mut self.set);
        self.room = self.room.saturating_sub(reading(self.set.len()));
        let owned = self.releases(&[]);
        let mut given_up = [List::EMPTY; 3];
        for (n, h) in catches.iter().enumerate() {
            let Some(h) = h else { continue };
            // One handler takes several classes with one list.
            let same = catches[..n].iter().position(|c| *c == Some(*h));
            given_up[n] = match same {
                Some(same) => given_up[same],
                None => {
                    // No more than are full, so what is spent covers it.
                    let kept = self.f.kept().to_vec(h.index());
                    self.releases(&kept)
                }
            };
        }
        Some(Full { owned, given_up })
    }

    /// The words that a wait leaves without a use, if there is room.
    fn dead(&mut self, id: SiteId, wait: u32) -> Option<List<u32>> {
        if self.room_for_dead == 0 {
            return None;
        }
        let regs = self.f.regs().len();
        self.room_for_dead = self.room_for_dead.saturating_sub(reading(regs));
        self.f.owned().get(id.index(), &mut self.set);
        let live = self.f.live().to_vec(wait as usize);
        let dead: Vec<u32> = (0..regs as u32)
            .map(Reg)
            .filter(|r| self.set.binary_search(r).is_err() && live.binary_search(r).is_err())
            .flat_map(|r| self.at(r)..self.at(r) + self.words(r))
            .collect();
        Some(List::add(&mut self.body.offsets, dead))
    }

    fn site(&mut self, id: SiteId, place: u32, i: &Instr<'_>) -> Site {
        let site = *self.f.site(id).expect("a site of the function");
        let catches = site.handler.map_or([None; 3], |h| self.catches[h.index()]);
        let results = match i.inst {
            Inst::Call { results, .. }
            | Inst::CallWait { results, .. }
            | Inst::CallValue { results, .. } => self.flat(results.iter()),
            Inst::ContextGet { dst, .. } | Inst::ContextGetWait { dst, .. } => self.flat([dst]),
            _ => List::EMPTY,
        };
        Site {
            place,
            pos: site.pos,
            waits: site.wait.is_some(),
            catches,
            results,
            full: self.full(id, &catches),
            moved: match CHECKED {
                true => self.gives(i),
                false => List::EMPTY,
            },
            dead: match site.wait {
                Some(wait) if CHECKED => self.dead(id, wait),
                _ => None,
            },
        }
    }

    /// The owned registers that an instruction moves, by their first words.
    fn gives(&mut self, i: &Instr<'_>) -> List<u32> {
        let mut moved = Vec::new();
        i.inst.for_each_reg(|r, role, _| {
            let owned = self.body.places[r.index()].owned;
            if role == Role::Move || role == Role::Take && owned {
                moved.push(self.at(r));
            }
        });
        List::add(&mut self.body.offsets, moved)
    }

    // ---- code ----

    fn code(&mut self) {
        let f = self.f;
        let blocks = || (0..f.blocks()).map(BlockId);
        let mut place = 0;
        for b in blocks() {
            self.blocks.push(place);
            place += f.code(b).count() as u32;
        }
        let handlers = f.handlers().iter().map(|h| Catch {
            entry: self.blocks[h.entry.index()],
            failure: self.at(h.failure),
        });
        self.body.handlers = handlers.collect();
        let mut ops = Vec::with_capacity(place as usize);
        let mut code_at = Vec::with_capacity(place as usize);
        let mut site_of = Vec::with_capacity(place as usize);
        let mut sites = Vec::with_capacity(f.sites().len());
        for b in blocks() {
            for i in f.code(b) {
                if let Some(id) = i.site {
                    let site = self.site(id, ops.len() as u32, &i);
                    sites.push(site);
                }
                site_of.push(i.site.map_or(NO_SITE, |s| s.0));
                code_at.push(i.at);
                let op = self.op(i.inst);
                ops.push(op);
            }
        }
        self.body.ops = ops.into();
        self.body.code_at = code_at.into();
        self.body.site_of = site_of.into();
        self.body.sites = sites.into();
    }

    fn block(&self, b: BlockId) -> u32 {
        self.blocks[b.index()]
    }

    fn slot(&self, r: Reg) -> Slot {
        let t = self.ty(r);
        self.descs[desc(t.ty)].slot(t.nullable)
    }

    /// Whether two values of these registers compare as their words do, taken
    /// as signed numbers.
    fn by_word(&self, a: Reg, b: Reg) -> bool {
        let one = |r| {
            let s = self.slot(r);
            match s.repr {
                _ if s.nullable => false,
                Repr::Ref => false,
                Repr::Scalar(k) => match k {
                    // A `bool` and the number of a case are not negative, and
                    // a `date` stands in its word with its sign.
                    ScalarKind::Bool
                    | ScalarKind::Int
                    | ScalarKind::Time
                    | ScalarKind::Date
                    | ScalarKind::Duration
                    | ScalarKind::Enum { .. } => true,
                    ScalarKind::Float | ScalarKind::Decimal | ScalarKind::Uuid => false,
                },
            }
        };
        one(a) && one(b)
    }

    fn text_form(&mut self, t: TypeId, places: Option<u8>) -> TextForm {
        let types = self.types;
        match types.kind(t).expect("a type of the image") {
            Kind::Str => TextForm::Str,
            Kind::Bool => TextForm::Bool,
            Kind::Int => TextForm::Int,
            Kind::Float => TextForm::Float,
            Kind::Decimal => TextForm::Decimal(places),
            Kind::Date => TextForm::Date,
            Kind::Time => TextForm::Time,
            Kind::Duration => TextForm::Duration,
            Kind::PlainEnum { .. } => TextForm::Enum(desc(t)),
            // Such an id is a value of the type of its key (§17.4(3)).
            Kind::Id {
                key: IdKey::Declared(key),
                ..
            } => match self.kind(*key) {
                Kind::Int => TextForm::Int,
                _ => TextForm::Str,
            },
            Kind::Id {
                table,
                key: IdKey::Generated,
            } => {
                let prefixes = &mut self.body.prefixes;
                let n = self.prefixes.entry(t).or_insert_with(|| {
                    prefixes.push(forms::id_prefix(table).into_boxed_str());
                    prefixes.len() as u32 - 1
                });
                TextForm::Id(*n)
            }
            Kind::Opaque { .. } => TextForm::Opaque,
            k => unreachable!("the builder accepts no text form of {k:?}"),
        }
    }

    fn constant(&self, id: ConstId) -> Frozen<'_> {
        self.program.constant(id).expect("a constant of the image")
    }

    fn op(&mut self, inst: Inst<'_>) -> Op {
        match inst {
            Inst::Const { dst, value } => {
                let one = self.words(dst) == 1;
                match self.constant(value) {
                    // The words of `null` are all 0.
                    Frozen::Null if one => Op::Word {
                        dst: self.at(dst),
                        bits: 0,
                    },
                    Frozen::Scalar(s) if one => {
                        let mut w = [Word::ZERO];
                        s.write_words(&mut w);
                        Op::Word {
                            dst: self.at(dst),
                            bits: w[0].bits(),
                        }
                    }
                    _ => Op::Const {
                        dst: R(dst.0),
                        value: value.0,
                    },
                }
            }
            Inst::LetGet { dst, id } => Op::LetGet {
                dst: R(dst.0),
                id: id.0,
            },
            Inst::Copy { dst, src } => match self.words(src) {
                1 => Op::Copy1 {
                    dst: self.at(dst),
                    src: self.at(src),
                },
                words => Op::Copy {
                    dst: self.at(dst),
                    src: self.at(src),
                    words,
                },
            },
            Inst::Move { dst, src } => Op::Move {
                dst: self.at(dst),
                src: self.at(src),
            },
            Inst::Retain { dst, src } => Op::Retain {
                dst: self.at(dst),
                src: self.at(src),
            },
            Inst::Release { value } => Op::Release(self.release(value)),

            Inst::IntAdd { dst, a, b } => {
                self.three(dst, a, b, |dst, a, b| Op::IntAdd { dst, a, b })
            }
            Inst::IntSub { dst, a, b } => {
                self.three(dst, a, b, |dst, a, b| Op::IntSub { dst, a, b })
            }
            Inst::IntMul { dst, a, b } => {
                self.three(dst, a, b, |dst, a, b| Op::IntMul { dst, a, b })
            }
            Inst::IntRem { dst, a, b } => {
                self.three(dst, a, b, |dst, a, b| Op::IntRem { dst, a, b })
            }
            Inst::IntDiv { dst, a, b } => {
                self.three(dst, a, b, |dst, a, b| Op::IntDiv { dst, a, b })
            }
            Inst::IntNeg { dst, a } => self.two(dst, a, |dst, a| Op::IntNeg { dst, a }),
            Inst::DecAdd { dst, a, b } => {
                self.three(dst, a, b, |dst, a, b| Op::DecAdd { dst, a, b })
            }
            Inst::DecSub { dst, a, b } => {
                self.three(dst, a, b, |dst, a, b| Op::DecSub { dst, a, b })
            }
            Inst::DecMul { dst, a, b } => {
                self.three(dst, a, b, |dst, a, b| Op::DecMul { dst, a, b })
            }
            Inst::DecDiv { dst, a, b } => {
                self.three(dst, a, b, |dst, a, b| Op::DecDiv { dst, a, b })
            }
            Inst::DecRem { dst, a, b } => {
                self.three(dst, a, b, |dst, a, b| Op::DecRem { dst, a, b })
            }
            Inst::DecNeg { dst, a } => self.two(dst, a, |dst, a| Op::DecNeg { dst, a }),
            Inst::FloatAdd { dst, a, b } => {
                self.three(dst, a, b, |dst, a, b| Op::FloatAdd { dst, a, b })
            }
            Inst::FloatSub { dst, a, b } => {
                self.three(dst, a, b, |dst, a, b| Op::FloatSub { dst, a, b })
            }
            Inst::FloatMul { dst, a, b } => {
                self.three(dst, a, b, |dst, a, b| Op::FloatMul { dst, a, b })
            }
            Inst::FloatDiv { dst, a, b } => {
                self.three(dst, a, b, |dst, a, b| Op::FloatDiv { dst, a, b })
            }
            Inst::FloatRem { dst, a, b } => {
                self.three(dst, a, b, |dst, a, b| Op::FloatRem { dst, a, b })
            }
            Inst::FloatNeg { dst, a } => self.two(dst, a, |dst, a| Op::FloatNeg { dst, a }),
            Inst::DurationAdd { dst, a, b } => {
                self.three(dst, a, b, |dst, a, b| Op::DurationAdd { dst, a, b })
            }
            Inst::DurationSub { dst, a, b } => {
                self.three(dst, a, b, |dst, a, b| Op::DurationSub { dst, a, b })
            }
            Inst::DurationNeg { dst, a } => self.two(dst, a, |dst, a| Op::DurationNeg { dst, a }),
            Inst::DurationMul { dst, a, n } => {
                self.three(dst, a, n, |dst, a, n| Op::DurationMul { dst, a, n })
            }
            Inst::DurationDiv { dst, a, n } => {
                self.three(dst, a, n, |dst, a, n| Op::DurationDiv { dst, a, n })
            }
            Inst::DurationRatio { dst, a, b } => {
                self.three(dst, a, b, |dst, a, b| Op::DurationRatio { dst, a, b })
            }
            Inst::TimeAdd { dst, t, d } => {
                self.three(dst, t, d, |dst, t, d| Op::TimeAdd { dst, t, d })
            }
            Inst::TimeSub { dst, t, d } => {
                self.three(dst, t, d, |dst, t, d| Op::TimeSub { dst, t, d })
            }
            Inst::TimeDiff { dst, a, b } => {
                self.three(dst, a, b, |dst, a, b| Op::TimeDiff { dst, a, b })
            }
            Inst::Not { dst, a } => self.two(dst, a, |dst, a| Op::Not { dst, a }),
            Inst::Concat { dst, left, right } => Op::Concat {
                join: match self.kind(self.ty(right).ty) {
                    Kind::Str => Join::Text,
                    Kind::Bytes => Join::Bytes,
                    _ => Join::List,
                },
                dst: self.at(dst),
                left: self.at(left.reg),
                moved: left.moved,
                right: self.at(right),
            },

            Inst::Eq { dst, a, b } if self.by_word(a, b) => {
                self.three(dst, a, b, |dst, a, b| Op::EqWord { dst, a, b })
            }
            Inst::Eq { dst, a, b } | Inst::EqAny { dst, a, b } => Op::Eq {
                dst: self.at(dst),
                a: R(a.0),
                b: R(b.0),
            },
            Inst::Lt { dst, a, b } if self.by_word(a, b) => {
                self.three(dst, a, b, |dst, a, b| Op::LtWord { dst, a, b })
            }
            Inst::Lt { dst, a, b } => Op::Lt {
                dst: self.at(dst),
                a: R(a.0),
                b: R(b.0),
            },
            Inst::Le { dst, a, b } if self.by_word(a, b) => {
                self.three(dst, a, b, |dst, a, b| Op::LeWord { dst, a, b })
            }
            Inst::Le { dst, a, b } => Op::Le {
                dst: self.at(dst),
                a: R(a.0),
                b: R(b.0),
            },
            Inst::ListContains { dst, list, value }
            | Inst::ListContainsAny { dst, list, value } => Op::ListContains {
                dst: self.at(dst),
                list: self.at(list),
                value: R(value.0),
            },
            Inst::MapHas { dst, map, key } => Op::MapHas {
                dst: self.at(dst),
                map: self.at(map),
                key: R(key.0),
            },

            Inst::IntToDec { dst, a } => self.two(dst, a, |dst, a| Op::IntToDec { dst, a }),
            Inst::IntToFloat { dst, a } => self.two(dst, a, |dst, a| Op::IntToFloat { dst, a }),
            Inst::DecToInt { dst, a } => self.two(dst, a, |dst, a| Op::DecToInt { dst, a }),
            Inst::DecToFloat { dst, a } => self.two(dst, a, |dst, a| Op::DecToFloat { dst, a }),
            Inst::FloatToInt { dst, a } => self.two(dst, a, |dst, a| Op::FloatToInt { dst, a }),
            Inst::FloatToDec { dst, a } => self.two(dst, a, |dst, a| Op::FloatToDec { dst, a }),
            Inst::Parse { dst, text } => Op::Parse {
                dst: R(dst.0),
                text: self.at(text),
                form: self.text_form(self.ty(dst).ty, None),
            },
            Inst::ToNullable { dst, src } => Op::ToNullable {
                dst: R(dst.0),
                src: R(src.reg.0),
                moved: src.moved,
            },
            Inst::IsNull { dst, value } => Op::IsNull {
                dst: self.at(dst),
                value: R(value.0),
            },
            Inst::FromNullable { dst, src } => Op::FromNullable {
                dst: R(dst.0),
                src: R(src.reg.0),
                moved: src.moved,
            },

            Inst::TextBuild { dst, parts } => {
                let parts: Vec<_> = parts
                    .iter()
                    .map(|p| match p {
                        TextPart::Const(k) => Part::Const(k.0),
                        TextPart::Value { reg, places } => Part::Value {
                            from: R(reg.0),
                            form: self.text_form(self.ty(reg).ty, places),
                        },
                    })
                    .collect();
                Op::TextBuild {
                    dst: self.at(dst),
                    parts: List::add(&mut self.body.parts, parts),
                }
            }

            Inst::Len { dst, value } => Op::Len {
                dst: self.at(dst),
                value: self.at(value),
                of: match self.kind(self.ty(value).ty) {
                    Kind::Str => Measure::Text,
                    Kind::Bytes => Measure::Bytes,
                    Kind::Map { .. } => Measure::Map,
                    _ => Measure::List,
                },
            },
            Inst::DecPlaces { dst, value } => {
                self.two(dst, value, |dst, value| Op::DecPlaces { dst, value })
            }
            Inst::Matches { dst, text, pattern } => Op::Matches {
                dst: self.at(dst),
                text: self.at(text),
                pattern: pattern.0,
            },
            Inst::Check { cond, message } => Op::Check {
                cond: self.at(cond),
                message: message.0,
            },

            Inst::NewObject { dst, ty, fields } => {
                let fields: Vec<_> = fields
                    .iter()
                    .map(|x| match x {
                        FieldInit::Value(r) => Field::Value(R(r.0)),
                        FieldInit::Absent => Field::Absent,
                        FieldInit::Of { record, field } => Field::Of {
                            object: self.at(record),
                            ty: desc(self.ty(record).ty),
                            field: field.0,
                        },
                    })
                    .collect();
                Op::NewObject {
                    dst: self.at(dst),
                    ty: desc(ty),
                    fields: List::add(&mut self.body.fields, fields),
                }
            }
            Inst::NewList { dst, items } => Op::NewList {
                dst: self.at(dst),
                ty: desc(self.ty(dst).ty),
                items: self.regs(items.iter()),
            },
            Inst::NewMap { dst, entries } => Op::NewMap {
                dst: self.at(dst),
                ty: desc(self.ty(dst).ty),
                entries: self.regs(entries.iter().flat_map(|e| [e.key, e.value])),
            },
            Inst::NewClosure {
                dst,
                func,
                ty,
                captures,
            } => {
                let owned = |r: &Reg| self.decl(*r).hold == Hold::Owned;
                let moved: Vec<_> = captures.iter().filter(owned).map(Use::take).collect();
                let new = NewClosure {
                    dst: self.at(dst),
                    func,
                    ty,
                    captures: self.flat(captures.iter()),
                    moved: self.moved(moved),
                };
                self.body.closures.push(new);
                Op::NewClosure(self.body.closures.len() as u32 - 1)
            }
            Inst::FieldGet { dst, object, field } => Op::FieldGet {
                dst: R(dst.0),
                object: self.at(object),
                ty: desc(self.ty(object).ty),
                field: field.0,
            },
            Inst::FieldPresent { dst, object, field } => Op::FieldPresent {
                dst: self.at(dst),
                object: self.at(object),
                ty: desc(self.ty(object).ty),
                field: field.0,
            },
            Inst::Store { root, path, value } => Op::Store {
                root: self.at(root),
                path: self.path(path, root),
                value: R(value.0),
            },
            Inst::SetAbsent { root, path } => Op::SetAbsent {
                root: self.at(root),
                path: self.path(path, root),
            },
            Inst::ListGet {
                dst,
                list,
                index,
                proved,
            } => Op::ListGet {
                dst: R(dst.0),
                list: self.at(list),
                index: self.at(index),
                proved,
            },
            Inst::ListSlice {
                dst,
                list,
                from,
                to,
                inclusive,
            } => Op::ListSlice {
                dst: self.at(dst),
                list: self.at(list),
                from: self.at(from),
                to: self.at(to),
                inclusive,
            },
            Inst::MapGet { dst, map, key } => Op::MapGet {
                dst: R(dst.0),
                map: self.at(map),
                key: R(key.0),
            },
            Inst::ListAppend { list, value } => Op::ListAppend {
                list: self.at(list),
                value: R(value.0),
            },
            Inst::CaseIndex { dst, value } => Op::CaseIndex {
                dst: self.at(dst),
                value: R(value.0),
            },
            Inst::IsType { dst, value, ty } => Op::IsType {
                dst: self.at(dst),
                value: self.at(value),
                ty: desc(ty),
            },
            Inst::AsType { dst, value, ty } => Op::AsType {
                dst: self.at(dst),
                value: self.at(value.reg),
                moved: value.moved,
                ty: desc(ty),
            },
            Inst::ErrorStatus { dst, error } => {
                self.two(dst, error, |dst, error| Op::ErrorStatus { dst, error })
            }
            Inst::ErrorName { dst, error } => {
                self.two(dst, error, |dst, error| Op::ErrorName { dst, error })
            }
            Inst::ErrorMessage { dst, error } => {
                self.two(dst, error, |dst, error| Op::ErrorMessage { dst, error })
            }

            Inst::ListNext {
                item,
                list,
                at,
                body,
                done,
            } => Op::ListNext {
                item: R(item.0),
                list: self.at(list),
                at: self.at(at),
                body: self.block(body),
                done: self.block(done),
            },
            // A walk begins before the first entry of any map.
            Inst::MapStart { dst, map: _ } => Op::MapStart { dst: self.at(dst) },
            Inst::MapNext {
                key,
                value,
                map,
                cursor,
                body,
                done,
            } => Op::MapNext {
                key: R(key.0),
                value: R(value.0),
                map: self.at(map),
                cursor: self.at(cursor),
                body: self.block(body),
                done: self.block(done),
            },
            Inst::RangeNext {
                at,
                end,
                inclusive,
                body,
                done,
            } => Op::RangeNext {
                at: self.at(at),
                end: self.at(end),
                inclusive,
                body: self.block(body),
                done: self.block(done),
            },
            Inst::ReaderOpen { dst, source } => {
                self.two(dst, source, |dst, source| Op::ReaderOpen { dst, source })
            }
            Inst::ReaderNext { more, item, reader } => {
                let RegType::Reader(source) = self.decl(reader).ty else {
                    unreachable!("a register with a reader")
                };
                let (Kind::Query { row: t } | Kind::Stream { item: t }) = *self.kind(source) else {
                    unreachable!("a type that has readers")
                };
                // An item is checked as what the source has: the register can
                // also be `null` because there was none.
                let wanted = Place {
                    holds: self.value(t),
                    ..self.body.places[item.index()]
                };
                Op::ReaderNext {
                    more: self.at(more),
                    item: R(item.0),
                    wanted: List::add(&mut self.body.wanted, [wanted]),
                    reader: self.at(reader),
                }
            }
            Inst::SignalCheck { mode } => Op::SignalCheck {
                mode: match mode {
                    CheckMode::Deliver => signal::CheckMode::Deliver,
                    CheckMode::Hold => signal::CheckMode::Hold,
                },
            },

            Inst::Call {
                results: _,
                func,
                args,
            }
            | Inst::CallWait {
                results: _,
                func,
                args,
            } => Op::Call {
                func: func.0,
                args: self.flat(args.iter().map(|u| u.reg)),
                moved: self.moved(args.iter()),
            },
            Inst::CallNative {
                results,
                native,
                types,
                args,
            }
            | Inst::CallNativeWait {
                results,
                native,
                types,
                args,
            } => Op::CallNative(self.native(results, native, types, args)),
            Inst::CallValue {
                results: _,
                callee,
                args,
            } => Op::CallValue {
                args: self.flat([callee].into_iter().chain(args.iter())),
            },
            Inst::Parallel { branches } => Op::Parallel {
                branches: self.flat(branches.iter().map(|b| b.body)),
                wanted: self.wanted(branches.iter().filter_map(|b| b.result)),
            },
            Inst::ContextGet { dst, context } | Inst::ContextGetWait { dst, context } => {
                Op::ContextGet {
                    dst: R(dst.0),
                    context: context.0,
                }
            }
            Inst::RunPlan {
                results,
                plan,
                args,
            }
            | Inst::RunPlanWait {
                results,
                plan,
                args,
            } => Op::RunPlan(self.plan(results, plan, args)),

            Inst::Throw { error } => Op::Throw {
                error: self.at(error),
            },
            Inst::Fault { kind, message } => Op::Fault {
                kind,
                message: self.at(message),
            },
            Inst::Rethrow { failure } => Op::Rethrow {
                failure: self.at(failure),
            },
            Inst::NoFailure { dst } => Op::NoFailure { dst: self.at(dst) },
            Inst::FailureKind { dst, failure } => self.two(dst, failure, |dst, failure| {
                Op::FailureKind { dst, failure }
            }),
            Inst::FailureError { dst, failure } => Op::FailureError {
                dst: self.at(dst),
                failure: self.at(failure.reg),
                moved: failure.moved,
            },
            Inst::FaultName { dst, failure } => {
                self.two(dst, failure, |dst, failure| Op::FaultName { dst, failure })
            }
            Inst::FaultMessage { dst, failure } => self.two(dst, failure, |dst, failure| {
                Op::FaultMessage { dst, failure }
            }),
            Inst::JoinFailures {
                dst,
                earlier,
                later,
            } => self.three(dst, earlier, later, |dst, earlier, later| {
                Op::JoinFailures {
                    dst,
                    earlier,
                    later,
                }
            }),

            Inst::Savepoint { dst } => Op::Savepoint { dst: self.at(dst) },
            Inst::ReleaseSavepoint { mark } => Op::ReleaseSavepoint {
                mark: self.at(mark),
            },
            Inst::Rollback { mark, failure } => self.two(mark, failure, |mark, failure| {
                Op::Rollback { mark, failure }
            }),

            Inst::Jump { to } => Op::Jump { to: self.block(to) },
            Inst::Branch {
                cond,
                then,
                otherwise,
            } => Op::Branch {
                cond: self.at(cond),
                then: self.block(then),
                otherwise: self.block(otherwise),
            },
            Inst::Switch {
                value,
                targets,
                otherwise,
            } => {
                let targets: Vec<_> = targets.iter().map(|b| self.block(b)).collect();
                Op::Switch {
                    value: self.at(value),
                    targets: List::add(&mut self.body.offsets, targets),
                    otherwise: self.block(otherwise),
                }
            }
            Inst::Return { values } => Op::Return {
                values: self.flat(values.iter()),
            },

            Inst::BytesGet {
                dst,
                bytes,
                index,
                proved,
            } => Op::BytesGet {
                dst: self.at(dst),
                bytes: self.at(bytes),
                index: self.at(index),
                proved,
            },
            Inst::BytesSlice {
                dst,
                bytes,
                from,
                to,
                inclusive,
            } => Op::BytesSlice {
                dst: self.at(dst),
                bytes: self.at(bytes),
                from: self.at(from),
                to: self.at(to),
                inclusive,
            },

            Inst::Exchange {
                dst,
                root,
                path,
                value,
            } => Op::Exchange {
                dst: R(dst.0),
                root: self.at(root),
                path: self.path(path, root),
                value: R(value.0),
            },
        }
    }

    fn two(&self, dst: Reg, a: Reg, op: impl FnOnce(u32, u32) -> Op) -> Op {
        op(self.at(dst), self.at(a))
    }

    fn three(&self, dst: Reg, a: Reg, b: Reg, op: impl FnOnce(u32, u32, u32) -> Op) -> Op {
        op(self.at(dst), self.at(a), self.at(b))
    }

    fn native(
        &mut self,
        results: ryo_ir::lir::wire::List<'_, Reg>,
        native: ryo_ir::lir::id::NativeId,
        types: ryo_ir::lir::abi::CallTypes<'_>,
        args: ryo_ir::lir::wire::List<'_, Use>,
    ) -> u32 {
        let call = NativeCall {
            native,
            type_args: types.type_args.iter().collect(),
            result: types.result,
            value: types.value,
            args: self.flat(args.iter().map(|u| u.reg)),
            moved: self.moved(args.iter()),
            results: self.flat(results.iter()),
        };
        self.body.natives.push(call);
        self.body.natives.len() as u32 - 1
    }

    fn plan(
        &mut self,
        results: ryo_ir::lir::wire::List<'_, Reg>,
        plan: ryo_ir::lir::id::PlanId,
        args: ryo_ir::lir::wire::List<'_, Reg>,
    ) -> u32 {
        let entry = &self.program.image().plans()[plan.index()];
        let run = RunPlan {
            plan,
            runs: RUN_KINDS.contains(&entry.kind),
            args: self.flat(args.iter()),
            operands: self.wanted(args.iter()),
            wanted: self.wanted(results.iter()),
        };
        self.body.plans.push(run);
        self.body.plans.len() as u32 - 1
    }
}

#[cfg(test)]
mod tests {
    use ryo_ir::image::{ConstValue, Constant, Image, ImageBuilder};
    use ryo_ir::lir::builder::FuncBuilder;
    use ryo_ir::lir::func::{FuncKind, Param, Pos, Signature};
    use ryo_ir::lir::id::SourceId;
    use ryo_ir::lir::operand::CheckMode;

    use super::super::testing::with_program;
    use super::*;

    /// A function that keeps `width` texts, and has `sites` checks: between
    /// each and the next three of the texts move to other registers.
    fn moves(width: usize, sites: usize) -> Image {
        let mut image = ImageBuilder::new([0; 32]);
        image.add_file("src/moves.ryo");
        let text = Constant::new(TypeId::STR, ConstValue::Str("a".into()));
        let text = image.add_constant(text);
        let sig = Signature::direct([Param::borrowed(TypeId::STR)], []);
        let id = image.declare(sig.clone());
        let pos = Pos::new(SourceId(0), 1, 1);
        let mut f = FuncBuilder::new(&image, "moves", FuncKind::Function, pos, sig);
        let from = f.lasting(TypeId::STR);
        f.push(Inst::Const {
            dst: from,
            value: text,
        });
        let mut full: Vec<_> = (0..width).map(|_| f.owned(TypeId::STR)).collect();
        let mut empty = [0; 3].map(|_| f.owned(TypeId::STR));
        for dst in &full {
            f.push(Inst::Retain {
                dst: *dst,
                src: from,
            });
        }
        for _ in 0..sites {
            for (src, dst) in full.iter_mut().zip(&mut empty) {
                f.push(Inst::Move {
                    dst: *dst,
                    src: *src,
                });
                core::mem::swap(src, dst);
            }
            f.push(Inst::SignalCheck {
                mode: CheckMode::Deliver,
            });
        }
        for value in full {
            f.push(Inst::Release { value });
        }
        f.push(Inst::Return {
            values: ryo_ir::lir::wire::List::of(&[]),
        });
        let f = f.finish(&image).unwrap_or_else(|e| panic!("{e}"));
        image.define(id, f);
        image.finish().unwrap_or_else(|e| panic!("{e}"))
    }

    /// The maps that a translation reads are those of the sites with lists.
    /// [`reading`] counts a set by its square, and those counts together are
    /// no more than so much for each site, however many registers are full.
    /// So the lists are not longer either, and take no more time.
    #[test]
    fn the_maps_that_are_read_take_a_constant_for_a_site() {
        let most = if cfg!(miri) { 40 } else { 600 };
        // As many sites as make up for a set that is read whole once, and so
        // few that one such set is too much.
        let widths = [4, most / 10, most / 3, most];
        for (width, sites) in widths.into_iter().flat_map(|w| [(w, w * w / 100), (w, 20)]) {
            let sites = sites.max(20);
            with_program(&moves(width, sites), &[], |program, _| {
                let body = program.body(FuncId(0));
                assert_eq!(body.sites.len(), sites);
                let full = body.sites.iter().filter_map(|s| s.full);
                let squares: usize = full.map(|f| f.owned.len().pow(2)).sum();
                // The last one may begin with hardly any room left.
                let bound = 64 * (1 + OVER) * ROOM * sites;
                assert!(squares <= bound, "{width} full, {sites} sites: {squares}");
                if width == 4 {
                    assert!(body.sites.iter().all(|s| s.full.is_some()));
                }
            });
        }
    }
}
