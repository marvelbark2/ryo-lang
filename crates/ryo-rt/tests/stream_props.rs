//! Streams against a model of them that was written apart
//! (`stream_support/model.rs`): scripted producers and sources, the functions
//! over them in any combination, and readers that read, wait, stop, fail and are
//! cancelled. What everyone has done and when, how each stream ends and what is
//! logged has to be the same.

#[path = "stream_support/model.rs"]
mod model;
mod stream_support;
mod task_support;

use std::collections::VecDeque;
use std::future::{Future, poll_fn};
use std::pin::{Pin, pin};
use std::rc::Rc;
use std::task::{Context, Poll};
use std::time::Duration;

use model::{Answer, Function, Outcome, Read, Step, Traces, Tree, Who};
use proptest::collection::vec;
use proptest::option;
use proptest::prelude::*;
use proptest::test_runner::{Config, RngSeed};
use ryo_rt::abi::{Failure, Fault, FaultKind, Owned, SignalKind, Status, Value};
use ryo_rt::layout::Scalar;
use ryo_rt::signal::Moment;
use ryo_rt::stream::{Reader, Source};
use ryo_rt::task::{Nap, Task, TurnEnd};
use stream_support::*;
use task_support::{ended, failed, ms};

// ── The same with the runtime ──────────────────────────────────────────────

/// Writes down what everyone has done.
#[derive(Clone, Default)]
struct Book(Rc<std::cell::RefCell<Traces>>);

impl Book {
    fn says(&self, task: &Task<'_>, who: Who, what: impl std::fmt::Display) {
        let time = now(task);
        let line = model::line(time, what);
        self.0.borrow_mut().entry(who).or_default().push(line);
    }
}

fn now(task: &Task<'_>) -> u64 {
    let since = task.signals().source().moment().since(Moment::START);
    since.as_millis() as u64
}

fn named<'r>(who: u32, name: u32) -> Failure<'r> {
    let name = model::failure(who, name);
    Failure::Fault(Fault::new(FaultKind::Encoding, name))
}

/// A failure as the model shows it.
fn shown(failure: &Failure<'_>) -> String {
    match failure {
        Failure::Fault(fault) => fault.message.to_string(),
        other => stream_support::shown(other),
    }
}

/// The block of a producer.
fn block(w: &World, book: &Book, who: u32, steps: Vec<Step>) -> u32 {
    let (book, who_says) = (book.clone(), Who::Part(who));
    w.code(move |task, given| {
        let (book, steps) = (book.clone(), steps.clone());
        Box::pin(async move {
            let out = sink_of(&given);
            let mut result = Ok(());
            let mut deferred = Vec::new();
            let mut next = Some(steps);
            while let Some(steps) = next {
                for step in steps {
                    let ended = match step {
                        Step::Send(n) => {
                            let sent = send(&task, &out, number(n)).await;
                            sent.map(|()| book.says(&task, who_says, format_args!("sent {n}")))
                        }
                        Step::Sleep(time) => {
                            let slept = nap(&task, time).await;
                            slept.map(|()| book.says(&task, who_says, "slept"))
                        }
                        Step::Fail(name) => Err(named(who, name)),
                        Step::Defer(steps) => {
                            deferred.push(steps);
                            Ok(())
                        }
                    };
                    if let Err(failure) = ended {
                        let what = format!("fails with {}", shown(&failure));
                        book.says(&task, who_says, what);
                        if result.is_err() {
                            task.log(&failure);
                        } else {
                            result = Err(failure);
                        }
                        break;
                    }
                }
                next = deferred.pop();
            }
            book.says(&task, who_says, "over");
            result
        })
    })
}

struct Scripted {
    book: Book,
    who: u32,
    answers: VecDeque<Answer>,
    sleeps: Option<Nap>,
}

impl Source for Scripted {
    fn poll_next<'r>(
        &mut self,
        task: &Task<'r>,
        cx: &mut Context<'_>,
    ) -> Poll<ryo_rt::stream::Read<'r>>
    where
        Self: 'r,
    {
        let who = Who::Part(self.who);
        loop {
            if let Some(nap) = &mut self.sleeps
                && Pin::new(nap).poll(cx).is_pending()
            {
                return Poll::Pending;
            }
            self.sleeps = None;
            return Poll::Ready(match self.answers.pop_front() {
                Some(Answer::Item(n)) => {
                    self.book.says(task, who, format_args!("gives {n}"));
                    Ok(Some(number(n)))
                }
                Some(Answer::Fail(name)) => {
                    self.book.says(task, who, "fails");
                    Err(named(self.who, name))
                }
                Some(Answer::Sleep(time)) => {
                    self.book.says(task, who, "sleeps");
                    self.sleeps = Some(task.sleep(ms(time)));
                    continue;
                }
                None => {
                    self.book.says(task, who, "ends");
                    Ok(None)
                }
            });
        }
    }
}

