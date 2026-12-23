//! The shared lane: single statements of many turns on one connection.
//!
//! A statement outside of a transaction needs a connection only while it
//! runs. So the statements of all turns on a worker go one behind the other
//! into the pipe of one connection, each a flight of its own with its own
//! `Sync`: each commits or fails by itself, and the replies come in the order
//! of the flights. Statements that turns hand in before the executor comes
//! round to the lane share a write. Equal reads are not merged: each has to
//! see what is committed when it runs itself (§19.2(4)).
//!
//! A worker has no lane while it has no statement to send, mostly one while
//! it has, and more when one is not enough. A lane is a connection from the
//! [`pool`](crate::pool), asked for in its queue and given back as soon as
//! nothing is in its pipe.
//!
//! # Who drives it
//!
//! The one task that a worker has. A caller puts its statement into the
//! worker's list, wakes the task and waits; the task writes, reads and hands
//! out the outcomes. Rejected: that the callers do it, whoever is there
//! reading for all. That saves waking the task and being woken by it. But a
//! caller can go at any moment, by its deadline or because its turn was
//! cancelled, and then another one has to be found and woken to go on
//! reading, or, if there is none, a task after all. The state in which nobody
//! reads would be one that only shows when the timing is right.
//!
//! # What a caller can rely on
//!
//! - *No cancel request is ever sent on a lane.* It would stop whatever the
//!   server runs at that moment, which can be another turn's statement. A
//!   caller that is late or cancelled just goes, and the lane throws the
//!   reply away when it comes. (Interim, for §11.5(3): until then the
//!   statement keeps its connection busy.) A statement that was not sent yet
//!   is removed.
//! - *Nor has a statement a timeout at the server.* To set one with each
//!   flight costs more than the lane may, and one for the session would also
//!   end statements without a deadline, and those of whoever has the
//!   connection next.
//! - *If the connection breaks,* what was answered stands. A flight of which
//!   a byte may have left is lost, in doubt. One that was not sent goes on
//!   another connection, at its old place, and its caller notices nothing.
//! - *A plan out of date* (see [`Database`](crate::api::Database)) is
//!   prepared anew and the statement sent once more, since it did not run.
//! - *A statement that leaves a transaction open* costs the connection: what
//!   was behind it in the pipe may have run inside.
//!
//! # A slow statement
//!
//! delays every flight that was sent after it, and what is sent stays sent.
//! So a pipe holds [`Limits::pipe`] flights at most, and once its front has
//! run for [`Limits::slow`] the lane takes no more until that is answered.
//! While a statement waits that no lane takes, the worker asks the queue for
//! one more connection.
//!
//! One circle remains that the server does not see. A turn holds a lock on
//! its lease and runs a shared statement, which stands in a pipe behind one
//! that waits for that lock. The front waits for the lease, the turn for its
//! statement, the statement for the front. Only a deadline ends it.
//!
//! # Giving way
//!
//! A lane that is busy could keep its connection for ever. While somebody
//! waits in the pool's queue whom the connection would serve, it takes
//! [`Limits::give_way_flights`] more or goes on for
//! [`Limits::give_way_time`], whichever ends first; then it lets its pipe run
//! empty and gives the connection back, and what is left in the list waits at
//! the end of the queue.
//!
//! # Allocations
//!
//! The statement is copied, since its caller can go before the reply is read;
//! up to 4 KiB of parameters go into memory that is used again. The list, the
//! slots and the pipes keep theirs too. What is left are those of the
//! connection for the reply itself.

use std::collections::VecDeque;
use std::fmt;
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker, ready};
use std::time::{Duration, Instant};

use crate::api::{
    DbError, Deadline, ErrorKind, Failure, Flight, FlightReply, Params, SingleStatement,
    StatementResult, StepView, TxStatus,
};
use crate::conn::{Message, Pending};
use crate::pool::plans::Uses;
use crate::pool::queue::{Come, End, Newcomer, Number, Refusal, Role, Taken};
use crate::pool::shared::{Held, Home, Phase};
use crate::pool::worker::{Seat, Worker, refused};
use crate::pool::{Limits, lost};

