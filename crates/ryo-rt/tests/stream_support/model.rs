//! What a stream does, said a second time: over lists of steps and numbers, with
//! a clock and a queue of its own, and nothing of the runtime in it.
//!
//! A task runs until it has to wait. Those that can go on wait in a queue, in the
//! order in which they were woken. When the queue is empty, time goes on to the
//! next timer.

use std::collections::{BTreeMap, VecDeque};

/// One step of a producer or of what it has deferred.
#[derive(Clone, Debug)]
pub enum Step {
    Send(i64),
    Sleep(u64),
    /// The block fails with a failure of this name.
    Fail(u32),
    /// These run when the block ends, whatever comes of it, the last ones first.
    Defer(Vec<Step>),
}

/// One answer of a source.
#[derive(Clone, Debug)]
pub enum Answer {
    Item(i64),
    /// It has nothing for so long.
    Sleep(u64),
    Fail(u32),
}

/// What a function makes of an item.
#[derive(Clone, Copy, Debug)]
pub struct Function {
    /// `map` adds this. `filter` keeps what it does not divide.
    pub with: i64,
    /// It fails for the item that has this remainder by 11, if there is one.
    pub fails_at: Option<i64>,
}

impl Function {
    pub fn fails(self, n: i64) -> bool {
        self.fails_at == Some(n.rem_euclid(11))
    }

    pub fn adds(self, n: i64) -> i64 {
        n + self.with
    }

    pub fn keeps(self, n: i64) -> bool {
        n % self.with != 0
    }
}

/// A stream. Each part has a number, by which its failures and what it has done
/// are known.
#[derive(Clone, Debug)]
pub enum Tree {
    Producer(u32, Vec<Step>),
    Source(u32, Vec<Answer>),
    Map(u32, Function, Box<Tree>),
    Filter(u32, Function, Box<Tree>),
    Take(i64, Box<Tree>),
    Merge(Box<Tree>, Box<Tree>),
}

/// One step of the reader. After the last it stops.
#[derive(Clone, Debug)]
pub enum Read {
    Next,
    /// Gives up after so long.
    NextWithin(u64),
    Sleep(u64),
    Stop,
    Fail,
}

/// Who has done something: the reader, or a part of the stream.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Who {
    Reader,
    Part(u32),
}

/// What everyone has done, each with the time of it.
pub type Traces = BTreeMap<Who, Vec<String>>;

#[derive(PartialEq, Eq, Debug, Default)]
pub struct Outcome {
    pub traces: Traces,
    /// The failures that were logged, sorted.
    pub logged: Vec<String>,
}

pub fn line(time: u64, what: impl std::fmt::Display) -> String {
    format!("{time}: {what}")
}

/// The failure of the part `who` with the name `name`.
pub fn failure(who: u32, name: u32) -> String {
    format!("{who}.{name}")
}

#[derive(Clone, PartialEq, Debug)]
enum Failure {
    /// An error or a fault.
    Named(String),
    Cancel,
}

impl Failure {
    fn shown(&self) -> String {
        match self {
            Failure::Named(name) => name.clone(),
            Failure::Cancel => "Cancel".to_owned(),
        }
    }
}

type Got = Result<Option<i64>, Failure>;

/// What is still to be read.
enum Node {
    Nothing,
    /// A producer that nobody has read from.
    Unread(Box<Tree>),
    /// The items of a task.
    Of(usize),
    Source(u32, VecDeque<Answer>, Option<Timer>),
    Take(Box<Node>, i64),
    /// Two, and which of them is asked first.
    Merge(Box<[Node; 2]>, usize),
}

type Timer = (u64, u64);

/// Between a producing task and whoever reads it.
#[derive(Default)]
struct Meeting {
    /// The reader has asked, and has got nothing since.
    asked: bool,
    given: Option<i64>,
    /// The item of the producer, if that waits for a reader.
    offered: Option<i64>,
    ended: Option<Got>,
    /// The reader has gone.
    left: bool,
    /// And it did not take the item that was offered.
    refused: bool,
}

/// What a task waits for.
enum Waits {
    Nothing,
    Timer(Timer),
    /// That its item is taken.
    Taker,
    /// An item, until the timer.
    Item(Option<Timer>),
}

enum Work {
    Reader(VecDeque<Read>),
    Block(Block),
    Each { keeps: bool, f: Function, of: Node },
    Over,
}