/// The function of a `map` or a `filter`.
fn function(w: &World, book: &Book, who: u32, f: Function, keeps: bool) -> u32 {
    let book = book.clone();
    w.program().function(move |cx, given, out| {
        let n = given.int(0);
        book.says(cx.task().unwrap(), Who::Part(who), format_args!("f({n})"));
        if f.fails(n) {
            return cx.fail(named(who, 0));
        }
        out.put_value(Value::Scalar(match keeps {
            true => Scalar::Bool(f.keeps(n)),
            false => Scalar::Int(f.adds(n)),
        }))
        .unwrap();
        Status::Done
    })
}

fn stream<'r>(w: &World, book: &Book, task: &Task<'r>, tree: &Tree) -> Owned<'r> {
    let below = |tree| stream(w, book, task, tree);
    match tree {
        Tree::Producer(who, steps) => w.stream(task, block(w, book, *who, steps.clone())),
        Tree::Source(who, answers) => {
            let scripted = Scripted {
                book: book.clone(),
                who: *who,
                answers: answers.iter().cloned().collect(),
                sleeps: None,
            };
            w.source(task, scripted)
        }
        Tree::Map(who, f, of) => {
            let f = function(w, book, *who, *f, false);
            w.map(task, &below(of), f).unwrap()
        }
        Tree::Filter(who, f, of) => {
            let f = function(w, book, *who, *f, true);
            w.filter(task, &below(of), f).unwrap()
        }
        Tree::Take(n, of) => w.take(task, &below(of), *n).unwrap(),
        Tree::Merge(a, b) => w.merge(task, &below(a), &below(b)).unwrap(),
    }
}

/// A read that is given up after `limit`.
async fn read_within<'r>(
    task: &Task<'r>,
    reader: &mut Reader<'r>,
    limit: Duration,
) -> Option<ryo_rt::stream::Read<'r>> {
    let mut read = pin!(reader.read(task));
    let mut limit = pin!(task.sleep(limit));
    poll_fn(|cx| match read.as_mut().poll(cx) {
        Poll::Ready(read) => Poll::Ready(Some(read)),
        Poll::Pending => limit.as_mut().poll(cx).map(|()| None),
    })
    .await
}

fn run(tree: &Tree, reads: &[Read], cancel: Option<u64>, by_next: bool) -> Outcome {
    let (w, book) = (World::new(), Book::default());
    let sim = w.sim();
    let end = w.turn(&sim, async |task| {
        let s = stream(&w, &book, task, tree);
        if let Some(time) = cancel {
            sim.raise_at(&task.signals(), ms(time), SignalKind::Cancel);
        }
        let mut reader = Reader::open(s);
        let says = |what: &str| book.says(task, Who::Reader, what);
        for read in reads {
            let got = match read {
                Read::Stop => break,
                Read::Fail => {
                    says("fails");
                    return Err(w.bad(task));
                }
                Read::Sleep(time) => {
                    if let Err(failure) = nap(task, *time).await {
                        says("Cancel");
                        return Err(failure);
                    }
                    continue;
                }
                Read::Next if by_next => Some(next(task, &mut reader).await),
                Read::Next => Some(reader.read(task).await),
                Read::NextWithin(limit) => read_within(task, &mut reader, ms(*limit)).await,
            };
            match got {
                None => says("gives up"),
                Some(Err(failure @ Failure::Signal(_))) => {
                    says("Cancel");
                    return Err(failure);
                }
                Some(Err(failure)) => says(&shown(&failure)),
                Some(read) => says(&seen(&read)),
            }
        }
        says("stops");
        Ok(())
    });
    let traces = std::mem::take(&mut *book.0.borrow_mut());
    let last = traces[&Who::Reader].last().unwrap().clone();
    let expected = match last.split_once(": ").unwrap().1 {
        "stops" => TurnEnd::Value(()),
        "fails" => failed("Bad"),
        _ => ended(SignalKind::Cancel),
    };
    assert_eq!(end, expected);
    let mut logged: Vec<_> = w.lines.take().into_iter().map(|l| in_short(&l)).collect();
    logged.sort_unstable();
    Outcome { traces, logged }
}