/// Parameters of more bytes than this are copied into memory of their own;
/// for less there is some at hand.
const SMALL: usize = 4 * 1024;

/// Flights kept for their memory.
const SPARE: usize = 64;

/// How a statement ended, and the time until a connection first took it.
type Outcome = (Result<StatementResult, Failure>, Duration);

/// Runs one statement on the lanes of its worker.
pub(crate) async fn run(
    worker: &Rc<Worker>,
    statement: &SingleStatement,
    deadline: Deadline,
) -> Outcome {
    /// The caller's hold on its slot.
    struct Ticket<'a> {
        worker: &'a Rc<Worker>,
        slot: usize,
        done: bool,
    }
    impl Drop for Ticket<'_> {
        fn drop(&mut self) {
            if !self.done {
                let mut lanes = self.worker.lanes.borrow_mut();
                lanes.list.give_up(self.worker, self.slot);
            }
        }
    }

    let came = Instant::now();
    if deadline.has_passed(came) {
        let error = DbError::cancelled("the deadline had passed before the statement was sent");
        return (Err(Failure::new(0, error)), Duration::ZERO);
    }
    if let Some(refusal) = worker.refuses() {
        return (Err(Failure::new(0, refused(refusal))), Duration::ZERO);
    }
    let slot = worker
        .lanes
        .borrow_mut()
        .list
        .enter(statement, deadline, came);
    let mut ticket = Ticket {
        worker,
        slot,
        done: false,
    };
    worker.wake();
    let mut late = pin!(
        deadline
            .instant()
            .map(|at| tokio::time::sleep_until(at.into()))
    );
    std::future::poll_fn(|cx| {
        let list = &mut worker.lanes.borrow_mut().list;
        let outcome = match list.outcome(slot, cx.waker()) {
            Some(outcome) => outcome,
            None => {
                let late = late.as_mut().as_pin_mut();
                if !late.is_some_and(|late| late.poll(cx).is_ready()) {
                    return Poll::Pending;
                }
                list.give_up_late(worker, slot)
            }
        };
        ticket.done = true;
        Poll::Ready(outcome)
    })
    .await
}

// ── The list ────────────────────────────────────────────────────────────────

/// Where a statement is.
#[derive(Debug, Default)]
enum State {
    #[default]
    Vacant,
    /// In the list, unsent.
    Listed(Flight),
    /// In a pipe.
    Sent,
    /// In a pipe, and nobody waits for it any more.
    Abandoned,
    /// Its outcome is there to be fetched.
    Done(Result<StatementResult, Failure>),
}

/// A statement whose caller waits.
#[derive(Debug)]
struct Slot {
    state: State,
    /// Its place among the statements of the worker.
    order: u64,
    deadline: Deadline,
    came: Instant,
    /// How long until it was first handed to a connection.
    waited: Option<Duration>,
    /// Whether it was sent once more already, because what was prepared for
    /// it was out of date.
    again: bool,
    waker: Option<Waker>,
}

/// The statements of one worker, from their coming to their outcome.
#[derive(Debug, Default)]
pub(crate) struct List {
    slots: Vec<Slot>,
    vacant: Vec<usize>,
    /// The unsent ones: order and slot, in ascending order.
    listed: VecDeque<(u64, usize)>,
    next: u64,
    /// Memory to use again.
    spare: Vec<Flight>,
    params: Params,
}

