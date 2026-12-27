//! Calls that leave out defaults, each of which can use all parameters before its own:
//! how many of these are followed, what the others count as, and what it costs. The
//! notes of [`refusals`](crate::errors::refusals) say why there is a limit.
//!
//! The [rules](super::rules) by repetition know none, so nothing here is compared with
//! them. The numbers are written out, so that a limit which moves is noticed.

use super::limits::{FOR_EACH_PART, everybody, parts, steps};
use super::random::Random;
use super::world::{Draw, World};
use crate::errors::{Refusal, Refusals};
use crate::hir::{
    Arg, ArgParam, ArgValue, BodyId, BodyKind, BodyOwner, Callee, ExprId, ExprKind, LocalOrigin,
    Node, Program, SiteKind, WalkEvent,
};
use crate::ty::{DefId, Ty};
use std::ops::Range;

/// A function with parameters of these types. From the place `first` on each has a
/// default, for which `default` finds those before it in `params`.
fn with_defaults(
    w: &mut World,
    types: &[Ty],
    first: usize,
    body: impl FnOnce(&mut Draw<'_>) -> ExprId,
    default: impl Fn(&mut Draw<'_>, usize) -> ExprId,
) -> DefId {
    let def = w.define("wide");
    let own: Vec<(&str, Ty)> = types.iter().map(|&ty| ("p", ty)).collect();
    let all: Vec<(u32, Ty)> = (0..).zip(types.iter().copied()).collect();
    let sites = all[first..].iter();
    let sites = sites.map(|&(n, _)| w.p.site(def, SiteKind::ParamDefault(n), w.span));
    let sites: Vec<_> = sites.collect();
    w.header(def, &own, &sites, Ty::INT);
    let owner = BodyOwner::Def(def);
    w.body(owner, BodyKind::Function, &[], Ty::INT, |d| {
        d.take(&own);
        body(d)
    });
    for (place, &site) in (first..).zip(&sites) {
        w.default_after(site, types[place], &all[..place], |d| default(d, place));
    }
    def
}

/// `{ p1(); p2(); …; last }`.
fn runs(d: &mut Draw<'_>, params: impl IntoIterator<Item = usize>, last: ExprId) -> ExprId {
    let mut stmts = Vec::new();
    for n in params {
        let p = d.param(n);
        let called = d.call_value(p, vec![]);
        stmts.push(d.stmt(called));
    }
    d.then(stmts, last)
}

/// `callee(…)`, where the parameters without a value have their defaults.
fn gives(d: &mut Draw<'_>, callee: DefId, values: Vec<Option<ExprId>>) -> ExprId {
    let (mut args, mut left_out) = (Vec::new(), Vec::new());
    for (n, value) in (0..).zip(values) {
        match value {
            Some(value) => args.push(Arg {
                param: ArgParam::Param(n),
                label: None,
                value: ArgValue::Expr(value),
            }),
            None => left_out.push(n),
        }
    }
    let callee = Callee::Function {
        def: callee,
        type_args: Vec::new(),
    };
    d.called_without(Ty::INT, callee, args, left_out)
}

/// The parameter that this node calls in a default, by its place. It is the first call
/// of it there.
fn called_there(program: &Program, body: BodyId, node: Node) -> Option<u32> {
    let body = program.body(body);
    let calls = |event: WalkEvent| {
        let WalkEvent::Enter(Node::Expr(id)) = event else {
            return None;
        };
        let ExprKind::Call(call) = &body.expr(id).kind else {
            return None;
        };
        let Callee::Value(callee) = call.callee else {
            return None;
        };
        let ExprKind::Local(local) = body.expr(callee).kind else {
            return None;
        };
        match body.local(local).origin {
            LocalOrigin::Earlier(n) => Some((n, Node::Expr(id))),
            _ => None,
        }
    };
    let mut all = body.walk().filter_map(calls);
    let (found, _) = all.clone().find(|&(_, call)| call == node)?;
    let (_, first) = all.find(|&(n, _)| n == found)?;
    (first == node).then_some(found)
}

/// Asks about one function. If it is not clear, the place is a call of a parameter in a
/// default, and that is told too.
#[track_caller]
fn answer(w: World, def: DefId) -> (&'static str, Option<u32>) {
    let made = w.finish();
    let calls = made.calls();
    match Refusals::new(&calls).of(made.body(def)) {
        Refusal::Never => ("-", None),
        Refusal::Can => ("can", None),
        Refusal::Unclear { body, node } => {
            let called = called_there(&made.program, body, node);
            assert!(called.is_some(), "{node:?} calls no parameter");
            ("unclear", called)
        }
    }
}

// ── How many are followed ──────────────────────────────────────────────────

/// How the last of the parameters that a default uses gets a function that refuses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    /// By its name.
    Named,
    /// As a lambda in the call.
    Lambda,
    /// As a parameter of who calls, which somebody else gives.
    HandedOn,
    /// By its own default.
    Default,
}

/// A function whose last parameter has a default that uses so many parameters before it,
/// of which the last gets a function that refuses. The default is a number and runs them
/// itself, or it is a lambda that does, and the function calls it.
fn the_last_refuses(count: usize, is_later: bool, way: Way) -> (&'static str, Option<u32>) {
    let mut w = World::with_room(300);
    let [unauthorized, forbidden] = ["Unauthorized", "Forbidden"].map(|name| w.lib(name));
    let thunk = w.types().function(&[], Ty::INT);
    let quiet = w.function("quiet", &[], Ty::INT, |d| d.int());
    let refuses = w.thrower("refuses", forbidden);
    let first = if way == Way::Default {
        count - 1
    } else {
        count
    };
    let mut types = vec![thunk; count];
    types.push(if is_later { thunk } else { Ty::INT });
    let wide = with_defaults(
        &mut w,
        &types,
        first,
        |d| {
            let one = d.int();
            runs(d, is_later.then_some(count), one)
        },
        |d, place| {
            if place < count {
                return d.named(refuses);
            }
            // The last one is called once more after all others, in a `catch` that takes
            // another error.
            let last = d.param(count - 1);
            let last = d.call_value(last, vec![]);
            let last = d.takes(last, unauthorized);
            let block = runs(d, 0..count, last);
            if is_later { d.thunk(block) } else { block }
        },
    );
    let call = |d: &mut Draw<'_>, last: Option<ExprId>| {
        let mut values: Vec<_> = (1..count).map(|_| Some(d.named(quiet))).collect();
        values.extend([last, None]);
        gives(d, wide, values)
    };
    let starts = match way {
        Way::Named => w.function("starts", &[], Ty::INT, |d| {
            let last = d.named(refuses);
            call(d, Some(last))
        }),
        Way::Lambda => w.function("starts", &[], Ty::INT, |d| {
            let thrown = d.throws(forbidden);
            let last = d.thunk(thrown);
            call(d, Some(last))
        }),
        Way::HandedOn => {
            let hands_on = w.function("hands_on", &[("f", thunk)], Ty::INT, |d| {
                let last = d.param(0);
                call(d, Some(last))
            });
            w.function("starts", &[], Ty::INT, |d| {
                let last = d.named(refuses);
                d.call(hands_on, vec![last])
            })
        }
        Way::Default => w.function("starts", &[], Ty::INT, |d| call(d, None)),
    };
    answer(w, starts)
}

