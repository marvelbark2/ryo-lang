//! What a connection has prepared: the cache that goes with it from worker
//! to worker.
//!
//! A statement is prepared the first time it is used on a connection, under
//! a number that this connection never uses again. While the server has not
//! answered that `Parse`, a later flight of the pipe sends the statement
//! whole: if the `Parse` fails, the later flight then fails with its own
//! error and not for want of the name.
//!
//! **Out of date.** The server refuses to run a prepared statement whose
//! result has changed its type, and goes on refusing until the statement is
//! prepared anew. The first to meet that counts [`Shared::schema`] up, and
//! every cache that began before then is emptied before its connection's
//! next flight, names on the server included. One by one is not enough: a
//! turn that runs again after such an error could meet the next old
//! connection each time.
//!
//! **Columns.** Those of a result are kept with its statement, so that the
//! server need not send them each time. What the server compares before it
//! runs a prepared statement again is their number, names, types and type
//! modifiers, and these are right for that reason. It does not compare which
//! column of which table a value comes from. If a table is dropped and made
//! again with the same columns, [`Column::table_oid`] and
//! [`Column::column_number`] go on naming the old one until the statement is
//! prepared anew, as they do at the server itself. Whoever wants to know the
//! origin asks for a description, which is never kept
//! ([`Database::describe`](crate::api::Database::describe)).
//!
//! [`Shared::schema`]: super::shared::Shared

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};
use std::sync::Arc;

use postgres_protocol::message::frontend;
use smallvec::SmallVec;

use super::counts::Counts;
use crate::api::{Column, ErrorKind, Flight, FlightReply, Statement, StatementSlot, StepView};
use crate::conn::{Conn, Pending, Plan, Plans, StatementName};

/// How a flight sent one of its statements.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Use {
    Once,
    Prepare(StatementName),
    Prepared(StatementName),
}

/// How a flight sent each of its statements, by slot.
pub(crate) type Uses = SmallVec<[Sent; 4]>;

/// An entry of [`Uses`].
#[derive(Clone, Copy, Debug)]
pub(crate) struct Sent(Use);

struct Known {
    name: StatementName,
    /// Whether the server has answered the `Parse`.
    parsed: bool,
    /// Whether the server refuses it once its results have other columns
    /// ([`is_watched`]).
    watched: bool,
    /// Of its results, once there was one; for one that is watched.
    columns: Option<Arc<[Column]>>,
    /// The time of its last use, in uses of this cache.
    used: u64,
}

impl Known {
    /// Takes in the columns of a result, if they are to be kept.
    fn see(&mut self, columns: impl FnOnce() -> Option<Arc<[Column]>>) {
        if self.watched && self.columns.is_none() {
            self.columns = columns();
        }
    }
}

/// Whether the server compares the columns of a prepared statement with those
/// it had before, each time that it is run. It does for the statements that it
/// plans. It does not for the others, such as `FETCH ALL FROM c`, whose
/// columns are those of whatever the name stands for by then.
///
/// Errs on the side of `false`, which costs one more message with each run
/// and nothing else.
fn is_watched(text: &str) -> bool {
    const PLANNED: [&str; 8] = [
        "SELECT", "INSERT", "UPDATE", "DELETE", "MERGE", "WITH", "VALUES", "TABLE",
    ];
    let text = text.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == '(');
    let end = text.find(|c: char| !c.is_ascii_alphabetic());
    let word = &text[..end.unwrap_or(text.len())];
    PLANNED.iter().any(|known| known.eq_ignore_ascii_case(word))
}

/// The statements that a connection has prepared.
pub(crate) struct Cache {
    known: HashMap<Arc<Statement>, Known, BuildHasherDefault<Fingerprint>>,
    most: usize,
    /// Forgotten here and still on the server.
    closing: Vec<StatementName>,
    /// `None` once every number was used.
    next: Option<u32>,
    clock: u64,
    /// The count of schema changes when it was last empty.
    began: u64,
}

impl Cache {
    /// An empty cache that holds at most `most` statements.
    pub(crate) fn new(most: usize, schema: u64) -> Cache {
        Cache {
            known: HashMap::default(),
            most: most.max(1),
            closing: Vec::new(),
            next: Some(0),
            clock: 0,
            began: schema,
        }
    }

    /// The count that it began under.
    pub(crate) fn began(&self) -> u64 {
        self.began
    }

    /// The session has lost every name, by `DISCARD ALL`.
    pub(crate) fn discarded(&mut self, schema: u64) {
        self.known.clear();
        self.closing.clear();
        self.began = schema;
    }

