//! Routes, their results, socket routes and error pages.
//!
//! A plan of a route is complete. What the groups around it say (prefixes,
//! options, guards) is merged in, the outermost first, so nobody who handles
//! a request has to know that there are groups.
//!
//! # The stages
//!
//! §12.5 gives the steps of a request and their order. Which of them a route
//! needs follows from its plan, so it is not written down in it:
//! [`RoutePlan::stages`] and [`SocketPlan::stages`] work it out, and each
//! [`Stage`] has at hand what it takes.
//!
//! # The inputs
//!
//! The inputs stand in the order of the handler's parameters, and that is how
//! the handler, or the body of a socket route, takes them. What is not an
//! input (a context, the request) is read by the code itself.
//!
//! §12.5(7) binds them in four parts, for which [`Endpoint`] has four lists:
//!
//! | Part | List |
//! |---|---|
//! | (a) | [`Endpoint::path_inputs`] |
//! | (b) | [`Endpoint::row_inputs`] |
//! | (c) | [`Endpoint::request_inputs`] |
//! | (d) | [`Endpoint::ids`] |
//!
//! A row that the path names is in the first two: its key is decoded, and then
//! it is found. A row that the query string names is in the second alone, since
//! that part speaks of every row; so its key is taken from the query string
//! before the rest of it is decoded. At that time no other value of the query
//! string or of the body is known, so the query for a row can read none
//! ([`Endpoint::find_inputs`]). §12.5(7) does not say this of such a row in so
//! many words: whoever settles it otherwise changes these four functions.
//!
//! ## Alternatives rejected
//!
//! - **Groups as plans of their own**: every request would walk up a chain to
//!   find its limits, and the order of the guards would be worked out each
//!   time.
//! - **The stages in the plan**: a second statement of what the options say,
//!   which could contradict them.
//! - **One function made by lowering for all that comes before the handler**:
//!   then the order of §12.5 would be stated once for each route, in code,
//!   and the runtime could neither print it nor read a body ahead.

use crate::common::{Content, DefaultValue, Isolation, Place, Setting, Signature, Ty, Verb};
use crate::id::{CodecId, ContextId, FuncId, LetId, PlanId, ResultId, StatementId, TableId};

/// What a route and a socket route have in common.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Endpoint {
    /// The path, prefixes included.
    pub path: Box<[Segment]>,
    /// The only host for which it answers, if it states one.
    pub host: Option<Setting<Box<str>>>,
    /// What has to hold before anything of the request is looked at, in the
    /// order in which it is evaluated.
    pub guards: Box<[Guard]>,
    /// The inputs, in the order of the parameters.
    pub inputs: Box<[Input]>,
    /// How the `id`s that the request brings are resolved: one entry for each
    /// table that has a read policy and of which the path, the query string or
    /// the body can hold an `id`, however deep in a record, and none for any
    /// other table. `find` takes a list of them and gives those that are there
    /// for this caller. One that is missing is `NotFound` if it came in the
    /// path, and otherwise a problem of its field, `Invalid` (§12.4(9)). The
    /// key of a row ([`Lookup`]) is none of these: its row is looked up.
    pub ids: Box<[Resolve]>,
    /// Every statement and every part that serving it can reach.
    pub statements: Box<[Use]>,
    /// The other origins that may call it.
    pub cors: Option<LetId>,
    /// How long it may take, in microseconds. In a socket route that is each
    /// turn, and not the connection.
    pub timeout: Setting<i64>,
    /// How large a body may be, in bytes. In a socket route that is each message
    /// of the client.
    pub max_body: Setting<i64>,
    /// How often a client may call it.
    pub rate_limit: Option<RateLimit>,
}

/// A part of a path between two slashes.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Segment {
    /// This text.
    Literal(Box<str>),
    /// Any text: the value of this input.
    Param(u32),
    /// All that is left of the path: the value of this input. Nothing follows
    /// it.
    Rest(u32),
}

/// What has to hold before a request is served.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Guard {
    /// A `require` of a group: `()`, a function without a result. If the
    /// condition does not hold, it throws.
    Require(FuncId),
    /// A context that is evaluated here, so that it can refuse the request.
    /// These follow the `require`s.
    Context(ContextId),
}

/// An input of a route.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Input {
    /// The name of the parameter.
    pub name: Box<str>,
    /// Its type.
    pub ty: Ty,
    /// Where the value comes from.
    pub source: Source,
    /// What stands for a value that the request does not have. A function
    /// takes the inputs before this one.
    pub default: Option<DefaultValue>,
}