impl List {
    fn enter(&mut self, statement: &SingleStatement, deadline: Deadline, came: Instant) -> usize {
        let order = self.next;
        self.next += 1;
        let slot = Slot {
            state: State::Listed(self.copy(statement)),
            order,
            deadline,
            came,
            waited: None,
            again: false,
            waker: None,
        };
        let index = match self.vacant.pop() {
            Some(index) => {
                self.slots[index] = slot;
                index
            }
            None => {
                self.slots.push(slot);
                self.slots.len() - 1
            }
        };
        self.listed.push_back((order, index));
        index
    }

    /// The statement's flight, for the lane to keep: the caller can go before
    /// the reply is read.
    fn copy(&mut self, statement: &SingleStatement) -> Flight {
        let flight = statement.as_flight();
        if let Some(StepView::Execute { params, .. }) = flight.step(0)
            && is_small(flight)
        {
            self.params.clear();
            for param in params.iter() {
                self.params.push(param.ty, param.value);
            }
            let mut copy = self.spare.pop().unwrap_or_default();
            if copy.execute(statement.statement(), &self.params).is_ok() {
                return copy;
            }
        }
        flight.clone()
    }

    /// Keeps a flight's memory for the next one.
    fn recycle(&mut self, mut flight: Flight) {
        if self.spare.len() < SPARE && is_small(&flight) {
            flight.clear();
            self.spare.push(flight);
        }
    }

    /// The outcome if there is one; otherwise `waker` is woken when there is.
    fn outcome(&mut self, index: usize, waker: &Waker) -> Option<Outcome> {
        let slot = &mut self.slots[index];
        if !matches!(slot.state, State::Done(_)) {
            match &mut slot.waker {
                Some(old) => old.clone_from(waker),
                None => slot.waker = Some(waker.clone()),
            }
            return None;
        }
        let waited = slot.waited.unwrap_or_else(|| slot.came.elapsed());
        match self.vacate(index) {
            State::Done(outcome) => Some((outcome, waited)),
            _ => None,
        }
    }

    /// The deadline of a statement has passed: its caller waits no longer.
    fn give_up_late(&mut self, worker: &Worker, index: usize) -> Outcome {
        let slot = &self.slots[index];
        let waited = slot.waited.unwrap_or_else(|| slot.came.elapsed());
        let failure = if matches!(slot.state, State::Listed(_)) {
            worker.link.counts.late.add(1);
            Failure::new(0, late())
        } else {
            let error = "the deadline passed while the reply to the statement was awaited";
            Failure::in_doubt(0, DbError::cancelled(error))
        };
        self.give_up(worker, index);
        (Err(failure), waited)
    }

    /// Nobody waits for the statement any more. Unsent it goes; otherwise
    /// its reply will be read and dropped.
    fn give_up(&mut self, worker: &Worker, index: usize) {
        let slot = &mut self.slots[index];
        match slot.state {
            State::Listed(_) => {
                let order = slot.order;
                if let Ok(at) = self
                    .listed
                    .binary_search_by_key(&order, |(order, _)| *order)
                {
                    self.listed.remove(at);
                }
                if let State::Listed(flight) = self.vacate(index) {
                    self.recycle(flight);
                }
                if self.listed.is_empty() {
                    // It may have been what a lane was asked for.
                    worker.link.wake();
                }
            }
            State::Sent => {
                slot.state = State::Abandoned;
                slot.waker = None;
                worker.link.counts.abandoned.add(1);
            }
            State::Done(_) => {
                self.vacate(index);
            }
            State::Vacant | State::Abandoned => {}
        }
    }

    fn vacate(&mut self, index: usize) -> State {
        self.vacant.push(index);
        self.slots[index].waker = None;
        std::mem::take(&mut self.slots[index].state)
    }

    /// The next unsent statement: its order and slot.
    fn first(&self) -> Option<(u64, usize)> {
        self.listed.front().copied()
    }

