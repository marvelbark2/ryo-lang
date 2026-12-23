//! Jobs, handlers, schedules, events and topics.

use ryo_plan::work::{
    Cron, EventPlan, Every, HandlerPlan, JobPlan, SchedulePlan, TopicPlan, WorkOptions,
};

use super::pack::{bodies, choices, records};

bodies! {
    JobPlan { place, name, function, arguments, options }
    HandlerPlan { place, name, event, function, options }
    SchedulePlan { place, job, every }
    EventPlan { place, name, codec }
    TopicPlan { place, name, value, key, message }
}

records! {
    WorkOptions {
        retries, backoff, timeout, unique, concurrency, queue, transaction, isolation
    }
    Cron { minutes, hours, days, months, weekdays, either_day }
}

choices! {
    Every, "schedule" {
        0 Interval(time),
        1 Cron(cron),
        2 Startup(option),
    }
}