/// Where the value of an input comes from.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Source {
    /// The segment of the path that names it. *Interim:* that can be a
    /// [`Segment::Rest`] too, for a parameter whose type is a refinement of
    /// `str`. A text that does not fit is `NotFound`, as in any other segment.
    Path(CodecId),
    /// The rest of the path, a `str` of which nothing is demanded.
    PathRest,
    /// The row whose key is the segment that names it.
    PathRow(Lookup),
    /// The key of this name in the query string.
    Query(CodecId),
    /// The row whose key stands under this name in the query string.
    QueryRow(Lookup),
    /// The whole query string, as a record.
    QueryRecord(CodecId),
    /// The body, JSON or a form.
    Body(CodecId),
    /// The body, a `json` whatever it holds.
    JsonBody,
    /// The body as it arrives, a `stream<bytes>`.
    RawBody,
    /// The token of a signed link, under the key `token` of the query string.
    LinkToken,
    /// The connection, a `Socket<In, Out>`.
    Connection,
}

/// How the row of an input is found.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Lookup {
    /// How the key is read.
    pub key: CodecId,
    /// The table and its query. `find` takes the key and the inputs that
    /// [`Endpoint::find_inputs`] lists, and gives the row, or `null` if there
    /// is none for this caller.
    pub rows: Resolve,
}

/// A query for rows of a table by their keys. What its function takes and
/// gives is said where one stands.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Resolve {
    /// The table.
    pub table: TableId,
    /// The function that asks.
    pub find: FuncId,
    /// The statement that the function runs.
    pub statement: StatementId,
}

/// A statement or a part that a route can reach.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Use {
    /// Which: a [`StatementPlan`](crate::statement::StatementPlan) or a
    /// [`PartPlan`](crate::statement::PartPlan).
    pub plan: PlanId,
    /// Whether one request may run it more than once. For a socket route the
    /// whole connection counts as one request: what the turn of a message runs
    /// is marked, and so is what the guards run, since they are evaluated again
    /// for each message (§16.4(3)).
    pub many: bool,
}

/// The option `rate_limit`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct RateLimit {
    /// The route or the group that states it. Everything with the same scope
    /// is counted together, so no two that state a limit have one scope, also
    /// if their paths are equal or they have none (§12.14(2)). What it looks
    /// like is up to lowering, and nobody takes it apart.
    pub scope: Box<str>,
    /// Whether it says itself for whom a request counts. *Interim:* such a
    /// limit is counted after the guards, whatever its key reads.
    pub keyed: bool,
    /// The limit, a `Rate`.
    pub value: LetId,
}

/// A route.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct RoutePlan {
    /// Its method.
    pub verb: Verb,
    /// What it has in common with a socket route.
    pub endpoint: Endpoint,
    /// Its body: takes the inputs and gives a `Response`.
    pub handler: FuncId,
    /// Every place at which the body makes a response of a value.
    pub results: Box<[ResultId]>,
    /// Whether it changes nothing. A `get` changes nothing unless its option
    /// `safe` is `false`.
    pub safe: bool,
    /// Whether it is one transaction.
    pub transaction: bool,
    /// How its transaction is kept apart from others.
    pub isolation: Setting<Isolation>,
    /// Whether a request that is repeated gets the first answer.
    pub idempotent: bool,
    /// How long others may keep the answer.
    pub cache: Option<LetId>,
    /// The page that shows a form again.
    pub invalid: Option<Invalid>,
    /// The page for every other failure. It takes the error and gives `html`.
    pub error_page: Option<FuncId>,
    /// The functions of the option `use`, the outermost first.
    pub middleware: Box<[FuncId]>,
    /// Where it is declared.
    pub place: Place,
}

/// The page that shows a form again, with what is wrong in it.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Invalid {
    /// The function of the page.
    pub page: FuncId,
    /// For each of its parameters the input that it is given: all inputs of the
    /// route, in their order (§15.3(1)). The input that is the submitted record
    /// is given as a `Form` of it.
    pub inputs: Box<[u32]>,
}

/// A place at which a value becomes a response. The code of the handler runs
/// this plan there, for a plain result and for the value of `respond` and of
/// `created`. Its operand is the value and its result the `Response`.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ResultPlan {
    /// What becomes of the value.
    pub row: ResultRow,
    /// What it takes and gives.
    pub signature: Signature,
    /// The expression.
    pub place: Place,
}

