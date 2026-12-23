//! The rules of jobs, handlers, schedules, events, topics and calls of `env`.

use super::{Checked, Checker, named, rule};
use crate::client::EnvPlan;
use crate::common::DefaultValue;
use crate::work::{
    Cron, EventPlan, Every, HandlerPlan, JobPlan, SchedulePlan, TopicPlan, WorkOptions,
};

/// The bits `low` to `high`.
const fn bits(low: u32, high: u32) -> u64 {
    (u64::MAX >> (63 - high)) & (u64::MAX << low)
}

fn cron(c: &Cron) -> Checked {
    let sets = [
        (c.minutes, bits(0, 59)),
        (u64::from(c.hours), bits(0, 23)),
        (u64::from(c.days), bits(1, 31)),
        (u64::from(c.months), bits(1, 12)),
        (u64::from(c.weekdays), bits(0, 6)),
    ];
    rule(
        sets.iter().all(|(set, all)| set & !all == 0),
        "a time of a schedule that does not exist",
    )?;
    rule(
        sets.iter().all(|(set, _)| *set != 0),
        "a schedule that no time fulfils",
    )
}

impl Checker<'_> {
    fn options(&self, o: &WorkOptions) -> Checked {
        for s in [&o.retries, &o.backoff, &o.timeout] {
            self.setting(s)?;
        }
        for s in o.unique.iter().chain(&o.concurrency) {
            self.setting(s)?;
        }
        self.named_setting(&o.queue)?;
        self.setting(&o.isolation)
    }

    pub(super) fn job_plan(&self, p: &JobPlan) -> Checked {
        named(&p.name)?;
        self.function(p.function)?;
        self.codec(p.arguments)?;
        self.options(&p.options)
    }

    pub(super) fn handler_plan(&self, p: &HandlerPlan) -> Checked {
        named(&p.name)?;
        self.event_id(p.event)?;
        self.function(p.function)?;
        self.options(&p.options)
    }

    pub(super) fn schedule_plan(&self, p: &SchedulePlan) -> Checked {
        self.job_id(p.job)?;
        match &p.every {
            Every::Interval(n) => rule(*n >= 1_000_000, "a schedule of less than a second"),
            Every::Cron(c) => cron(c),
            Every::Startup(l) => self.a_let(*l),
        }
    }

    pub(super) fn event_plan(&self, p: &EventPlan) -> Checked {
        named(&p.name)?;
        self.codec(p.codec)
    }

    pub(super) fn topic_plan(&self, p: &TopicPlan) -> Checked {
        named(&p.name)?;
        self.a_let(p.value)?;
        self.codecs(p.key.into_iter().chain([p.message]))
    }

    pub(super) fn env_plan(&self, p: &EnvPlan) -> Checked {
        self.signature(&p.signature)?;
        named(&p.name)?;
        named(&p.reader)?;
        self.codec(p.codec)?;
        match p.default {
            None => Ok(()),
            Some(DefaultValue::Constant(k)) => self.constant(k),
            Some(DefaultValue::Computed(_)) => rule(false, "a default of `env` that is computed"),
        }
    }
}