    /// Sends a flight. If names are to be closed, a request that does so goes
    /// ahead of it, and `true` is returned: its answer comes first.
    pub(crate) fn send<F: std::borrow::Borrow<Flight>>(
        &mut self,
        conn: &mut Conn,
        flight: F,
        schema: u64,
        counts: &Counts,
    ) -> (bool, Pending<F>, Uses) {
        if self.began != schema {
            counts.dropped.add(self.known.len() as u64);
            self.closing
                .extend(self.known.drain().map(|(_, known)| known.name));
            self.closing.sort_unstable();
            self.began = schema;
        }
        let closes = !self.closing.is_empty() && !conn.is_broken();
        if closes {
            let closing = &self.closing;
            let request = conn.request(|out| {
                closing
                    .iter()
                    .try_for_each(|name| frontend::close(b'S', &name.to_string(), out))
            });
            // A name is a few letters and digits: nothing in it to refuse.
            debug_assert!(request.is_ok(), "{request:?}");
            self.closing.clear();
        }
        let mut planner = Planner {
            cache: self,
            counts,
            uses: Uses::new(),
        };
        let pending = conn.send(flight, &mut planner);
        (closes, pending, planner.uses)
    }

    /// Takes in what a reply says of the statements of its flight. The slot
    /// of the statement that the server refused because what it had prepared
    /// is out of date, if that is how the flight failed: neither that
    /// statement nor one after it ran.
    pub(crate) fn learn<F: std::borrow::Borrow<Flight>>(
        &mut self,
        pending: &Pending<F>,
        uses: &Uses,
        reply: &FlightReply,
        counts: &Counts,
    ) -> Option<StatementSlot> {
        let parsed = pending.statements_prepared();
        let refused = reply.failure().filter(|failure| {
            // Any other statement can end in these two codes on its own
            // account; what makes the difference is below.
            failure.kind() == ErrorKind::Other
                && failure
                    .error()
                    .code()
                    .is_some_and(|code| matches!(code.as_str(), "0A000" | "26000"))
        });
        let mut out_of_date = None;
        for (index, step) in pending.flight().steps().enumerate() {
            let StepView::Execute {
                statement, slot, ..
            } = step
            else {
                continue;
            };
            let Some(Sent(how)) = uses.get(slot.0) else {
                continue;
            };
            let exists = slot.0 < parsed;
            let columns = || {
                let rows = reply.result(slot).map(|result| result.rows());
                rows.map(|rows| Arc::clone(rows.columns_arc()))
            };
            match how {
                Use::Once => {}
                Use::Prepare(name) if exists => {
                    counts.prepared.add(1);
                    if let Some(known) = self.named(statement, *name) {
                        known.parsed = true;
                        known.see(columns);
                    }
                }
                Use::Prepare(name) => {
                    if self.named(statement, *name).is_some() {
                        self.known.remove(statement);
                    }
                }
                Use::Prepared(name) if exists => {
                    counts.found.add(1);
                    if let Some(known) = self.named(statement, *name) {
                        known.see(columns);
                    }
                }
                Use::Prepared(_) => {
                    if refused.is_some_and(|failure| failure.step() == index) {
                        out_of_date = Some(slot);
                    }
                }
            }
        }
        out_of_date
    }

    /// The entry of a statement, if it is still the one of this name.
    fn named(&mut self, statement: &Arc<Statement>, name: StatementName) -> Option<&mut Known> {
        let known = self.known.get_mut(statement)?;
        (known.name == name).then_some(known)
    }

    /// Makes room for one more: the least recently used goes.
    fn make_room(&mut self, counts: &Counts) {
        while self.known.len() >= self.most {
            let oldest = self.known.iter().min_by_key(|(_, known)| known.used);
            let Some(statement) = oldest.map(|(statement, _)| Arc::clone(statement)) else {
                return;
            };
            if let Some(known) = self.known.remove(&statement) {
                self.closing.push(known.name);
                counts.dropped.add(1);
            }
        }
    }
}

/// The plans of one flight.
struct Planner<'a> {
    cache: &'a mut Cache,
    counts: &'a Counts,
    uses: Uses,
}

impl Plans for Planner<'_> {
    fn plan(&mut self, statement: &Arc<Statement>) -> Plan {
        let cache = &mut *self.cache;
        cache.clock += 1;
        let (how, plan) = match cache.known.get_mut(statement) {
            Some(known) => {
                known.used = cache.clock;
                let name = known.name;
                // Behind its own `Parse` in the same flight: had that failed,
                // the server would not come to this one.
                let here = self.uses.iter().any(|sent| sent.0 == Use::Prepare(name));
                if known.parsed || here {
                    let plan = Plan::prepared(name, known.columns.clone());
                    (Use::Prepared(name), plan)
                } else {
                    (Use::Once, Plan::once())
                }
            }
            None => match cache.next {
                Some(number) => {
                    cache.next = number.checked_add(1);
                    cache.make_room(self.counts);
                    let name = StatementName(number);
                    let known = Known {
                        name,
                        parsed: false,
                        watched: is_watched(statement.text()),
                        columns: None,
                        used: cache.clock,
                    };
                    cache.known.insert(Arc::clone(statement), known);
                    (Use::Prepare(name), Plan::prepare(name))
                }
                None => (Use::Once, Plan::once()),
            },
        };
        self.uses.push(Sent(how));
        plan
    }
}