    /// Takes the first statement out of the list, to be sent; `None` if its
    /// deadline has passed, which its caller is told.
    fn take_first(&mut self, worker: &Worker, now: Instant) -> Option<Flight> {
        let (_, index) = self.listed.pop_front()?;
        let slot = &mut self.slots[index];
        if slot.deadline.has_passed(now) {
            worker.link.counts.late.add(1);
            self.finish(index, Err(Failure::new(0, late())));
            return None;
        }
        if slot.waited.is_none() {
            slot.waited = Some(now.saturating_duration_since(slot.came));
            worker.link.counts.shared.add(1);
        }
        match std::mem::replace(&mut slot.state, State::Sent) {
            State::Listed(flight) => Some(flight),
            _ => None,
        }
    }

    /// A statement was not sent after all, or did not run: it waits again, at
    /// its old place.
    fn put_back(&mut self, index: usize, flight: Flight) {
        let slot = &mut self.slots[index];
        if matches!(slot.state, State::Abandoned) {
            self.vacate(index);
            self.recycle(flight);
            return;
        }
        slot.state = State::Listed(flight);
        let order = slot.order;
        let at = self.listed.partition_point(|(other, _)| *other < order);
        self.listed.insert(at, (order, index));
    }

    /// The statement was answered, or will not be.
    fn finish(&mut self, index: usize, outcome: Result<StatementResult, Failure>) {
        let slot = &mut self.slots[index];
        if matches!(slot.state, State::Abandoned) {
            self.vacate(index);
            return;
        }
        let flight = std::mem::replace(&mut slot.state, State::Done(outcome));
        if let Some(waker) = slot.waker.take() {
            waker.wake();
        }
        if let State::Listed(flight) = flight {
            self.recycle(flight);
        }
    }

    /// No connection will come: every unsent statement fails.
    fn refuse(&mut self, refusal: &Refusal) {
        while let Some((_, index)) = self.listed.pop_front() {
            let failure = Failure::new(0, refused(refusal.clone()));
            self.finish(index, Err(failure));
        }
    }
}

fn late() -> DbError {
    DbError::cancelled("the deadline passed before the statement was sent")
}

fn is_small(flight: &Flight) -> bool {
    match flight.step(0) {
        Some(StepView::Execute { params, .. }) => {
            let bytes = |value: Option<&[u8]>| value.map_or(0, <[u8]>::len);
            params.iter().map(|param| bytes(param.value)).sum::<usize>() <= SMALL
        }
        _ => true,
    }
}

// ── The lanes ───────────────────────────────────────────────────────────────

/// A statement that was handed to a connection and is not answered.
struct Out {
    /// Whether the request that closes names, ahead of the flight, is still
    /// to be answered.
    closes: bool,
    pending: Pending<Flight>,
    slot: usize,
    uses: Uses,
    /// The count of schema changes under which its plans were made.
    began: u64,
}

/// A connection that carries statements of one worker.
struct Lane {
    seat: Seat,
    /// Its place in the queue when it was given.
    number: Number,
    pipe: VecDeque<Out>,
    /// Whether it has carried any yet.
    fresh: bool,
    /// Since when the front runs.
    front_since: Instant,
    giving_way: Option<GivingWay>,
    /// Whether it broke with flights that were never sent.
    has_unsent: bool,
}

/// Somebody waits whom the lane's connection would serve.
struct GivingWay {
    since: Instant,
    /// How many more flights it may take.
    left: u32,
}

impl Lane {
    /// Whether the lane may take one more flight. `others` says whether
    /// somebody else waits for its connection.
    fn takes(&mut self, now: Instant, others: bool, limits: &Limits) -> bool {
        if self.seat.conn().is_broken() {
            return false;
        }
        if self.fresh {
            // Whatever the limits: what waits gets on.
            return true;
        }
        let slow = || now.saturating_duration_since(self.front_since) >= limits.slow;
        if self.pipe.len() >= limits.pipe.max(1) || (!self.pipe.is_empty() && slow()) {
            return false;
        }
        if !others {
            self.giving_way = None;
            return true;
        }
        let giving = self.giving_way.get_or_insert(GivingWay {
            since: now,
            left: limits.give_way_flights,
        });
        giving.left > 0 && now.saturating_duration_since(giving.since) < limits.give_way_time
    }