struct Block {
    steps: VecDeque<Step>,
    /// The first of them has begun, and waits.
    under_way: bool,
    deferred: Vec<Vec<Step>>,
    /// The body is over, and the deferred steps run.
    ending: bool,
    result: Result<(), Failure>,
}

struct Task {
    who: Who,
    /// Who reads what it produces.
    reader: usize,
    meeting: Meeting,
    work: Work,
    waits: Waits,
    begun: bool,
    cancelled: bool,
    unwinds: bool,
}

pub struct Model {
    now: u64,
    timers: BTreeMap<Timer, usize>,
    made: u64,
    ready: VecDeque<usize>,
    tasks: Vec<Task>,
    /// What the reader reads.
    stream: Node,
    outcome: Outcome,
}

/// Reads `tree` by the steps `reads`, and cancels the reader after `cancel`.
pub fn run(tree: &Tree, reads: &[Read], cancel: Option<u64>) -> Outcome {
    let mut m = Model {
        now: 0,
        timers: BTreeMap::new(),
        made: 0,
        ready: VecDeque::new(),
        tasks: Vec::new(),
        stream: unread(tree.clone()),
        outcome: Outcome::default(),
    };
    let work = Work::Reader(reads.iter().cloned().collect());
    m.begin(Who::Reader, 0, work);
    let mut cancel = cancel;
    loop {
        if let Some(task) = m.ready.pop_front() {
            m.step(task);
            continue;
        }
        let next = m.timers.first_key_value().map(|(&(at, _), _)| at);
        let Some(at) = next.into_iter().chain(cancel).min() else {
            break;
        };
        m.now = at;
        while let Some((&(due, n), &task)) = m.timers.first_key_value()
            && due <= at
        {
            m.timers.remove(&(due, n));
            m.wake(task);
        }
        if cancel == Some(at) {
            cancel = None;
            m.cancel(0);
        }
    }
    m.outcome.logged.sort_unstable();
    m.outcome
}

fn unread(tree: Tree) -> Node {
    match tree {
        Tree::Source(who, answers) => Node::Source(who, answers.into(), None),
        Tree::Take(0, _) => Node::Nothing,
        Tree::Take(n, of) => Node::Take(Box::new(unread(*of)), n),
        Tree::Merge(a, b) => Node::Merge(Box::new([unread(*a), unread(*b)]), 0),
        producing => Node::Unread(Box::new(producing)),
    }
}

impl Model {
    fn begin(&mut self, who: Who, reader: usize, work: Work) -> usize {
        self.tasks.push(Task {
            who,
            reader,
            meeting: Meeting::default(),
            work,
            waits: Waits::Nothing,
            begun: false,
            cancelled: false,
            unwinds: false,
        });
        self.ready.push_back(self.tasks.len() - 1);
        self.tasks.len() - 1
    }

    fn wake(&mut self, task: usize) {
        if !self.ready.contains(&task) {
            self.ready.push_back(task);
        }
    }

    fn timer(&mut self, task: usize, time: u64) -> Timer {
        self.made += 1;
        let timer = (self.now + time, self.made);
        self.timers.insert(timer, task);
        timer
    }

    fn says(&mut self, who: Who, what: impl std::fmt::Display) {
        let line = line(self.now, what);
        self.outcome.traces.entry(who).or_default().push(line);
    }

    fn logs(&mut self, failure: &Failure) {
        self.outcome.logged.push(failure.shown());
    }

    fn cancel(&mut self, task: usize) {
        let t = &mut self.tasks[task];
        if !matches!(t.work, Work::Over) {
            t.cancelled = true;
            self.wake(task);
        }
    }

    // ── Reading ────────────────────────────────────────────────────────

