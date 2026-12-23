//! The text form of jobs, handlers, schedules, events, topics and calls of
//! `env`.

use core::fmt::{self, Display, Formatter};

use super::{Lines, by, flags, micros, quoted, setting};
use crate::client::EnvPlan;
use crate::common::Isolation;
use crate::work::{
    Cron, EventPlan, Every, HandlerPlan, JobPlan, SchedulePlan, TopicPlan, WorkOptions,
};

/// The bits of a set, as ranges: `0,30` or `1-5`.
fn set(bits: u64) -> impl Display {
    by(move |f| {
        let has = |n: u32| n < 64 && bits & (1 << n) != 0;
        let mut comma = "";
        for low in (0..64).filter(|n| has(*n) && (*n == 0 || !has(*n - 1))) {
            let high = (low..64).take_while(|n| has(*n)).last().unwrap_or(low);
            if low == high {
                write!(f, "{comma}{low}")?;
            } else {
                write!(f, "{comma}{low}-{high}")?;
            }
            comma = ",";
        }
        Ok(())
    })
}

impl Display for Cron {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let (minutes, hours) = (set(self.minutes), set(self.hours.into()));
        let (days, months) = (set(self.days.into()), set(self.months.into()));
        let either = if self.either_day { "or" } else { "and" };
        let weekdays = set(self.weekdays.into());
        write!(
            f,
            "minutes {minutes}, hours {hours}, months {months}, days {days} {either} weekdays {weekdays}"
        )
    }
}

impl Lines<'_, '_> {
    fn options(&mut self, o: &WorkOptions) -> fmt::Result {
        self.line(format_args!("retries {}", setting(&o.retries, |n| *n)))?;
        self.line(format_args!(
            "backoff {}",
            setting(&o.backoff, |n| micros(*n))
        ))?;
        self.line(format_args!(
            "timeout {}",
            setting(&o.timeout, |n| micros(*n))
        ))?;
        let unique = o.unique.as_ref().map(|s| setting(s, |n| micros(*n)));
        self.maybe("unique", unique)?;
        let concurrency = o.concurrency.as_ref().map(|s| setting(s, |n| *n));
        self.maybe("concurrency", concurrency)?;
        self.line(format_args!("queue {}", setting(&o.queue, |q| quoted(q))))?;
        self.list("is", flags(&[(o.transaction, "a transaction")]))?;
        let isolation = setting(&o.isolation, |i: &Isolation| *i);
        self.line(format_args!("isolation {isolation}"))
    }

    pub(super) fn job_plan(&mut self, p: &JobPlan) -> fmt::Result {
        self.line(format_args!("name {}", quoted(&p.name)))?;
        self.line(format_args!("runs {} with {}", p.function, p.arguments))?;
        self.options(&p.options)
    }

    pub(super) fn handler_plan(&mut self, p: &HandlerPlan) -> fmt::Result {
        self.line(format_args!("name {}", quoted(&p.name)))?;
        self.line(format_args!("runs {} on {}", p.function, p.event))?;
        self.options(&p.options)
    }

    pub(super) fn schedule_plan(&mut self, p: &SchedulePlan) -> fmt::Result {
        self.line(format_args!("runs {}", p.job))?;
        match &p.every {
            Every::Interval(n) => self.line(format_args!("every {}", micros(*n))),
            Every::Cron(c) => self.line(format_args!("at {c}")),
            Every::Startup(l) => self.line(format_args!("every {l}")),
        }
    }

    pub(super) fn event_plan(&mut self, p: &EventPlan) -> fmt::Result {
        self.line(format_args!("name {}", quoted(&p.name)))?;
        self.line(format_args!("value {}", p.codec))
    }

    pub(super) fn topic_plan(&mut self, p: &TopicPlan) -> fmt::Result {
        self.line(format_args!("name {}", quoted(&p.name)))?;
        self.line(format_args!("held by {}", p.value))?;
        self.maybe("key", p.key)?;
        self.line(format_args!("message {}", p.message))
    }

    pub(super) fn env_plan(&mut self, p: &EnvPlan) -> fmt::Result {
        let (name, shape) = (quoted(&p.name), quoted(&p.shape));
        self.line(format_args!("name {name}, a {shape} by {}", p.codec))?;
        self.line(&p.signature)?;
        self.maybe("default", p.default)?;
        self.line(format_args!("for {}", quoted(&p.reader)))
    }
}
