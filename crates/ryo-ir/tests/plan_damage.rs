//! Damaged plans: each is refused, or is a value that keeps the rules.
//! Nothing panics, whatever the bytes are.
//!
//! The hash of a file tells every change (`image_damage.rs`), so here the bytes
//! are changed where they are plans, and put into a new image.

#[path = "plan_image.rs"]
mod image;
#[path = "plan_small.rs"]
mod small;

use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Mutex;

use image::Raw;
use ryo_ir::image::{ImageBuilder, ImageErrorKind, Section};
use ryo_ir::plan::{counts, read};
use ryo_plan::check::Entry;
use ryo_plan::examples;
use ryo_plan::id::{
    ClientId, CodecId, EnvId, ErrorPageId, EventId, HandlerPlanId, JobId, MarkupId, PartId, PlanId,
    ResultId, RouteId, ScheduleId, SocketId, SqlId, StatementId, TableId, TopicId,
};
use ryo_plan::{Counts, Plans};

/// What was changed: the bytes of a plan, the tables or the literals.
#[derive(Clone, Copy, PartialEq, Hash, Debug)]
enum Part {
    Plan(usize),
    Tables,
    Literals,
}

impl Part {
    fn all(raw: &Raw) -> Vec<Part> {
        let plans = (0..raw.plans.len()).map(Part::Plan);
        plans.chain([Part::Tables, Part::Literals]).collect()
    }

    fn bytes(self, raw: &Raw) -> &[u8] {
        match self {
            Part::Plan(n) => &raw.plans[n].2,
            Part::Tables => &raw.tables,
            Part::Literals => &raw.literals,
        }
    }

    fn bytes_mut(self, raw: &mut Raw) -> &mut Vec<u8> {
        match self {
            Part::Plan(n) => &mut raw.plans[n].2,
            Part::Tables => &mut raw.tables,
            Part::Literals => &mut raw.literals,
        }
    }
}

/// Whether every id that a value prints is one that there is. This is not
/// how the check looks: it goes over the fields, and could forget one.
fn assert_ids(value: &str, plans: &Plans, counts: &Counts) {
    let is_name = |c: char| c.is_ascii_alphanumeric();
    // An id prints as its type and the number, `TypeId(4)`.
    for (at, _) in value.match_indices("Id(") {
        let start = value[..at].rfind(|c| !is_name(c)).map_or(0, |n| n + 1);
        let name = &value[start..at + 2];
        let digits = &value[at + 3..];
        let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(0);
        // A text can have such letters too, and mean nothing.
        let (Ok(n), true) = (digits[..end].parse(), digits[end..].starts_with(')')) else {
            continue;
        };
        let there = match name {
            "TypeId" => n < counts.types,
            "FuncId" => n < counts.functions,
            "ConstId" => n < counts.constants,
            "LetId" => n < counts.lets,
            "ContextId" => n < counts.contexts,
            "PatternId" => n < counts.patterns,
            "PlanId" => plans.get(PlanId(n)).is_some(),
            "TableId" => plans.table(TableId(n)).is_some(),
            "SqlId" => plans.literal(SqlId(n)).is_some(),
            "CodecId" => plans.codec(CodecId(n)).is_some(),
            "RouteId" => plans.route(RouteId(n)).is_some(),
            "SocketId" => plans.socket(SocketId(n)).is_some(),
            "ResultId" => plans.result(ResultId(n)).is_some(),
            "StatementId" => plans.statement(StatementId(n)).is_some(),
            "PartId" => plans.part(PartId(n)).is_some(),
            "MarkupId" => plans.markup(MarkupId(n)).is_some(),
            "EnvId" => plans.env(EnvId(n)).is_some(),
            "ClientId" => plans.client(ClientId(n)).is_some(),
            "JobId" => plans.job_plan(JobId(n)).is_some(),
            "HandlerPlanId" => plans.handler_plan(HandlerPlanId(n)).is_some(),
            "ScheduleId" => plans.schedule(ScheduleId(n)).is_some(),
            "EventId" => plans.event(EventId(n)).is_some(),
            "TopicId" => plans.topic(TopicId(n)).is_some(),
            "ErrorPageId" => plans.error_page(ErrorPageId(n)).is_some(),
            other => panic!("another id: {other}"),
        };
        assert!(there, "{name} {n} names nothing");
    }
}