/// Whoever gives the function, the 32nd parameter is followed, and the 33rd is any
/// function of its type.
#[test]
fn a_default_is_followed_for_32_parameters() {
    for way in [Way::Named, Way::Lambda, Way::HandedOn, Way::Default] {
        for is_later in [false, true] {
            let of = |count| the_last_refuses(count, is_later, way);
            assert_eq!(of(32), ("can", None), "{way:?}, {is_later}");
            assert_eq!(of(33), ("unclear", Some(32)), "{way:?}, {is_later}");
        }
    }
}

/// What is not followed counts by its type: not at all if nothing of the type refuses,
/// and also if something does that is not given here. And it only counts if it runs.
#[test]
fn a_parameter_beyond_the_limit_counts_by_its_type() {
    // Who refuses: nobody, somebody who is only named, or who is given. Then whether the
    // function calls the value of the default, and what is expected of the 32nd and of
    // the 33rd parameter.
    for (is_named, is_given, is_called, expected) in [
        (false, false, true, ["-", "-"]),
        (true, false, true, ["-", "unclear"]),
        (true, true, true, ["can", "unclear"]),
        (true, true, false, ["-", "-"]),
    ] {
        for (count, expected) in [32, 33].into_iter().zip(expected) {
            let mut w = World::with_room(300);
            let (forbidden, other) = (w.lib("Forbidden"), w.error("Other"));
            let thunk = w.types().function(&[], Ty::INT);
            let test = w.types().function(&[], Ty::BOOL);
            // All other functions refuse, and none has the type of the last one.
            let throws = w.function("throws", &[], Ty::BOOL, |d| d.throws(other));
            let refuses = w.function("refuses", &[], Ty::BOOL, |d| d.throws(forbidden));
            let noise = w.thrower("noise", forbidden);
            let quiet = w.function("quiet", &[], Ty::INT, |d| d.int());
            let mut types = vec![thunk; count - 1];
            types.extend([test, thunk]);
            let wide = with_defaults(
                &mut w,
                &types,
                count,
                |d| {
                    let one = d.int();
                    runs(d, is_called.then_some(count), one)
                },
                |d, _| {
                    let one = d.int();
                    let block = runs(d, 0..count, one);
                    d.thunk(block)
                },
            );
            let starts = w.function("starts", &[], Ty::INT, |d| {
                let mut values: Vec<_> = (1..count).map(|_| Some(d.named(quiet))).collect();
                values.push(Some(d.named(if is_given { refuses } else { throws })));
                values.push(None);
                gives(d, wide, values)
            });
            w.function("names", &[], Ty::INT, |d| {
                let noise = d.named(noise);
                let mut stmts = vec![d.stmt(noise)];
                if is_named {
                    let refuses = d.named(refuses);
                    stmts.push(d.stmt(refuses));
                }
                let one = d.int();
                d.then(stmts, one)
            });
            let (found, _) = answer(w, starts);
            assert_eq!(
                found, expected,
                "{count}: {is_named} {is_given} {is_called}"
            );
        }
    }
}

