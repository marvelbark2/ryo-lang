//! What happens without a request: jobs, handlers of events, schedules and
//! events; and topics.
//!
//! # Names
//!
//! A stored run says by its *name* which job or handler it is for, since it
//! can outlive the image that stored it. The name is the path of the module, a
//! dot and the declared name; in the root module there is no path and no dot. A
//! handler has the name of its option `name`, or else the path of its module
//! and the name of its event. [`Plans::job`] and [`Plans::handler`] find a
//! plan by it.
//!
//! *Interim:* the name of the event is the declared one, whatever module it is
//! in. Module `c` that handles `a.Paid` has a handler `c.Paid`. If it handles
//! `b.Paid` as well, one of the two needs the option `name`, and without it the
//! program is refused.
//!
//! *Interim:* a dependency can declare what the application declares too. So the
//! name of anything that a dependency declares begins with the name of its
//! package and a `:`, which no path of a module has: `tidy:sweep`, or
//! `tidy:night.sweep` for one in the module `night`. What the application
//! declares has nothing before it. This holds for every qualified name in a
//! plan, those of tables, clients, types, topics and components too. An
//! application with two packages of one name is refused.
//!
//! No two jobs share a name, and no two handlers. *Interim:* one name may stand
//! for a job and for a handler, since a stored run says which of the two it is
//! for.
//!
//! ## Alternatives rejected
//!
//! - **The number of the plan in a stored run**: the next image gives it to
//!   another.
//! - **The index of names in the image**: it follows from the plans, and one
//!   that was stored could be wrong.
//!
//! [`Plans::job`]: crate::Plans::job
//! [`Plans::handler`]: crate::Plans::handler

use crate::common::{Isolation, Place, Setting};
use crate::id::{CodecId, EventId, FuncId, JobId, LetId};

/// A job.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct JobPlan {
    /// Its name (this module's notes).
    pub name: Box<str>,
    /// Its body: takes the parameters and gives nothing.
    pub function: FuncId,
    /// How its arguments are stored: a record with a field for each parameter,
    /// in their order.
    pub arguments: CodecId,
    /// How it runs.
    pub options: WorkOptions,
    /// Where it is declared.
    pub place: Place,
}

/// An `on` declaration.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct HandlerPlan {
    /// Its name (this module's notes).
    pub name: Box<str>,
    /// What it handles.
    pub event: EventId,
    /// Its body: takes the event and gives nothing.
    pub function: FuncId,
    /// How it runs.
    pub options: WorkOptions,
    /// Where it is declared.
    pub place: Place,
}

/// How a job or a handler runs. Times are in microseconds.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct WorkOptions {
    /// How often a run that failed is tried again.
    pub retries: Setting<i64>,
    /// The option `backoff`: how long to wait before that.
    pub backoff: Setting<i64>,
    /// How long one try may take.
    pub timeout: Setting<i64>,
    /// For how long an equal run is not stored again.
    pub unique: Option<Setting<i64>>,
    /// How many runs there may be at a time.
    pub concurrency: Option<Setting<i64>>,
    /// The queue.
    pub queue: Setting<Box<str>>,
    /// Whether a run is one transaction.
    pub transaction: bool,
    /// How its transaction is kept apart from others.
    pub isolation: Setting<Isolation>,
}

/// When a job runs by itself.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct SchedulePlan {
    /// The job, which takes no arguments.
    pub job: JobId,
    /// When.
    pub every: Every,
    /// Where the option stands.
    pub place: Place,
}

/// The times of a schedule.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Every {
    /// Whenever so many microseconds have gone by, a second at least.
    Interval(i64),
    /// At these minutes.
    Cron(Cron),
    /// As the value of this `let` says, a `duration` or a `Cron`. Which of them
    /// it is, the type of the `let` tells.
    Startup(LetId),
}

/// The minutes of a `cron` literal, as sets of the values that its fields
/// allow: bit *n* stands for *n*. The bits 0 to 59 are the minutes of an hour,
/// 0 to 23 the hours of a day, 1 to 31 the days of a month, 1 to 12 the months,
/// and 0 to 6 the days of a week from Sunday. No set is empty, and none has
/// another bit.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Cron {
    /// The minutes.
    pub minutes: u64,
    /// The hours.
    pub hours: u32,
    /// The days of the month.
    pub days: u32,
    /// The months.
    pub months: u16,
    /// The days of the week.
    pub weekdays: u8,
    /// Whether the literal restricts both kinds of day. A day then has to be
    /// in one of the two sets, and otherwise in both.
    pub either_day: bool,
}

/// A type whose values are stored for handlers. *Interim:* there is one for
/// every type that the program emits or handles.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct EventPlan {
    /// The qualified name of the type (this module's notes), without type
    /// arguments. *Interim:* a program that emits or handles a type of one name
    /// with two lists of arguments is refused: by the name nobody could tell
    /// which of the two a stored value is.
    pub name: Box<str>,
    /// How a value is stored.
    pub codec: CodecId,
    /// Where the type is declared.
    pub place: Place,
}

/// A topic, with keys or without.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct TopicPlan {
    /// The qualified name of its `let` (this module's notes), by which the
    /// instances of the program know it.
    pub name: Box<str>,
    /// The `let` that holds it.
    pub value: LetId,
    /// How a key is sent. A `broadcast` has none.
    pub key: Option<CodecId>,
    /// How a message is sent.
    pub message: CodecId,
    /// Where it is declared.
    pub place: Place,
}