    fn send(&mut self, worker: &Worker, flight: Flight, slot: usize, now: Instant) {
        let Held { conn, plans, .. } = self.seat.held();
        let schema = worker.shared.schema();
        let (closes, pending, uses) = plans.send(conn, flight, schema, &worker.link.counts);
        if self.pipe.is_empty() {
            self.front_since = now;
        }
        self.pipe.push_back(Out {
            closes,
            pending,
            slot,
            uses,
            began: plans.began(),
        });
        self.fresh = false;
        if let Some(giving) = &mut self.giving_way {
            giving.left = giving.left.saturating_sub(1);
        }
    }

    /// Writes what is to be written and reads what has come. The first
    /// flight that is answered, with its reply.
    fn poll_answer(&mut self, cx: &mut Context<'_>) -> Poll<Option<(Out, FlightReply)>> {
        let Some(out) = self.pipe.front_mut() else {
            return Poll::Ready(None);
        };
        let conn = self.seat.conn();
        while out.closes {
            // A future that is dropped loses nothing here.
            let message = ready!(pin!(conn.message()).poll(cx));
            out.closes = !matches!(message, Ok(Message::Ready(_)) | Err(_));
        }
        let reply = ready!(conn.poll_reply(cx, &mut out.pending));
        self.front_since = Instant::now();
        let out = self.pipe.pop_front();
        Poll::Ready(out.map(|out| (out, reply)))
    }

    /// Takes in the reply to a statement.
    fn settle(&mut self, worker: &Worker, list: &mut List, out: Out, reply: FlightReply) {
        let counts = &worker.link.counts;
        let Held { conn, plans, .. } = self.seat.held();
        let out_of_date = plans
            .learn(&out.pending, &out.uses, &reply, counts)
            .is_some();
        if out_of_date {
            worker.shared.schema_changed(out.began);
        }
        let status = reply.status();
        let outcome = reply.into_result();
        let flight = out.pending.into_flight();
        let again = list.slots[out.slot].again;
        if again && !outcome.as_ref().is_err_and(is_unsent) {
            counts.again.add(1);
        }
        if matches!(status, TxStatus::InTransaction | TxStatus::Failed) {
            // Whatever is behind it may have run in that transaction.
            let why =
                "a statement on the shared lane left a transaction open; the connection was closed";
            conn.close_now(why);
            list.finish(out.slot, Err(Failure::in_doubt(0, lost(why))));
            list.recycle(flight);
            return;
        }
        let failure = match outcome {
            Ok(results) => {
                let result = results.into_iter().next();
                let missing = || Failure::in_doubt(0, lost("a reply without a result"));
                list.finish(out.slot, result.ok_or_else(missing));
                list.recycle(flight);
                return;
            }
            Err(failure) => failure,
        };
        if is_unsent(&failure) {
            self.has_unsent = true;
            list.put_back(out.slot, flight);
        } else if out_of_date && !again {
            list.slots[out.slot].again = true;
            list.put_back(out.slot, flight);
        } else {
            // An error at the `Sync`, where the statement commits, is the
            // statement's.
            let failure = match (failure.step(), failure.is_in_doubt()) {
                (0, _) => failure,
                (_, true) => Failure::in_doubt(0, failure.into_error()),
                (_, false) => Failure::new(0, failure.into_error()),
            };
            list.finish(out.slot, Err(failure));
            list.recycle(flight);
        }
    }
}

/// Whether not a byte of the statement has left.
fn is_unsent(failure: &Failure) -> bool {
    failure.kind() == ErrorKind::ConnectionLost && !failure.is_in_doubt()
}