/// Each parameter beyond the limit counts, the last of them too, and by its own type: if
/// something refuses that has the type of one of them, it is the use of that one which is
/// not clear.
#[test]
fn each_parameter_beyond_the_limit_counts_by_its_own_type() {
    let of = |beyond: usize, refused: Option<usize>, is_later: bool| {
        let mut w = World::with_room(300);
        let (forbidden, other) = (w.lib("Forbidden"), w.error("Other"));
        let quiet = w.function("quiet", &[], Ty::INT, |d| d.int());
        // Records with the same fields would be one type.
        let results: Vec<Ty> = (0..beyond)
            .map(|n| {
                let field = w.field(&format!("f{n}"), Ty::INT);
                w.record(&format!("R{n}"), &[field])
            })
            .collect();
        let thunk = w.types().function(&[], Ty::INT);
        let mut types = vec![thunk; 32];
        types.extend(results.iter().map(|&ty| w.types().function(&[], ty)));
        types.push(if is_later { thunk } else { Ty::INT });
        let given: Vec<DefId> = (0..beyond)
            .map(|n| {
                let error = if refused == Some(n) { forbidden } else { other };
                w.function("given", &[], results[n], |d| d.throws(error))
            })
            .collect();
        let count = 32 + beyond;
        let wide = with_defaults(
            &mut w,
            &types,
            count,
            |d| {
                let one = d.int();
                runs(d, is_later.then_some(count), one)
            },
            |d, _| {
                let one = d.int();
                let block = runs(d, 0..count, one);
                if is_later { d.thunk(block) } else { block }
            },
        );
        let starts = w.function("starts", &[], Ty::INT, |d| {
            let mut values: Vec<_> = (0..32).map(|_| Some(d.named(quiet))).collect();
            values.extend(given.iter().map(|&def| Some(d.named(def))));
            values.push(None);
            gives(d, wide, values)
        });
        answer(w, starts)
    };
    for is_later in [false, true] {
        for beyond in 1..=4 {
            assert_eq!(of(beyond, None, is_later), ("-", None));
            for (n, place) in (0..beyond).zip(32..) {
                let found = of(beyond, Some(n), is_later);
                let expected = ("unclear", Some(place));
                assert_eq!(found, expected, "{n} of {beyond}, {is_later}");
            }
        }
    }
}

