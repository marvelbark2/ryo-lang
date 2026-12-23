//! All plans of an image, and how one is found.
//!
//! [`Plans`] is the one value that lowering fills, `ryo_ir::plan` writes and
//! reads, and the runtimes hold. Its lists only grow, so an id stays what it
//! is. A plan whose id is needed before the plan is known, as when two types
//! name each other, is [reserved](Plans::reserve) first and
//! [defined](Plans::define) later.
//!
//! Nothing is checked when a plan is added. [`Plans::check`] looks at all of
//! them together, since a plan may name a later one.
//!
//! ## Alternatives rejected
//!
//! - **A list for each kind**: see [`crate::id`].
//! - **A trait object for a plan**: whoever goes over all plans would ask for
//!   their types one by one, and the compiler would not say which one was
//!   forgotten when a kind is added.
//! - **Plans behind `Arc`, shared by those who execute them**: the runtimes
//!   turn a plan into a form of their own when the program is loaded, and
//!   then share that.

use core::fmt;
use std::sync::OnceLock;

use crate::client::{ClientPlan, EnvPlan};
use crate::codec::CodecPlan;
use crate::id::{
    ClientId, CodecId, EnvId, ErrorPageId, EventId, HandlerPlanId, JobId, MarkupId, PartId, PlanId,
    ResultId, RouteId, ScheduleId, SocketId, SqlId, StatementId, TableId, TopicId,
};
use crate::literal::SqlLiteral;
use crate::markup::MarkupPlan;
use crate::route::{ErrorPagePlan, ResultPlan, RoutePlan, SocketPlan};
use crate::statement::{PartPlan, StatementPlan};
use crate::table::Table;
use crate::work::{EventPlan, HandlerPlan, JobPlan, SchedulePlan, TopicPlan};

mod sealed {
    pub trait Sealed {}
}

/// A type of plan: what [`Plans::add`] takes, and the type of the id that it
/// gives for it. A [`Plan`] is one as well, whose id is a [`PlanId`].
pub trait PlanType: Into<Plan> + sealed::Sealed {
    /// The id of such a plan.
    type Id: Copy + Into<PlanId>;

    /// The id of the plan at a place where there is such a plan.
    #[doc(hidden)]
    fn id(place: PlanId) -> Self::Id;
}