    /// Asks `node` for an item, for `task`. None if there is nothing yet.
    fn ask(&mut self, node: &mut Node, task: usize) -> Option<Got> {
        if let Node::Unread(_) = node {
            self.start(node, task);
        }
        let got = match node {
            Node::Nothing | Node::Unread(_) => return Some(Ok(None)),
            Node::Of(of) => {
                let of = *of;
                let meeting = &mut self.tasks[of].meeting;
                if let Some(item) = meeting.given.take() {
                    Some(Ok(Some(item)))
                } else if let Some(item) = meeting.offered.take() {
                    self.wake(of);
                    Some(Ok(Some(item)))
                } else if let Some(ended) = meeting.ended.take() {
                    Some(ended)
                } else {
                    meeting.asked = true;
                    None
                }
            }
            Node::Source(who, answers, sleeps) => {
                if sleeps.is_some_and(|(at, _)| at > self.now) {
                    return None;
                }
                *sleeps = None;
                let who = *who;
                let (what, got) = match answers.pop_front() {
                    Some(Answer::Item(n)) => (format!("gives {n}"), Some(Ok(Some(n)))),
                    Some(Answer::Fail(name)) => {
                        let failure = Failure::Named(failure(who, name));
                        ("fails".to_owned(), Some(Err(failure)))
                    }
                    Some(Answer::Sleep(time)) => {
                        *sleeps = Some(self.timer(task, time));
                        ("sleeps".to_owned(), None)
                    }
                    None => ("ends".to_owned(), Some(Ok(None))),
                };
                self.says(Who::Part(who), what);
                got
            }
            Node::Take(of, left) => {
                let got = self.ask(of, task);
                if let Some(Ok(Some(n))) = got {
                    *left -= 1;
                    if *left == 0 {
                        self.leave(node);
                    }
                    return Some(Ok(Some(n)));
                }
                got
            }
            Node::Merge(sides, first) => {
                // The first read starts both.
                for side in sides.iter_mut() {
                    self.start(side, task);
                }
                let mut ended = 0;
                let mut got = None;
                for side in [*first, 1 - *first] {
                    match self.ask(&mut sides[side], task) {
                        None => {}
                        Some(Ok(None)) => ended += 1,
                        some => {
                            *first = 1 - side;
                            got = some;
                            break;
                        }
                    }
                }
                if ended == 2 {
                    got = Some(Ok(None));
                }
                got
            }
        };
        if matches!(got, Some(Ok(None) | Err(_))) {
            self.leave(node);
        }
        got
    }

    /// Starts every producer that `node` reads and that has not started.
    fn start(&mut self, node: &mut Node, reader: usize) {
        match node {
            Node::Unread(tree) => {
                let (who, work) = match (**tree).clone() {
                    Tree::Producer(who, steps) => (
                        who,
                        Work::Block(Block {
                            steps: steps.into(),
                            under_way: false,
                            deferred: Vec::new(),
                            ending: false,
                            result: Ok(()),
                        }),
                    ),
                    Tree::Map(who, f, of) => (
                        who,
                        Work::Each {
                            keeps: false,
                            f,
                            of: unread(*of),
                        },
                    ),
                    Tree::Filter(who, f, of) => (
                        who,
                        Work::Each {
                            keeps: true,
                            f,
                            of: unread(*of),
                        },
                    ),
                    other => unreachable!("{other:?} has no task"),
                };
                *node = Node::Of(self.begin(Who::Part(who), reader, work));
            }
            Node::Take(of, _) => self.start(of, reader),
            Node::Merge(sides, _) => {
                for side in sides.iter_mut() {
                    self.start(side, reader);
                }
            }
            Node::Nothing | Node::Of(_) | Node::Source(..) => {}
        }
    }

    /// The reader of `node` goes.
    fn leave(&mut self, node: &mut Node) {
        match std::mem::replace(node, Node::Nothing) {
            Node::Nothing | Node::Unread(_) => {}
            Node::Source(_, _, sleeps) => {
                if let Some(timer) = sleeps {
                    self.timers.remove(&timer);
                }
            }
            Node::Take(mut of, _) => self.leave(&mut of),
            Node::Merge(mut sides, _) => {
                for side in sides.iter_mut() {
                    self.leave(side);
                }
            }
            Node::Of(task) => {
                let meeting = &mut self.tasks[task].meeting;
                meeting.left = true;
                meeting.refused = meeting.offered.take().is_some();
                meeting.given = None;
                match meeting.ended.take() {
                    Some(Err(failure @ Failure::Named(_))) => self.logs(&failure),
                    Some(_) => {}
                    None => self.cancel(task),
                }
            }
        }
    }

    // ── Producing ──────────────────────────────────────────────────────

    /// Passes `item` on. Says whether the task has to wait.
    fn send(&mut self, task: usize, item: i64) -> Result<bool, Failure> {
        let reader = self.tasks[task].reader;
        let meeting = &mut self.tasks[task].meeting;
        if meeting.left {
            return Err(Failure::Cancel);
        }
        if !std::mem::take(&mut meeting.asked) {
            meeting.offered = Some(item);
            self.tasks[task].waits = Waits::Taker;
            return Ok(true);
        }
        meeting.given = Some(item);
        self.wake(reader);
        Ok(false)
    }