/// Several defaults of one call share the limit in their order, but one parameter is
/// followed for each of them in any case. A default that the call does not leave out
/// takes nothing of it.
#[test]
fn the_defaults_of_a_call_share_the_limit() {
    /// What each of the three defaults uses of the first 40 parameters.
    const USES: [Range<usize>; 3] = [0..20, 20..40, 39..40];
    let of = |refused: usize, left_out: [bool; 3]| {
        let mut w = World::with_room(300);
        let forbidden = w.lib("Forbidden");
        let thunk = w.types().function(&[], Ty::INT);
        let quiet = w.function("quiet", &[], Ty::INT, |d| d.int());
        let refuses = w.thrower("refuses", forbidden);
        let wide = with_defaults(
            &mut w,
            &[thunk; 43],
            40,
            |d| {
                let one = d.int();
                runs(d, 40..43, one)
            },
            |d, place| {
                let one = d.int();
                let block = runs(d, USES[place - 40].clone(), one);
                d.thunk(block)
            },
        );
        let starts = w.function("starts", &[], Ty::INT, |d| {
            let mut values = Vec::new();
            for n in 0..40 {
                values.push(Some(d.named(if n == refused { refuses } else { quiet })));
            }
            for is_left_out in left_out {
                values.push((!is_left_out).then(|| d.named(quiet)));
            }
            gives(d, wide, values)
        });
        answer(w, starts)
    };
    // 20 for the first, and for the second its own and the 12 that are left.
    for (refused, expected) in [
        (0, ("can", None)),
        (19, ("can", None)),
        (20, ("can", None)),
        (32, ("can", None)),
        // Of those that are not followed and have this type, the first is named.
        (33, ("unclear", Some(33))),
        (38, ("unclear", Some(33))),
        // The one parameter that the third default uses.
        (39, ("can", None)),
    ] {
        assert_eq!(of(refused, [true; 3]), expected, "the parameter {refused}");
    }
    assert_eq!(of(33, [false, true, true]), ("can", None));
    assert_eq!(of(38, [false, true, false]), ("can", None));
    assert_eq!(of(39, [true, true, false]), ("unclear", Some(33)));
    assert_eq!(of(38, [true, false, true]), ("-", None));
}

// ── What it costs ──────────────────────────────────────────────────────────

/// So many functions that call one with 64 parameters, each default of which uses all
/// parameters before it. Each gives others, so that no two leave out the same.
fn asks_with_other_choices(callers: usize, given: usize) -> (usize, usize) {
    const COUNT: usize = 64;
    let mut w = World::with_room(callers + 300);
    let forbidden = w.lib("Forbidden");
    let thunk = w.types().function(&[], Ty::INT);
    let quiet = w.function("quiet", &[], Ty::INT, |d| d.int());
    let refuses = w.thrower("refuses", forbidden);
    let wide = with_defaults(
        &mut w,
        &[thunk; COUNT],
        0,
        |d| {
            let last = d.param(COUNT - 1);
            d.call_value(last, vec![])
        },
        |d, place| {
            if place == 0 {
                return d.named(quiet);
            }
            let one = d.int();
            let block = runs(d, 0..place, one);
            d.thunk(block)
        },
    );
    let mut choices = (0..COUNT).flat_map(|a| (0..a).map(move |b| [a, b]));
    let mut asked = Vec::new();
    for caller in 0..callers {
        let chosen = match given {
            1 => vec![caller],
            _ => choices.next().expect("there are enough").to_vec(),
        };
        asked.push(w.context("desk", Ty::INT, |d| {
            let value = |n| chosen.contains(&n).then(|| d.named(refuses));
            let values = (0..COUNT).map(value).collect();
            gives(d, wide, values)
        }));
    }
    let made = w.finish();
    let calls = made.calls();
    let size = parts(&calls);
    let (answers, taken) = steps(|| everybody(&calls));
    assert_eq!(answers.len(), made.program.bodies().len());
    // One gives what is followed, or what the function runs itself.
    let mut refusals = Refusals::new(&calls);
    let mut answers = asked.iter().map(|&def| refusals.of(made.body(def)));
    assert!(answers.all(|answer| answer != Refusal::Never));
    eprintln!("{callers} choices of {given}: {taken} steps for {size} parts");
    (taken, size)
}