/// The shared statements of one worker and the connections that carry them.
#[derive(Default)]
pub(crate) struct Lanes {
    list: List,
    lanes: Vec<Lane>,
    /// The place of the worker in the queue, while it wants one more
    /// connection.
    asked: Option<Number>,
    /// Memory to use again.
    pipes: Vec<VecDeque<Out>>,
}

impl Lanes {
    /// Whether nothing is in a pipe or in the list.
    pub(crate) fn is_idle(&self) -> bool {
        self.lanes.is_empty() && self.list.listed.is_empty()
    }

    /// Does all that can be done now, in the task of the worker.
    pub(crate) fn poll(&mut self, worker: &Rc<Worker>, cx: &mut Context<'_>) {
        let phase = worker.shared.phase();
        if phase != Phase::Open {
            self.list.refuse(&Refusal::Closed);
        }
        if phase == Phase::Forced {
            for lane in &mut self.lanes {
                lane.seat.conn().close_now("the pool was closed");
            }
        }
        loop {
            let mut moved = self.look(worker, cx);
            moved |= self.read(worker, cx);
            moved |= self.hand_over(worker);
            moved |= self.part(worker, cx);
            if !moved {
                // Only now is it known whether one more is needed.
                moved = self.ask(worker, cx);
            }
            if !moved {
                return;
            }
        }
    }

    /// Reads the replies that have come.
    fn read(&mut self, worker: &Worker, cx: &mut Context<'_>) -> bool {
        let mut moved = false;
        for lane in &mut self.lanes {
            while let Poll::Ready(Some((out, reply))) = lane.poll_answer(cx) {
                lane.settle(worker, &mut self.list, out, reply);
                moved = true;
            }
        }
        moved
    }

    /// Hands statements over, in their order: to the first lane that takes
    /// one, so that the others run empty and can go.
    fn hand_over(&mut self, worker: &Worker) -> bool {
        let mut moved = false;
        let now = Instant::now();
        while let Some((_, slot)) = self.list.first() {
            // This worker's own wish for another connection is none to give
            // way to.
            let own = u32::from(self.asked.is_some());
            let others = worker.shared.wanted().saturating_sub(own) > 0;
            let limits = &worker.shared.limits;
            let mut lanes = self.lanes.iter_mut();
            let taker = lanes.position(|lane| lane.takes(now, others, limits));
            let Some(taker) = taker else { break };
            if let Some(flight) = self.list.take_first(worker, now) {
                self.lanes[taker].send(worker, flight, slot, now);
            }
            moved = true;
        }
        moved
    }

    /// Parts with the lanes that have nothing in their pipe: whatever is
    /// left in the list they do not take.
    fn part(&mut self, worker: &Rc<Worker>, cx: &mut Context<'_>) -> bool {
        let mut moved = false;
        let mut index = 0;
        // Not one that comes for another here: it has had no chance yet.
        for _ in 0..self.lanes.len() {
            if !self.lanes[index].pipe.is_empty() {
                index += 1;
                continue;
            }
            let mut lane = self.lanes.remove(index);
            self.pipes.push(std::mem::take(&mut lane.pipe));
            if !lane.seat.conn().is_broken() {
                lane.seat.give_back();
            } else if lane.has_unsent
                && lane.giving_way.is_none()
                && worker.shared.phase() == Phase::Open
            {
                moved |= self.come_back(worker, cx, lane);
            } else {
                lane.seat.close(End::Lost);
            }
        }
        moved
    }

    /// A connection broke before all was sent that was handed to it: the
    /// worker waits for another one under the number of this one.
    fn come_back(&mut self, worker: &Rc<Worker>, cx: &mut Context<'_>, lane: Lane) -> bool {
        if let Some(asked) = self.asked {
            lane.seat.close(End::Lost);
            let me = Some(&worker.link);
            self.asked = Some(
                worker
                    .shared
                    .with(me, |queue, _, _| queue.move_up(asked, lane.number)),
            );
            return true;
        }
        let who = newcomer(worker, Some(lane.number));
        let come = lane.seat.trade(who, cx.waker());
        self.came(worker, come);
        true
    }