/// The hash of a [`Statement`] is computed once, when it is made; it hashes
/// itself as that number, which is used as it is.
#[derive(Clone, Copy, Debug, Default)]
struct Fingerprint(u64);

impl Hasher for Fingerprint {
    fn write(&mut self, bytes: &[u8]) {
        for byte in bytes {
            self.0 = self.0.rotate_left(8) ^ u64::from(*byte);
        }
    }

    fn write_u64(&mut self, fingerprint: u64) {
        self.0 = fingerprint;
    }

    fn finish(&self) -> u64 {
        self.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn statement(text: &str) -> Arc<Statement> {
        Arc::new(Statement::new(text, []).unwrap())
    }

    /// The uses of one flight of these statements.
    fn flight(cache: &mut Cache, texts: &[&str]) -> Vec<Use> {
        let counts = Counts::default();
        let mut planner = Planner {
            cache,
            counts: &counts,
            uses: Uses::new(),
        };
        for text in texts {
            planner.plan(&statement(text));
        }
        planner.uses.iter().map(|sent| sent.0).collect()
    }

    fn answered(cache: &mut Cache) {
        for known in cache.known.values_mut() {
            known.parsed = true;
        }
    }

    const fn name(number: u32) -> StatementName {
        StatementName(number)
    }

    #[test]
    fn a_statement_is_sent_whole_until_its_parse_is_answered() {
        let mut cache = Cache::new(8, 0);
        // The same flight goes on after its own `Parse`; another does not.
        let uses = flight(&mut cache, &["a", "b", "a"]);
        let expected = [
            Use::Prepare(name(0)),
            Use::Prepare(name(1)),
            Use::Prepared(name(0)),
        ];
        assert_eq!(uses, expected);
        assert_eq!(flight(&mut cache, &["a", "a"]), [Use::Once, Use::Once]);
        answered(&mut cache);
        assert_eq!(flight(&mut cache, &["b"]), [Use::Prepared(name(1))]);
    }

    #[test]
    fn the_least_recently_used_goes_and_no_name_comes_back() {
        let mut cache = Cache::new(2, 0);
        flight(&mut cache, &["a", "b"]);
        answered(&mut cache);
        flight(&mut cache, &["a"]);
        assert_eq!(flight(&mut cache, &["c"]), [Use::Prepare(name(2))]);
        assert_eq!(cache.closing, [name(1)], "b, not a");
        answered(&mut cache);
        assert_eq!(flight(&mut cache, &["a"]), [Use::Prepared(name(0))]);
        assert_eq!(flight(&mut cache, &["b"]), [Use::Prepare(name(3))]);
        assert_eq!(cache.closing, [name(1), name(2)]);
        assert_eq!(cache.known.len(), 2);
    }

    #[test]
    fn once_the_names_are_used_up_nothing_more_is_prepared() {
        let mut cache = Cache::new(8, 0);
        cache.next = Some(u32::MAX);
        assert_eq!(
            flight(&mut cache, &["a", "b"]),
            [Use::Prepare(name(u32::MAX)), Use::Once]
        );
        cache.discarded(3);
        assert_eq!(flight(&mut cache, &["a"]), [Use::Once]);
        assert_eq!((cache.began(), cache.closing.len()), (3, 0));
    }

    /// For the others the server is asked what the columns are, each time.
    #[test]
    fn columns_are_kept_for_what_the_server_plans() {
        for text in [
            "SELECT 1",
            "select\n1",
            "  \t( (SELECT 1) UNION SELECT 2)",
            "WITH a AS (SELECT 1) TABLE a",
            "insert into t default values returning id",
            "VALUES(1)",
        ] {
            assert!(is_watched(text), "{text}");
        }
        for text in [
            "",
            "FETCH ALL FROM c",
            "SHOW work_mem",
            "EXPLAIN SELECT 1",
            "EXECUTE p",
            "CALL p()",
            "/* a note */ FETCH 1 FROM c",
            "selection",
        ] {
            assert!(!is_watched(text), "{text}");
        }
    }

    /// The text alone does not make a statement.
    #[test]
    fn statements_differ_by_their_parameter_types() {
        use crate::api::TypeOid;
        let mut cache = Cache::new(8, 0);
        let counts = Counts::default();
        let mut planner = Planner {
            cache: &mut cache,
            counts: &counts,
            uses: Uses::new(),
        };
        for ty in [TypeOid::INT4, TypeOid::INT8, TypeOid::INT4] {
            planner.plan(&Arc::new(Statement::new("select $1", [ty]).unwrap()));
        }
        assert_eq!(cache.known.len(), 2);
    }
}