    /// What `task` produces has ended, and so has its turn.
    fn end(&mut self, task: usize, result: Result<(), Failure>) {
        self.tasks[task].work = Work::Over;
        self.tell(task, result);
        // A turn that is stopped stops all that was started from it (§11.3), also
        // by those that it has started. Here a turn is started by its reader.
        if self.tasks[task].cancelled {
            for other in task + 1..self.tasks.len() {
                if !self.tasks[other].cancelled && self.comes_from(other, task) {
                    self.cancel(other);
                }
            }
        }
    }

    fn comes_from(&self, mut task: usize, from: usize) -> bool {
        while task > from {
            task = self.tasks[task].reader;
        }
        task == from
    }

    /// Tells the reader of the end, or the log.
    fn tell(&mut self, task: usize, result: Result<(), Failure>) {
        let reader = self.tasks[task].reader;
        let meeting = &mut self.tasks[task].meeting;
        if meeting.left {
            if let Err(failure @ Failure::Named(_)) = result {
                self.logs(&failure);
            }
            return;
        }
        meeting.ended = Some(result.map(|()| None));
        if std::mem::take(&mut meeting.asked) {
            self.wake(reader);
        }
    }

    /// Whether the wait of `task` is over, and with what. One for an item is
    /// over as soon as the task runs: it has to ask again.
    fn waited(&mut self, task: usize) -> Option<Result<(), Failure>> {
        let now = self.now;
        let t = &mut self.tasks[task];
        let over = match t.waits {
            Waits::Nothing => return Some(Ok(())),
            Waits::Timer((at, _)) => at <= now,
            Waits::Taker => t.meeting.offered.is_none(),
            Waits::Item(_) => true,
        };
        // A signal comes before a result, and once.
        if t.cancelled && !std::mem::replace(&mut t.unwinds, t.cancelled) {
            (t.meeting.offered, t.meeting.refused) = (None, false);
            let waits = std::mem::replace(&mut t.waits, Waits::Nothing);
            if let Waits::Timer(timer) | Waits::Item(Some(timer)) = waits {
                self.timers.remove(&timer);
            }
            return Some(Err(Failure::Cancel));
        }
        if over && !matches!(t.waits, Waits::Item(_)) {
            t.waits = Waits::Nothing;
            // One that is stopped already, and waits in deferred code.
            if std::mem::take(&mut t.meeting.refused) {
                return Some(Err(Failure::Cancel));
            }
        }
        over.then_some(Ok(()))
    }

    // ── Running ────────────────────────────────────────────────────────

    fn step(&mut self, task: usize) {
        let t = &mut self.tasks[task];
        if !std::mem::replace(&mut t.begun, true) && t.cancelled {
            // It never begins.
            self.end(task, Err(Failure::Cancel));
            return;
        }
        match std::mem::replace(&mut t.work, Work::Over) {
            Work::Over => {}
            Work::Block(block) => self.step_block(task, block),
            Work::Each { keeps, f, of } => self.step_each(task, keeps, f, of),
            Work::Reader(reads) => self.step_reader(task, reads),
        }
    }

    /// Begins `step` of a block. Says whether it has to wait.
    fn begin_step(&mut self, task: usize, step: &Step, block: &mut Block) -> Result<bool, Failure> {
        match step {
            Step::Send(n) => self.send(task, *n),
            Step::Sleep(time) => {
                self.tasks[task].waits = Waits::Timer(self.timer(task, *time));
                Ok(true)
            }
            Step::Fail(name) => match self.tasks[task].who {
                Who::Part(who) => Err(Failure::Named(failure(who, *name))),
                Who::Reader => unreachable!("the reader has no block"),
            },
            Step::Defer(steps) => {
                block.deferred.push(steps.clone());
                Ok(false)
            }
        }
    }