    /// Whether the connection that was asked for is there.
    fn look(&mut self, worker: &Rc<Worker>, cx: &mut Context<'_>) -> bool {
        let Some(number) = self.asked else {
            return false;
        };
        let me = Some(&worker.link);
        let taken = worker.shared.with(me, |queue, now, fx| {
            let taken = queue.take(number, now, fx);
            if matches!(taken, Taken::Waits) {
                queue.rewake(number, |waker| waker.clone_from(cx.waker()));
            }
            taken
        });
        match taken {
            Taken::Waits => return false,
            Taken::Granted(held) => self.begin(worker, number, held),
            // It is asked for without a deadline: the statements have theirs.
            Taken::Late => self.asked = None,
            Taken::Refused(refusal) => {
                self.asked = None;
                self.list.refuse(&refusal);
            }
        }
        true
    }

    /// Asks for one more connection while statements wait that no lane
    /// takes, and for none otherwise.
    fn ask(&mut self, worker: &Rc<Worker>, cx: &mut Context<'_>) -> bool {
        let me = Some(&worker.link);
        match (self.asked, self.list.listed.is_empty()) {
            (Some(number), true) => {
                self.asked = None;
                worker
                    .shared
                    .with(me, |queue, now, fx| queue.leave(number, now, fx));
                false
            }
            (None, false) => {
                let who = newcomer(worker, None);
                let come = worker.shared.with(me, |queue, now, fx| {
                    queue.come(who, || cx.waker().clone(), now, fx)
                });
                self.came(worker, come)
            }
            _ => false,
        }
    }

    /// Whether there is more to do now.
    fn came(&mut self, worker: &Rc<Worker>, come: Come<Box<Held>>) -> bool {
        match come {
            Come::Now(number, held) => {
                self.begin(worker, number, held);
                true
            }
            Come::Waits(number) => {
                self.asked = Some(number);
                false
            }
            Come::Refused(refusal) => {
                self.list.refuse(&refusal);
                false
            }
        }
    }

    fn begin(&mut self, worker: &Rc<Worker>, number: Number, held: Box<Held>) {
        self.asked = None;
        self.lanes.push(Lane {
            seat: Seat::new(worker, Role::Lane, held),
            number,
            pipe: self.pipes.pop().unwrap_or_default(),
            fresh: true,
            front_since: Instant::now(),
            giving_way: None,
            has_unsent: false,
        });
    }

    /// The task of the worker ends: nobody will read what is in the pipes.
    pub(crate) fn end(&mut self, worker: &Worker) {
        let why = "the worker's `LocalSet`, which its shared lane ran in, has ended";
        for mut lane in std::mem::take(&mut self.lanes) {
            // Once closed it answers without waiting, and knows of which
            // flights a byte may have left. The others come back to the list.
            lane.seat.conn().close_now(why);
            let mut cx = Context::from_waker(Waker::noop());
            while let Poll::Ready(Some((out, reply))) = lane.poll_answer(&mut cx) {
                lane.settle(worker, &mut self.list, out, reply);
            }
        }
        self.list.refuse(&Refusal::Down(lost(why)));
        if let Some(number) = self.asked.take() {
            worker
                .shared
                .with(None, |queue, now, fx| queue.leave(number, now, fx));
        }
    }
}

fn newcomer(worker: &Worker, old: Option<Number>) -> Newcomer<Home> {
    Newcomer {
        role: Role::Lane,
        home: worker.home(),
        deadline: Deadline::NONE,
        old,
    }
}

impl fmt::Debug for Lanes {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Lanes")
            .field("lanes", &self.lanes.len())
            .field("listed", &self.list.listed.len())
            .field("asked", &self.asked)
            .finish_non_exhaustive()
    }
}