/// The most steps for each default that a call leaves out. Its parameter, one that is
/// followed for it, the rest and its value are links, and each is made, is looked at when
/// something grows, and once more for each of the two errors to say why it is not clear.
const FOR_EACH_DEFAULT: usize = 5 * FOR_EACH_PART;

/// Each other choice of parameters is looked at once, and that takes as long as the list
/// of what the call leaves out. What the defaults use beyond the limit counts once for
/// all calls. Six times as many callers take no more for each part of the program.
#[test]
fn many_choices_of_defaults_that_use_all_before() {
    for (callers, given) in [(64, 1), (64, 2), (384, 2)] {
        let (taken, size) = asks_with_other_choices(callers, given);
        let bound = FOR_EACH_DEFAULT * size;
        assert!(
            taken <= bound,
            "{callers} of {given}: {taken} steps of {bound}"
        );
    }
}

// ── By chance ──────────────────────────────────────────────────────────────

/// How a parameter is called in a body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Called {
    /// What it throws comes out.
    Open,
    /// A `catch` takes the one error that anybody throws here.
    TakesIt,
    /// A `catch` takes all, so that this counts as no use.
    TakesAll,
}

/// The parameters that something calls.
type Uses = Vec<(usize, Called)>;

#[derive(Debug, Clone)]
enum Value {
    /// A function by its name, which refuses or does not.
    Named(bool),
    /// A lambda that calls these.
    Lambda(Uses),
    /// Another parameter, which stands before it.
    Param(usize),
}

/// The default of a parameter.
#[derive(Debug, Clone)]
struct Fallback {
    /// What it calls itself. If that is anything, its value comes out of a block, and
    /// counts by its type.
    now: Uses,
    value: Value,
}

/// A function and those that call it. Each parameter is of one of two types.
#[derive(Debug)]
struct Wide {
    types: Vec<usize>,
    /// Those of the last parameters.
    defaults: Vec<Fallback>,
    body: Uses,
    /// What each caller gives, where it does not leave the parameter out: whether the
    /// function that it names refuses.
    callers: Vec<Vec<Option<bool>>>,
}

const PARAMS: usize = 16;
/// How many of them have no default.
const FIRST: usize = 3;

impl Wide {
    fn by_chance(random: &mut Random) -> Wide {
        let types: Vec<usize> = (0..PARAMS).map(|_| random.below(2)).collect();
        // Functions that refuse are rare, and mostly of one type or of none.
        let refuses = [random.once_in(2), random.once_in(2)];
        let uses = |random: &mut Random, count: usize, share: usize| -> Uses {
            let all = (0..count).filter(|_| random.below(6) < share);
            let all: Vec<usize> = all.collect();
            let how = |n| match random.below(8) {
                0 => (n, Called::TakesIt),
                1 => (n, Called::TakesAll),
                _ => (n, Called::Open),
            };
            all.into_iter().map(how).collect()
        };
        let share = [2, 5, 5][random.below(3)];
        let default = |place: usize, random: &mut Random| {
            let same = random.below(place);
            let value = match random.below(16) {
                0 => Value::Named(refuses[types[place]] && random.once_in(4)),
                1 if types[same] == types[place] => Value::Param(same),
                _ => Value::Lambda(uses(random, place, share)),
            };
            let now = match random.below(6) {
                0 => uses(random, place, share),
                _ => Uses::new(),
            };
            Fallback { now, value }
        };
        let defaults = (FIRST..PARAMS)
            .map(|place| default(place, random))
            .collect();
        let gives = |place: usize, random: &mut Random| {
            let is_given = place < FIRST || random.once_in(5);
            is_given.then(|| refuses[types[place]] && random.once_in(3))
        };
        let caller = |random: &mut Random| (0..PARAMS).map(|n| gives(n, random)).collect();
        let callers = (0..6).map(|_| caller(random)).collect();
        let body = uses(random, PARAMS, 1);
        Wide {
            types,
            defaults,
            body,
            callers,
        }
    }