/// The hashes of the texts of the values that were taken. Their bytes are of
/// one form and all differ, so the values do, and no text may come twice.
#[derive(Default)]
struct Texts(Mutex<HashSet<u64>>);

impl Texts {
    fn is_new(&self, part: Part, text: &str) -> bool {
        let mut hasher = DefaultHasher::new();
        (part, text).hash(&mut hasher);
        self.0.lock().unwrap().insert(hasher.finish())
    }
}

/// Reads damaged bytes. Values that are taken keep the rules, print a text of
/// their own, and are written as they were read. `empty` is the image without
/// plans: to make its functions takes longer than all the rest.
fn try_one(
    raw: &Raw,
    part: Part,
    empty: &ImageBuilder,
    seen: &Texts,
    what: impl Fn() -> String,
) -> bool {
    let image = raw.image_of(empty.clone());
    let len = part.bytes(raw).len() as u64;
    let plans = match read(&image) {
        Ok(plans) => plans,
        Err(e) => {
            assert!(e.at <= len, "{}: {e}", what());
            assert!(!e.to_string().is_empty());
            // A fault in the bytes is where they were changed. One that the
            // check finds may be about another entry, which names this one.
            let of_bytes = matches!(
                e.kind,
                ImageErrorKind::Malformed(_) | ImageErrorKind::Trailing
            );
            let (section, entry) = match part {
                Part::Plan(n) => (Section::Plans, Some(n as u32)),
                Part::Tables => (Section::Tables, e.entry),
                Part::Literals => (Section::Sql, e.entry),
            };
            let here = (e.section, e.entry) == (Some(section), entry);
            assert!(here || !of_bytes, "{}: {e}", what());
            return false;
        }
    };
    let own = counts(&image);
    assert_eq!(plans.check(&own), Ok(()));
    let print = |entries: Vec<Entry>| -> String {
        let texts = entries.into_iter().map(|e| plans.entry(e).to_string());
        texts.collect()
    };
    let (value, text) = match part {
        Part::Plan(n) => {
            let id = PlanId(n as u32);
            let value = format!("{:?}", plans.get(id).unwrap());
            (value, print(vec![Entry::Plan(id)]))
        }
        Part::Tables => {
            let all = 0..plans.tables().len() as u32;
            let text = print(all.map(|n| Entry::Table(TableId(n))).collect());
            (format!("{:?}", plans.tables()), text)
        }
        Part::Literals => {
            let all = 0..plans.literals().len() as u32;
            let text = print(all.map(|n| Entry::Literal(SqlId(n))).collect());
            (format!("{:?}", plans.literals()), text)
        }
    };
    assert!(seen.is_new(part, &text), "{}: the text of another", what());
    assert_ids(&value, &plans, &own);
    let written = Raw::written_to(&plans, empty.clone());
    assert!(written == *raw, "{}: another form", what());
    true
}

/// Runs `one` for each of `jobs`, on four threads, and counts what is taken.
fn count<T: Sync>(jobs: &[T], one: impl Fn(&T) -> usize + Sync) -> usize {
    std::thread::scope(|s| {
        let run = |first: usize| {
            let one = &one;
            s.spawn(move || jobs.iter().skip(first).step_by(4).map(one).sum::<usize>())
        };
        let parts: Vec<_> = (0..4).map(run).collect();
        parts.into_iter().map(|p| p.join().unwrap()).sum()
    })
}