/// What a value becomes as a response (§13.1).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ResultRow {
    /// No value: 204.
    Empty,
    /// A page.
    Html,
    /// A body that is sent as it is made.
    Stream(Content),
    /// JSON. The query of a result that is one has run before this plan does,
    /// and what is encoded is the list of its rows.
    Data(CodecId),
}

/// A socket route.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct SocketPlan {
    /// What it has in common with a route.
    pub endpoint: Endpoint,
    /// Its body: takes the inputs and gives nothing.
    pub body: FuncId,
    /// What the client sends.
    pub incoming: Content,
    /// What the client is sent.
    pub outgoing: Content,
    /// As [`Endpoint::ids`], for the `id`s in a message of the client. One that
    /// is missing makes the message `Invalid`.
    pub message_ids: Box<[Resolve]>,
    /// Where it is declared.
    pub place: Place,
}

/// The page of a group for a request that no route matches. There is one for
/// each group that has the option `error_page`, the outermost first.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct ErrorPagePlan {
    /// The path of the group, prefixes included.
    pub path: Box<[Box<str>]>,
    /// The function of the page: takes the error and gives `html`.
    pub page: FuncId,
    /// Where the option stands.
    pub place: Place,
}

/// A step of §12.5 that a route has work for, with what it takes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Stage<'p> {
    /// (1) The request line and the headers are read.
    Read,
    /// (2) The route is found.
    Match {
        /// The host that it wants.
        host: Option<&'p Setting<Box<str>>>,
        /// The path.
        path: &'p [Segment],
    },
    /// (3) The size of the body and the first limit.
    Admit {
        /// The size that a body may have.
        max_body: Setting<i64>,
        /// The limit, if it has no key.
        rate_limit: Option<&'p RateLimit>,
    },
    /// (4) Where the request comes from.
    Origin {
        /// The other origins that may call the route.
        cors: Option<LetId>,
    },
    /// (5) The guards, and the limit that is counted after them.
    Guards {
        /// The guards.
        guards: &'p [Guard],
        /// The limit, if it has a key.
        rate_limit: Option<&'p RateLimit>,
    },
    /// (6) The functions of `use` begin, in this order.
    MiddlewareIn(&'p [FuncId]),
    /// (7) The inputs, by the four lists of the endpoint.
    Inputs {
        /// The inputs and how `id`s are resolved.
        endpoint: &'p Endpoint,
        /// The page for a request that has a problem there.
        invalid: Option<&'p Invalid>,
    },
    /// After (7): the answer to an earlier request with the same key is looked
    /// up, and is this one's if there is one.
    Idempotent,
    /// (8) The body.
    Handler(FuncId),
    /// (9) The result becomes a response.
    Result {
        /// Every place at which it can.
        results: &'p [ResultId],
        /// How long others may keep the answer.
        cache: Option<LetId>,
    },
    /// (10) The functions of `use` finish, from the last of these to the
    /// first.
    MiddlewareOut(&'p [FuncId]),
    /// (11) The transaction ends, or the snapshot that a safe route read. If
    /// the transaction has to run again (§19.3), the stages from (5) on do.
    Commit {
        /// Whether there is a transaction.
        transaction: bool,
        /// How it is kept apart from others.
        isolation: Setting<Isolation>,
    },
    /// (12) What was left to `after_commit`.
    AfterCommit,
    /// (13) The response is sent.
    Send,
    /// (14) What was left to `after_response`.
    AfterResponse,
}

impl Stage<'_> {
    /// Its number in §12.5. The lookup of an idempotent route has none.
    pub const fn step(&self) -> Option<u32> {
        Some(match self {
            Stage::Read => 1,
            Stage::Match { .. } => 2,
            Stage::Admit { .. } => 3,
            Stage::Origin { .. } => 4,
            Stage::Guards { .. } => 5,
            Stage::MiddlewareIn(_) => 6,
            Stage::Inputs { .. } => 7,
            Stage::Idempotent => return None,
            Stage::Handler(_) => 8,
            Stage::Result { .. } => 9,
            Stage::MiddlewareOut(_) => 10,
            Stage::Commit { .. } => 11,
            Stage::AfterCommit => 12,
            Stage::Send => 13,
            Stage::AfterResponse => 14,
        })
    }
}

impl Source {
    /// Whether it is a segment of the path, or the rest of it.
    pub const fn is_in_path(self) -> bool {
        matches!(
            self,
            Source::Path(_) | Source::PathRest | Source::PathRow(_)
        )
    }