macro_rules! kinds {
    ($($(#[$doc:meta])* $kind:ident = $number:literal, $plan:ident, $id:ident, $get:ident,
       $name:literal;)*) => {
        /// The kinds of plan. The numbers are fixed: where a plan is stored,
        /// its kind is stored as one.
        #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
        #[repr(u32)]
        pub enum PlanKind {
            $($(#[$doc])* $kind = $number,)*
        }

        impl PlanKind {
            /// All of them, in the order of their numbers.
            pub const ALL: &'static [PlanKind] = &[$(PlanKind::$kind,)*];

            /// The kind of a number.
            pub const fn from_number(n: u32) -> Option<PlanKind> {
                match n {
                    $($number => Some(PlanKind::$kind),)*
                    _ => None,
                }
            }

            /// Its name, for the text form and for messages.
            pub const fn name(self) -> &'static str {
                match self {
                    $(PlanKind::$kind => $name,)*
                }
            }
        }

        /// A plan of any kind.
        #[derive(Clone, PartialEq, Eq, Hash, Debug)]
        pub enum Plan {
            $($(#[$doc])* $kind($plan),)*
        }

        impl Plan {
            /// Its kind.
            pub const fn kind(&self) -> PlanKind {
                match self {
                    $(Plan::$kind(_) => PlanKind::$kind,)*
                }
            }

            /// Where it comes from.
            pub const fn place(&self) -> &crate::common::Place {
                match self {
                    $(Plan::$kind(p) => &p.place,)*
                }
            }
        }

        $(
            impl From<$plan> for Plan {
                fn from(p: $plan) -> Plan {
                    Plan::$kind(p)
                }
            }

            impl sealed::Sealed for $plan {}

            impl PlanType for $plan {
                type Id = $id;

                fn id(place: PlanId) -> $id {
                    $id(place.0)
                }
            }
        )*

        impl Plans {
            $(
                /// The plan of this id, if there is one of this kind.
                pub fn $get(&self, id: $id) -> Option<&$plan> {
                    match self.get(id)? {
                        Plan::$kind(p) => Some(p),
                        _ => None,
                    }
                }
            )*
        }
    };
}

kinds! {
    /// How the values of a type are read and written.
    Codec = 1, CodecPlan, CodecId, codec, "codec";
    /// A route.
    Route = 2, RoutePlan, RouteId, route, "route";
    /// A socket route.
    Socket = 3, SocketPlan, SocketId, socket, "socket";
    /// A place at which a value becomes a response.
    Result = 4, ResultPlan, ResultId, result, "result";
    /// A statement.
    Statement = 5, StatementPlan, StatementId, statement, "statement";
    /// A part of a query that is a value.
    Part = 6, PartPlan, PartId, part, "part";
    /// Markup.
    Markup = 7, MarkupPlan, MarkupId, markup, "markup";
    /// A call of `env`.
    Env = 8, EnvPlan, EnvId, env, "env";
    /// A client function.
    Client = 9, ClientPlan, ClientId, client, "client";
    /// A job.
    Job = 10, JobPlan, JobId, job_plan, "job";
    /// A handler of an event.
    Handler = 11, HandlerPlan, HandlerPlanId, handler_plan, "handler";
    /// When a job runs by itself.
    Schedule = 12, SchedulePlan, ScheduleId, schedule, "schedule";
    /// A type that is emitted or handled.
    Event = 13, EventPlan, EventId, event, "event";
    /// A topic.
    Topic = 14, TopicPlan, TopicId, topic, "topic";
    /// The error page of a group.
    ErrorPage = 15, ErrorPagePlan, ErrorPageId, error_page, "error page";
}

impl PlanKind {
    /// Whether code runs such a plan. It then has a [`Signature`], and the
    /// others have none.
    ///
    /// [`Signature`]: crate::common::Signature
    pub const fn is_run(self) -> bool {
        matches!(
            self,
            PlanKind::Result
                | PlanKind::Statement
                | PlanKind::Part
                | PlanKind::Markup
                | PlanKind::Env
                | PlanKind::Client
        )
    }
}

impl fmt::Display for PlanKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl sealed::Sealed for Plan {}

impl PlanType for Plan {
    type Id = PlanId;

    fn id(place: PlanId) -> PlanId {
        place
    }
}

/// The plans, the tables and the `sql` literals of a program (this module's
/// notes).
#[derive(Clone, Default)]
pub struct Plans {
    /// `None` stands at an id that is reserved and not defined.
    plans: Vec<Option<Plan>>,
    tables: Vec<Table>,
    literals: Vec<SqlLiteral>,
    /// Follows from `plans`, once somebody asked for a name.
    names: OnceLock<Names>,
}

/// The jobs and the handlers in the order of their names.
#[derive(Clone, Default)]
struct Names {
    jobs: Box<[JobId]>,
    handlers: Box<[HandlerPlanId]>,
}

impl Plans {
    /// No plans.
    pub fn new() -> Plans {
        Plans::default()
    }

    /// Adds a plan, and gives its id.
    ///
    /// ```
    /// use ryo_plan::codec::{CodecPlan, Node};
    /// use ryo_plan::common::Place;
    /// use ryo_plan::id::{CodecId, TypeId};
    /// use ryo_plan::Plans;
    ///
    /// let mut plans = Plans::new();
    /// let text: CodecId = plans.add(CodecPlan {
    ///     nodes: [Node::leaf(TypeId::STR)].into(),
    ///     place: Place::new("src/main.ryo", 0, 0),
    /// });
    /// assert_eq!(plans.codec(text).unwrap().nodes.len(), 1);
    /// ```
    pub fn add<P: PlanType>(&mut self, plan: P) -> P::Id {
        let place = self.next();
        self.plans.push(Some(plan.into()));
        self.names = OnceLock::new();
        P::id(place)
    }

    /// Takes an id for a plan that is defined later. Until then there is no
    /// plan of this id, and [`Plans::check`] refuses the whole.
    pub fn reserve<P: PlanType>(&mut self) -> P::Id {
        let place = self.next();
        self.plans.push(None);
        P::id(place)
    }

    /// Says what a reserved plan is. One that is defined keeps its definition.
    pub fn define<P: PlanType>(&mut self, id: P::Id, plan: P) {
        let id: PlanId = id.into();
        match self.plans.get_mut(id.index()) {
            Some(place @ None) => {
                *place = Some(plan.into());
                self.names = OnceLock::new();
            }
            _ => debug_assert!(false, "{id} is not reserved"),
        }
    }

    /// Adds a table. The tables stand in the order of their names.
    pub fn add_table(&mut self, table: Table) -> TableId {
        self.tables.push(table);
        TableId(self.tables.len() as u32 - 1)
    }

    /// Adds an `sql` literal.
    pub fn add_literal(&mut self, literal: SqlLiteral) -> SqlId {
        self.literals.push(literal);
        SqlId(self.literals.len() as u32 - 1)
    }

    fn next(&self) -> PlanId {
        PlanId(self.plans.len() as u32)
    }

    /// How many plans there are, reserved ones too.
    pub fn len(&self) -> usize {
        self.plans.len()
    }

    /// Whether there is no plan. There may be tables and literals.
    pub fn is_empty(&self) -> bool {
        self.plans.is_empty()
    }

    /// The plan of this id, of whatever kind.
    pub fn get(&self, id: impl Into<PlanId>) -> Option<&Plan> {
        self.plans.get(id.into().index())?.as_ref()
    }

    /// The first plan that is reserved and not defined.
    pub fn undefined(&self) -> Option<PlanId> {
        let place = self.plans.iter().position(Option::is_none)?;
        Some(PlanId(place as u32))
    }

    /// The plans in the order of their ids, without those that are only
    /// reserved.
    pub fn iter(&self) -> impl Iterator<Item = (PlanId, &Plan)> {
        let ids = (0u32..).map(PlanId).zip(&self.plans);
        ids.filter_map(|(id, p)| p.as_ref().map(|p| (id, p)))
    }

    /// The tables.
    pub fn tables(&self) -> &[Table] {
        &self.tables
    }

    /// A table.
    pub fn table(&self, id: TableId) -> Option<&Table> {
        self.tables.get(id.index())
    }

    /// The `sql` literals.
    pub fn literals(&self) -> &[SqlLiteral] {
        &self.literals
    }

    /// An `sql` literal.
    pub fn literal(&self, id: SqlId) -> Option<&SqlLiteral> {
        self.literals.get(id.index())
    }

    /// The job of this name, as a stored run has it.
    pub fn job(&self, name: &str) -> Option<(JobId, &JobPlan)> {
        let jobs = &self.names().jobs;
        let at = jobs.partition_point(|j| self.job_name(*j) < name);
        let id = *jobs.get(at)?;
        let plan = self.job_plan(id)?;
        (*plan.name == *name).then_some((id, plan))
    }

    /// The handler of this name, as a stored run has it.
    pub fn handler(&self, name: &str) -> Option<(HandlerPlanId, &HandlerPlan)> {
        let handlers = &self.names().handlers;
        let at = handlers.partition_point(|h| self.handler_name(*h) < name);
        let id = *handlers.get(at)?;
        let plan = self.handler_plan(id)?;
        (*plan.name == *name).then_some((id, plan))
    }

    fn job_name(&self, id: JobId) -> &str {
        self.job_plan(id).map_or("", |j| &j.name)
    }

    fn handler_name(&self, id: HandlerPlanId) -> &str {
        self.handler_plan(id).map_or("", |h| &h.name)
    }

    fn names(&self) -> &Names {
        self.names.get_or_init(|| {
            let (mut jobs, mut handlers) = (Vec::new(), Vec::new());
            for (id, plan) in self.iter() {
                match plan {
                    Plan::Job(_) => jobs.push(JobId(id.0)),
                    Plan::Handler(_) => handlers.push(HandlerPlanId(id.0)),
                    _ => {}
                }
            }
            // Stable: of two with one name, the earlier plan comes first.
            jobs.sort_by_key(|j| self.job_name(*j));
            handlers.sort_by_key(|h| self.handler_name(*h));
            Names {
                jobs: jobs.into(),
                handlers: handlers.into(),
            }
        })
    }

    /// The first job, and else the first handler, that has the name of an
    /// earlier one.
    pub(crate) fn repeated_name(&self) -> Option<PlanId> {
        let names = self.names();
        let jobs = names.jobs.windows(2).filter_map(|w| match w {
            [a, b] if self.job_name(*a) == self.job_name(*b) => Some(PlanId::from(*b)),
            _ => None,
        });
        let handlers = names.handlers.windows(2).filter_map(|w| match w {
            [a, b] if self.handler_name(*a) == self.handler_name(*b) => Some(PlanId::from(*b)),
            _ => None,
        });
        jobs.min().or_else(|| handlers.min())
    }
}

/// By what they hold: whether anybody asked for a name is no difference.
impl PartialEq for Plans {
    fn eq(&self, other: &Plans) -> bool {
        self.plans == other.plans && self.tables == other.tables && self.literals == other.literals
    }
}

impl Eq for Plans {}

impl fmt::Debug for Plans {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Plans")
            .field("plans", &self.plans)
            .field("tables", &self.tables)
            .field("literals", &self.literals)
            .finish()
    }
}