    /// Whether something refuses that is a value of each type. A lambda that is one can
    /// have been given any functions for the parameters around it.
    fn by_type(&self) -> [bool; 2] {
        let mut refuses = [false; 2];
        for caller in &self.callers {
            for (place, &given) in caller.iter().enumerate() {
                refuses[self.types[place]] |= given == Some(true);
            }
        }
        // Once for each type, since each can wait for the other one.
        for _ in 0..3 {
            for (place, default) in (FIRST..).zip(&self.defaults) {
                refuses[self.types[place]] |= match &default.value {
                    Value::Named(is_refused) => *is_refused,
                    Value::Lambda(uses) => {
                        let mut open = uses.iter().filter(|(_, how)| *how == Called::Open);
                        open.any(|&(n, _)| refuses[self.types[n]])
                    }
                    Value::Param(_) => false,
                };
            }
        }
        refuses
    }

    /// What is expected of a caller, if so many parameters are followed.
    fn expected(&self, caller: &[Option<bool>], limit: usize) -> &'static str {
        let mut more = limit - 1;
        // Those that are left out, each with what is followed of its uses.
        let mut left_out: Vec<(usize, &Fallback, Vec<usize>, Vec<usize>)> = Vec::new();
        for (place, default) in (FIRST..).zip(&self.defaults) {
            if caller[place].is_some() {
                continue;
            }
            let later: &[_] = match &default.value {
                Value::Lambda(uses) => uses,
                _ => &[],
            };
            let is_used = |n: &usize| {
                let mut all = default.now.iter().chain(later);
                all.any(|&(used, how)| used == *n && how != Called::TakesAll)
            };
            let mut followed: Vec<usize> = (0..place).filter(is_used).collect();
            let rest = followed.split_off(followed.len().min(1 + more));
            more -= followed.len().saturating_sub(1);
            left_out.push((place, default, followed, rest));
        }
        // The parameters that the call lets out.
        let opened = |uses: &Uses, n: usize| uses.contains(&(n, Called::Open));
        let mut out: [bool; PARAMS] = std::array::from_fn(|n| opened(&self.body, n));
        // Each default names those before it only, so this goes backwards once.
        for (place, default, followed, _) in left_out.iter().rev() {
            for &n in followed {
                out[n] |= opened(&default.now, n);
                if let (true, Value::Lambda(uses)) = (default.now.is_empty(), &default.value) {
                    out[n] |= out[*place] && opened(uses, n);
                }
            }
            if let (true, Value::Param(n)) = (default.now.is_empty(), &default.value) {
                out[*n] |= out[*place];
            }
        }
        let is_given = |n: usize| match caller[n] {
            Some(refuses) => refuses,
            None => {
                let Fallback { now, value } = &self.defaults[n - FIRST];
                now.is_empty() && matches!(value, Value::Named(true))
            }
        };
        if (0..PARAMS).any(|n| out[n] && is_given(n)) {
            return "can";
        }
        let refuses = self.by_type();
        let is_doubt = left_out.iter().any(|(place, default, _, rest)| {
            if !default.now.is_empty() {
                let mut rest = rest.iter().filter(|&&n| opened(&default.now, n));
                return rest.any(|&n| refuses[self.types[n]])
                    || out[*place] && refuses[self.types[*place]];
            }
            let Value::Lambda(uses) = &default.value else {
                return false;
            };
            let mut rest = rest.iter().filter(|&&n| opened(uses, n));
            out[*place] && rest.any(|&n| refuses[self.types[n]])
        });
        if is_doubt { "unclear" } else { "-" }
    }

    fn draw(&self) -> (World, Vec<DefId>) {
        let mut w = World::with_room(300);
        let forbidden = w.lib("Forbidden");
        let results = [Ty::INT, Ty::BOOL];
        let quiet = results.map(|ty| w.function("quiet", &[], ty, |d| value_of(d, ty)));
        let refuses = results.map(|ty| w.function("refuses", &[], ty, |d| d.throws(forbidden)));
        let named = |d: &mut Draw<'_>, ty: usize, is_refused: bool| {
            d.named(if is_refused { refuses[ty] } else { quiet[ty] })
        };
        let types = results.map(|ty| w.types().function(&[], ty));
        let types: Vec<Ty> = self.types.iter().map(|&ty| types[ty]).collect();
        let calls = |d: &mut Draw<'_>, uses: &Uses, last: ExprId| {
            let mut stmts = Vec::new();
            for &(n, how) in uses {
                let ty = results[self.types[n]];
                let p = d.param(n);
                let mut called = d.call_value(p, vec![]);
                match how {
                    Called::Open => {}
                    Called::TakesIt => {
                        let (stmt, one) = (d.stmt(called), d.int());
                        let block = d.then(vec![stmt], one);
                        called = d.takes(block, forbidden);
                    }
                    Called::TakesAll => {
                        let other = value_of(d, ty);
                        called = d.catch(called, other);
                    }
                }
                stmts.push(d.stmt(called));
            }
            d.then(stmts, last)
        };
        let wide = with_defaults(
            &mut w,
            &types,
            FIRST,
            |d| {
                let one = d.int();
                calls(d, &self.body, one)
            },
            |d, place| {
                let Fallback { now, value } = &self.defaults[place - FIRST];
                let ty = self.types[place];
                let value = match value {
                    Value::Named(is_refused) => named(d, ty, *is_refused),
                    Value::Param(n) => d.param(*n),
                    Value::Lambda(uses) => {
                        let last = value_of(d, results[ty]);
                        let block = calls(d, uses, last);
                        d.thunk(block)
                    }
                };
                match now.is_empty() {
                    true => value,
                    false => calls(d, now, value),
                }
            },
        );
        let caller = |given: &Vec<Option<bool>>| {
            w.function("calls", &[], Ty::INT, |d| {
                let values = given.iter().zip(&self.types);
                let values = values.map(|(given, &ty)| given.map(|given| named(d, ty, given)));
                let values = values.collect();
                gives(d, wide, values)
            })
        };
        let callers = self.callers.iter().map(caller).collect();
        (w, callers)
    }
}