    /// How its row is found, if it is one.
    pub const fn row(&self) -> Option<&Lookup> {
        match self {
            Source::PathRow(l) | Source::QueryRow(l) => Some(l),
            Source::Path(_)
            | Source::PathRest
            | Source::Query(_)
            | Source::QueryRecord(_)
            | Source::Body(_)
            | Source::JsonBody
            | Source::RawBody
            | Source::LinkToken
            | Source::Connection => None,
        }
    }
}

impl Endpoint {
    fn numbered(&self) -> impl Iterator<Item = (u32, &Input)> {
        (0u32..).zip(&self.inputs)
    }

    /// The inputs that are decoded from the path, each with its number: values,
    /// and the keys of rows.
    pub fn path_inputs(&self) -> impl Iterator<Item = (u32, &Input)> {
        self.numbered().filter(|(_, i)| i.source.is_in_path())
    }

    /// The inputs that are rows, each with its number, in the order in which
    /// they are bound.
    pub fn row_inputs(&self) -> impl Iterator<Item = (u32, &Input, &Lookup)> {
        let inputs = self.numbered();
        inputs.filter_map(|(n, i)| i.source.row().map(|l| (n, i, l)))
    }

    /// The inputs that the function which finds row `n` takes after the key:
    /// those before it that are bound when it is called, values from the path
    /// and other rows.
    pub fn find_inputs(&self, n: u32) -> impl Iterator<Item = (u32, &Input)> {
        let inputs = self.numbered().take_while(move |(i, _)| *i < n);
        inputs.filter(|(_, i)| i.source.is_in_path() || i.source.row().is_some())
    }

    /// The inputs that come from the query string or the body and are no rows,
    /// or that the connection gives, each with its number. A `RawBody` and a
    /// `Connection` have nothing to decode.
    pub fn request_inputs(&self) -> impl Iterator<Item = (u32, &Input)> {
        let inputs = self.numbered();
        inputs.filter(|(_, i)| !i.source.is_in_path() && i.source.row().is_none())
    }

    /// The steps before the body of a route or a socket route: (1) to (7), in
    /// their order.
    fn stages_before<'p>(
        &'p self,
        checks_origin: bool,
        middleware: &'p [FuncId],
        invalid: Option<&'p Invalid>,
    ) -> [Option<Stage<'p>>; 7] {
        let (before, after) = match &self.rate_limit {
            Some(limit) if limit.keyed => (None, Some(limit)),
            limit => (limit.as_ref(), None),
        };
        let has_guards = !self.guards.is_empty() || after.is_some();
        let has_inputs = !self.inputs.is_empty() || !self.ids.is_empty();
        [
            Some(Stage::Read),
            Some(Stage::Match {
                host: self.host.as_ref(),
                path: &self.path,
            }),
            Some(Stage::Admit {
                max_body: self.max_body,
                rate_limit: before,
            }),
            checks_origin.then_some(Stage::Origin { cors: self.cors }),
            has_guards.then_some(Stage::Guards {
                guards: &self.guards,
                rate_limit: after,
            }),
            (!middleware.is_empty()).then_some(Stage::MiddlewareIn(middleware)),
            has_inputs.then_some(Stage::Inputs {
                endpoint: self,
                invalid,
            }),
        ]
    }
}

impl RoutePlan {
    /// The steps of §12.5 that this route has work for, in their order. The
    /// origin is checked for every method but `get`, whatever `safe` says.
    pub fn stages(&self) -> impl Iterator<Item = Stage<'_>> {
        let uses = !self.middleware.is_empty();
        let before = self.endpoint.stages_before(
            self.verb != Verb::Get,
            &self.middleware,
            self.invalid.as_ref(),
        );
        let after = [
            self.idempotent.then_some(Stage::Idempotent),
            Some(Stage::Handler(self.handler)),
            Some(Stage::Result {
                results: &self.results,
                cache: self.cache,
            }),
            uses.then_some(Stage::MiddlewareOut(&self.middleware)),
            (self.transaction || self.safe).then_some(Stage::Commit {
                transaction: self.transaction,
                isolation: self.isolation,
            }),
            Some(Stage::AfterCommit),
            Some(Stage::Send),
            Some(Stage::AfterResponse),
        ];
        before.into_iter().chain(after).flatten()
    }
}

impl SocketPlan {
    /// The steps of §12.5 that opening the connection has work for, in their
    /// order: those before the body.
    pub fn stages(&self) -> impl Iterator<Item = Stage<'_>> {
        self.endpoint
            .stages_before(true, &[], None)
            .into_iter()
            .flatten()
    }
}
