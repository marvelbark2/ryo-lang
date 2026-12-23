//! `orders/work.ryo`: jobs with each form of schedule, an event, and its
//! handlers. The file is in a folder, so its names have a path.
//!
//! ```ryo
//! // What is left for later.
//!
//! pub type Measured { tree: id<Tree>, shape: Branch }
//!
//! let pause: duration = env("WATER_EVERY", default: 6h)
//!
//! pub job confirm(purchase: id<Purchase>, prices: map<str, decimal>) with { retries: 5, backoff: 30s, timeout: 1m, unique: 1h, concurrency: 4, queue: "mail" } {
//!   let made = sudo { Purchase.get(purchase) }
//!   mail.queue(made.email, "Your trees", "There are {prices.len()} prices.")
//! }
//!
//! job tally() with { every: 1h } { log.info("trees", recent_trees()) }
//!
//! job sweep() with { every: cron"*/15 5-20 1-7 3-10 1" } {
//!   sudo { forget(Pruning.where(p => p.day < today().add_days(-365))) }
//! }
//!
//! job water() with { every: pause, transaction: false } { weather.publish("dry") }
//!
//! on Measured (m) { log.info("measured", m) }
//!
//! on Measured with { name: "orders.tally" } => tallied
//!
//! fn tallied(m: Measured) { log.info("tallied", m) }
//! ```

use super::names::{constants, functions, lets, tables, types};
use crate::client::EnvPlan;
use crate::codec::{CodecPlan, Field, Node, Shape};
use crate::common::{DefaultValue, Isolation, Place, Setting, Signature};
use crate::id::{CodecId, EnvId, EventId, HandlerPlanId, JobId, ScheduleId, TypeId};
use crate::plans::Plans;
use crate::work::{Cron, EventPlan, Every, HandlerPlan, JobPlan, SchedulePlan, WorkOptions};

fn at(line: u32, column: u32) -> Place {
    super::place("orders/work.ryo", line, column)
}

/// What the example uses of this file.
pub(super) struct Work {
    pub(super) confirm: JobId,
    pub(super) tally: JobId,
    pub(super) sweep: JobId,
    pub(super) water: JobId,
    pub(super) schedules: [ScheduleId; 3],
    pub(super) measured: EventId,
    pub(super) on_measured: HandlerPlanId,
    pub(super) tallied: HandlerPlanId,
    pub(super) water_every: EnvId,
}

pub(super) fn add(plans: &mut Plans, branch: CodecId) -> Work {
    let arguments = plans.add(confirm_arguments());
    let nothing = plans.add(CodecPlan {
        nodes: [Node::new(types::NOTHING, Shape::Record(Box::default()))].into(),
        place: at(12, 5),
    });
    let measured = plans.add(measured_codec(branch));
    let duration = plans.add(CodecPlan {
        nodes: [Node::leaf(TypeId::DURATION)].into(),
        place: at(5, 23),
    });
    let measured = plans.add(EventPlan {
        name: "orders.Measured".into(),
        codec: measured,
        place: at(3, 10),
    });
    let confirm = plans.add(JobPlan {
        name: "orders.confirm".into(),
        function: functions::CONFIRM,
        arguments,
        options: WorkOptions {
            retries: Setting::Known(5),
            backoff: Setting::Known(30_000_000),
            unique: Some(Setting::Known(3_600_000_000)),
            concurrency: Some(Setting::Known(4)),
            queue: Setting::Known("mail".into()),
            ..options()
        },
        place: at(7, 9),
    });
    let mut bare = |name: &str, function, options, place| {
        plans.add(JobPlan {
            name: name.into(),
            function,
            arguments: nothing,
            options,
            place,
        })
    };
    let tally = bare("orders.tally", functions::TALLY, options(), at(12, 5));
    let sweep = bare("orders.sweep", functions::SWEEP, options(), at(14, 5));
    let by_hand = WorkOptions {
        transaction: false,
        ..options()
    };
    let water = bare("orders.water", functions::WATER, by_hand, at(18, 5));
    let mut schedule = |job, every, place| plans.add(SchedulePlan { job, every, place });
    let schedules = [
        schedule(tally, Every::Interval(3_600_000_000), at(12, 20)),
        schedule(sweep, Every::Cron(CRON), at(14, 20)),
        schedule(water, Every::Startup(lets::PAUSE), at(18, 20)),
    ];
    Work {
        confirm,
        tally,
        sweep,
        water,
        schedules,
        measured,
        on_measured: plans.add(HandlerPlan {
            name: "orders.Measured".into(),
            event: measured,
            function: functions::ON_MEASURED,
            options: options(),
            place: at(20, 4),
        }),
        tallied: plans.add(HandlerPlan {
            name: "orders.tally".into(),
            event: measured,
            function: functions::TALLIED,
            options: options(),
            place: at(22, 4),
        }),
        water_every: plans.add(EnvPlan {
            name: "WATER_EVERY".into(),
            shape: "duration".into(),
            codec: duration,
            default: Some(DefaultValue::Constant(constants::SIX_HOURS)),
            reader: "orders.pause".into(),
            signature: Signature::direct([], [TypeId::DURATION.into()]),
            place: at(5, 23),
        }),
    }
}

/// `*/15 5-20 1-7 3-10 1`. It restricts the days of the month and those of the
/// week, so either is enough: the first seven days, and every Monday.
const CRON: Cron = Cron {
    minutes: 1 | 1 << 15 | 1 << 30 | 1 << 45,
    hours: (1 << 21) - (1 << 5),
    days: (1 << 8) - (1 << 1),
    months: (1 << 11) - (1 << 3),
    weekdays: 1 << 1,
    either_day: true,
};

/// Those of a job or a handler that states none.
pub(super) fn options() -> WorkOptions {
    WorkOptions {
        retries: Setting::Known(3),
        backoff: Setting::Known(1_000_000),
        timeout: Setting::Known(60_000_000),
        unique: None,
        concurrency: None,
        queue: Setting::Known("default".into()),
        transaction: true,
        isolation: Setting::Known(Isolation::Serializable),
    }
}

fn confirm_arguments() -> CodecPlan {
    let fields = [
        Field::required("purchase", 0, 0),
        Field::required("prices", 1, 3),
    ];
    let nodes = [
        Node::new(types::PURCHASE_ID, Shape::Id(tables::PURCHASE)),
        Node::leaf(TypeId::STR),
        Node::leaf(TypeId::DECIMAL),
        Node::new(types::PRICES, Shape::Map { key: 1, value: 2 }),
        Node::new(types::CONFIRM, Shape::Record(fields.into())),
    ];
    CodecPlan {
        nodes: nodes.into(),
        place: at(7, 9),
    }
}

fn measured_codec(branch: CodecId) -> CodecPlan {
    let fields = [
        Field::required("tree", 0, 0),
        Field::required("shape", 1, 1),
    ];
    let nodes = [
        Node::new(types::TREE_ID, Shape::Id(tables::TREE)),
        Node::new(types::BRANCH, Shape::Program(branch)),
        Node::new(types::MEASURED, Shape::Record(fields.into())),
    ];
    CodecPlan {
        nodes: nodes.into(),
        place: at(3, 10),
    }
}