/// A line of the log as the model has it.
fn in_short(line: &str) -> String {
    let what = line
        .strip_prefix("logged ")
        .expect("nothing else is written down");
    match what.strip_prefix("signal ") {
        Some(kind) => kind.to_owned(),
        None => what.rsplit(": ").next().unwrap().to_owned(),
    }
}

// ── What is tried ──────────────────────────────────────────────────────────

fn plain_steps(most: usize) -> impl Strategy<Value = Vec<Step>> {
    let step = prop_oneof![
        6 => (-20_i64..40).prop_map(Step::Send),
        3 => (1_u64..5).prop_map(Step::Sleep),
        1 => (1_u32..9).prop_map(Step::Fail),
    ];
    vec(step, 0..most)
}

fn steps() -> impl Strategy<Value = Vec<Step>> {
    let part = prop_oneof![
        4 => plain_steps(5),
        1 => plain_steps(3).prop_map(|steps| vec![Step::Defer(steps)]),
    ];
    vec(part, 1..4).prop_map(|parts| parts.concat())
}

fn answers() -> impl Strategy<Value = Vec<Answer>> {
    let answer = prop_oneof![
        6 => (-20_i64..40).prop_map(Answer::Item),
        2 => (1_u64..5).prop_map(Answer::Sleep),
        1 => (1_u32..9).prop_map(Answer::Fail),
    ];
    vec(answer, 0..8)
}

fn a_function() -> impl Strategy<Value = Function> {
    (1_i64..5, option::weighted(0.3, 0_i64..11))
        .prop_map(|(with, fails_at)| Function { with, fails_at })
}

fn tree() -> impl Strategy<Value = Tree> {
    let leaf = prop_oneof![
        3 => steps().prop_map(|steps| Tree::Producer(0, steps)),
        1 => answers().prop_map(|answers| Tree::Source(0, answers)),
    ];
    let tree = leaf.prop_recursive(4, 12, 2, |of| {
        let of = move || of.clone().prop_map(Box::new);
        prop_oneof![
            1 => (a_function(), of()).prop_map(|(f, of)| Tree::Map(0, f, of)),
            1 => (a_function(), of()).prop_map(|(f, of)| Tree::Filter(0, f, of)),
            1 => (0_i64..6, of()).prop_map(|(n, of)| Tree::Take(n, of)),
            3 => (of(), of()).prop_map(|(a, b)| Tree::Merge(a, b)),
        ]
    });
    tree.prop_map(|mut tree| {
        number_parts(&mut tree, &mut 0);
        tree
    })
}

/// Gives each part a number of its own.
fn number_parts(tree: &mut Tree, last: &mut u32) {
    match tree {
        Tree::Producer(who, _) | Tree::Source(who, _) => {
            *last += 1;
            *who = *last;
        }
        Tree::Map(who, _, of) | Tree::Filter(who, _, of) => {
            *last += 1;
            *who = *last;
            number_parts(of, last);
        }
        Tree::Take(_, of) => number_parts(of, last),
        Tree::Merge(a, b) => {
            number_parts(a, last);
            number_parts(b, last);
        }
    }
}

fn reads() -> impl Strategy<Value = Vec<Read>> {
    let read = prop_oneof![
        12 => Just(Read::Next),
        2 => (1_u64..6).prop_map(Read::NextWithin),
        3 => (1_u64..6).prop_map(Read::Sleep),
        1 => Just(Read::Stop),
        1 => Just(Read::Fail),
    ];
    vec(read, 0..24)
}

fn config(cases: u32) -> Config {
    Config {
        cases: if cfg!(miri) { 3 } else { cases },
        failure_persistence: None,
        rng_seed: RngSeed::Fixed(16),
        ..Config::default()
    }
}

proptest! {
    #![proptest_config(config(4_000))]

    /// Any stream with any reader.
    #[test]
    fn streams_do_what_the_model_does(
        tree in tree(),
        reads in reads(),
        cancel in option::weighted(0.3, 1_u64..12),
        by_next in any::<bool>(),
    ) {
        prop_assert_eq!(run(&tree, &reads, cancel, by_next), model::run(&tree, &reads, cancel));
    }

    /// One producer and a reader that goes on to the end, where more of the
    /// steps are taken than above.
    #[test]
    fn a_producer_does_what_the_model_does(steps in steps(), reads in reads()) {
        let tree = Tree::Producer(1, steps);
        prop_assert_eq!(run(&tree, &reads, None, true), model::run(&tree, &reads, None));
    }
}