    fn step_block(&mut self, task: usize, mut block: Block) {
        let who = self.tasks[task].who;
        loop {
            let ended = if block.under_way {
                let Some(ended) = self.waited(task) else {
                    self.tasks[task].work = Work::Block(block);
                    return;
                };
                block.under_way = false;
                ended
            } else if let Some(step) = block.steps.front().cloned() {
                match self.begin_step(task, &step, &mut block) {
                    Ok(true) => {
                        block.under_way = true;
                        continue;
                    }
                    Ok(false) => Ok(()),
                    Err(failure) => Err(failure),
                }
            } else {
                block.ending = true;
                match block.deferred.pop() {
                    Some(steps) => block.steps = steps.into(),
                    None => break,
                }
                continue;
            };
            match (ended, block.steps.pop_front()) {
                (Ok(()), Some(Step::Send(n))) => self.says(who, format_args!("sent {n}")),
                (Ok(()), Some(Step::Sleep(_))) => self.says(who, "slept"),
                (Ok(()), _) => {}
                (Err(failure), _) => {
                    self.says(who, format_args!("fails with {}", failure.shown()));
                    // The rest of these steps does not run. Deferred ones that
                    // fail while the block fails already are a line in the log.
                    block.steps.clear();
                    if block.result.is_err() {
                        self.logs(&failure);
                    } else {
                        block.result = Err(failure);
                    }
                }
            }
        }
        self.says(who, "over");
        self.end(task, block.result);
    }

    fn step_each(&mut self, task: usize, keeps: bool, f: Function, mut of: Node) {
        let who = self.tasks[task].who;
        let result = loop {
            match self.waited(task) {
                Some(Ok(())) => {}
                Some(Err(failure)) => break Err(failure),
                None => {
                    self.tasks[task].work = Work::Each { keeps, f, of };
                    return;
                }
            }
            let n = match self.ask(&mut of, task) {
                None => {
                    self.tasks[task].waits = Waits::Item(None);
                    self.tasks[task].work = Work::Each { keeps, f, of };
                    return;
                }
                Some(Ok(Some(n))) => n,
                Some(Ok(None)) => break Ok(()),
                Some(Err(failure)) => break Err(failure),
            };
            self.tasks[task].waits = Waits::Nothing;
            self.says(who, format_args!("f({n})"));
            if f.fails(n) {
                let Who::Part(who) = who else {
                    unreachable!("the reader has no function");
                };
                break Err(Failure::Named(failure(who, 0)));
            }
            let passes = if keeps {
                f.keeps(n).then_some(n)
            } else {
                Some(f.adds(n))
            };
            if let Some(n) = passes
                && let Err(failure) = self.send(task, n)
            {
                break Err(failure);
            }
        };
        self.leave(&mut of);
        self.end(task, result);
    }

    fn step_reader(&mut self, task: usize, mut reads: VecDeque<Read>) {
        let mut stream = std::mem::replace(&mut self.stream, Node::Nothing);
        let ending = loop {
            match self.waited(task) {
                Some(Ok(())) => {}
                Some(Err(failure)) => break failure.shown(),
                None => {
                    self.stream = stream;
                    self.tasks[task].work = Work::Reader(reads);
                    return;
                }
            }
            let limit = match reads.front() {
                None | Some(Read::Stop) => break "stops".to_owned(),
                Some(Read::Fail) => break "fails".to_owned(),
                Some(&Read::Sleep(time)) => {
                    reads.pop_front();
                    self.tasks[task].waits = Waits::Timer(self.timer(task, time));
                    continue;
                }
                Some(Read::Next) => None,
                Some(&Read::NextWithin(limit)) => Some(limit),
            };
            let what = match self.ask(&mut stream, task) {
                Some(Ok(Some(n))) => n.to_string(),
                Some(Ok(None)) => "end".to_owned(),
                Some(Err(failure)) => failure.shown(),
                None => {
                    let until = match self.tasks[task].waits {
                        Waits::Item(until) => until,
                        // It has just begun.
                        _ => limit.map(|limit| self.timer(task, limit)),
                    };
                    self.tasks[task].waits = Waits::Item(until);
                    if until.is_none_or(|(at, _)| at > self.now) {
                        self.stream = stream;
                        self.tasks[task].work = Work::Reader(reads);
                        return;
                    }
                    "gives up".to_owned()
                }
            };
            if let Waits::Item(Some(timer)) = self.tasks[task].waits {
                self.timers.remove(&timer);
            }
            self.tasks[task].waits = Waits::Nothing;
            reads.pop_front();
            self.says(Who::Reader, what);
        };
        self.says(Who::Reader, ending);
        self.leave(&mut stream);
    }
}