/// Changes every byte of `plans` in turn, by each of the values that `which`
/// gives for its place, and counts how many changes there are and how many
/// of them are taken.
fn change_each(
    plans: &Plans,
    of: &Counts,
    which: impl Fn(usize) -> Vec<u8> + Sync,
) -> (usize, usize) {
    let raw = Raw::written(plans, of);
    let empty = image::with(of);
    let seen = Texts::default();
    let mut places = Vec::new();
    for part in Part::all(&raw) {
        assert!(try_one(&raw, part, &empty, &seen, || format!(
            "{part:?} as it is"
        )));
        places.extend((0..part.bytes(&raw).len()).map(|at| (part, at)));
    }
    let taken = count(&places, |&(part, at)| {
        let mut raw = raw.clone();
        let good = part.bytes(&raw)[at];
        let mut taken = 0;
        for change in which(at) {
            part.bytes_mut(&mut raw)[at] = good ^ change;
            let what = || format!("{part:?}, byte {at} changed by {change:#04x}");
            taken += usize::from(try_one(&raw, part, &empty, &seen, what));
        }
        taken
    });
    let changes = (0..places.len()).map(|n| which(places[n].1).len()).sum();
    (changes, taken)
}

/// Ends each plan and each section too soon, wherever it can end, and counts
/// what is taken.
fn cut_each(plans: &Plans, of: &Counts) -> usize {
    let raw = Raw::written(plans, of);
    let empty = image::with(of);
    let seen = Texts::default();
    let mut cuts = Vec::new();
    for part in Part::all(&raw) {
        cuts.extend((0..part.bytes(&raw).len()).map(|n| (part, n)));
    }
    count(&cuts, |&(part, n)| {
        let mut raw = raw.clone();
        part.bytes_mut(&mut raw).truncate(n);
        let what = || format!("{n} bytes of {part:?}");
        usize::from(try_one(&raw, part, &empty, &seen, what))
    })
}

#[test]
fn plans_that_end_too_soon_are_refused() {
    // No plan here names a literal, and a section without bytes is one
    // without literals.
    assert_eq!(cut_each(&small::small(), &small::COUNTS), 1);
    assert_eq!(cut_each(&examples::nursery().plans, &examples::COUNTS), 0);
}

/// Every byte of the small plans, which have every type, with every other
/// value.
#[test]
fn a_wrong_byte_is_refused_or_is_another_value() {
    let every = |_| (1..=255).collect();
    let (changes, taken) = change_each(&small::small(), &small::COUNTS, every);
    assert!(changes > 200_000, "{changes}");
    // Another name or number is another value, so many are taken.
    assert!(taken > 10_000, "{taken}");
}

/// Every byte of the example, with one of its bits turned.
#[test]
fn a_wrong_bit_in_the_example() {
    let a_bit = |at: usize| vec![1 << (at % 8)];
    let plans = examples::nursery().plans;
    let (_, taken) = change_each(&plans, &examples::COUNTS, a_bit);
    assert!(taken > 1000, "{taken}");
}

/// Every byte of the example, with every other value. That takes minutes with
/// optimisation and an hour without, so without it each byte gets eight of
/// them, and every value has its turn at some byte.
#[test]
#[ignore = "takes minutes; run it with --release for every value"]
fn a_wrong_byte_in_the_example() {
    let which = |at: usize| -> Vec<u8> {
        if cfg!(debug_assertions) {
            let first = at * 8;
            (first..first + 8).map(|n| (n % 255 + 1) as u8).collect()
        } else {
            (1..=255).collect()
        }
    };
    let plans = examples::nursery().plans;
    let (changes, taken) = change_each(&plans, &examples::COUNTS, which);
    assert!(taken > changes / 100, "{taken} of {changes}");
}

/// The ids are looked for in the right words.
#[test]
fn an_id_that_names_nothing_is_seen() {
    let plans = small::small();
    let fails = |value: &str| {
        let value = value.to_owned();
        let plans = plans.clone();
        std::panic::catch_unwind(move || assert_ids(&value, &plans, &small::COUNTS)).is_err()
    };
    assert!(!fails(&format!("{plans:?}")));
    assert!(!fails("[TypeId(19), Ty { id: CodecId(15) }]"));
    assert!(!fails("\"Id(\" Id(x) TypeId(\")"));
    assert!(fails("Ty { id: TypeId(20) }"));
    assert!(fails("Some(CodecId(1))"));
    assert!(fails("OtherId(1)"));
}