/// `1` or `true`.
fn value_of(d: &mut Draw<'_>, ty: Ty) -> ExprId {
    if ty == Ty::BOOL { d.yes() } else { d.int() }
}

/// Programs with a function of 16 parameters, whose defaults together use many more than
/// the limit, against what the notes say in so many words.
#[test]
fn what_is_followed_and_what_is_not() {
    let mut counts = [0; 3];
    let mut because_of_the_limit = 0;
    for seed in 0..250 {
        let wide = Wide::by_chance(&mut Random(seed));
        let (w, callers) = wide.draw();
        let made = w.finish();
        let calls = made.calls();
        let mut refusals = Refusals::new(&calls);
        for (n, (&def, caller)) in callers.iter().zip(&wide.callers).enumerate() {
            let answer = refusals.of(made.body(def));
            let (kind, found) = match answer {
                Refusal::Never => (0, "-"),
                Refusal::Unclear { .. } => (1, "unclear"),
                Refusal::Can => (2, "can"),
            };
            let expected = wide.expected(caller, 32);
            assert_eq!(found, expected, "the caller {n} of {seed}: {wide:#?}");
            let alone = Refusals::new(&calls).of(made.body(def));
            assert_eq!(alone, answer, "the caller {n} of {seed} alone");
            counts[kind] += 1;
            if expected != wide.expected(caller, usize::MAX) {
                because_of_the_limit += 1;
            }
        }
    }
    eprintln!("{counts:?}, {because_of_the_limit} because of the limit");
    assert!(counts.iter().all(|&count| count > 100), "{counts:?}");
    assert!(because_of_the_limit > 50, "{because_of_the_limit}");
}
