//! A stored run has a name, and a worker finds with it what to call.

use ryo_plan::Plans;
use ryo_plan::check::Entry;
use ryo_plan::examples::names::tables;
use ryo_plan::examples::{COUNTS, nursery};
use ryo_plan::id::{HandlerPlanId, JobId, PlanId};

#[test]
fn a_job_is_found_by_its_name() {
    let n = nursery();
    let jobs = [
        ("orders.confirm", n.confirm),
        ("orders.tally", n.tally),
        ("orders.sweep", n.sweep),
        ("orders.water", n.water),
    ];
    for (name, id) in jobs {
        let (found, plan) = n.plans.job(name).unwrap();
        assert_eq!((found, &*plan.name), (id, name));
        assert_eq!(n.plans.job_plan(id), Some(plan));
    }
    for name in [
        "",
        "confirm",
        "orders.confirm2",
        "orders.confir",
        "zzz",
        "orders.Measured",
    ] {
        assert_eq!(n.plans.job(name), None, "{name}");
    }
}

#[test]
fn a_handler_is_found_by_its_name() {
    let n = nursery();
    let handlers = [
        ("orders.Measured", n.on_measured),
        ("orders.tally", n.tallied),
        // It is in the root module, and its event is not.
        ("Measured", n.seen),
    ];
    for (name, id) in handlers {
        let (found, plan) = n.plans.handler(name).unwrap();
        assert_eq!((found, &*plan.name), (id, name));
    }
    assert_eq!(n.plans.handler("orders.confirm"), None);
}

/// One name for a job and a handler is no conflict: whoever stored the run
/// knew which of them it is.
#[test]
fn a_job_and_a_handler_can_share_a_name() {
    let n = nursery();
    let (job, _) = n.plans.job("orders.tally").unwrap();
    let (handler, _) = n.plans.handler("orders.tally").unwrap();
    assert_eq!((job, handler), (n.tally, n.tallied));
}

/// A package has names of its own: what it declares has its name before it, so
/// an application can have a job, a handler and a table of the same name.
#[test]
fn a_package_and_the_application_can_share_a_name() {
    let n = nursery();
    let mut plans = n.plans.clone();
    let mut sweep = plans.job_plan(n.sweep).unwrap().clone();
    sweep.name = "sweep".into();
    let own = plans.add(sweep.clone());
    sweep.name = "tidy:sweep".into();
    let theirs = plans.add(sweep.clone());
    let mut seen = plans.handler_plan(n.seen).unwrap().clone();
    seen.name = "tidy:Measured".into();
    let handler = plans.add(seen);
    // The names of tables follow those of the example in their order.
    for (name, stored) in [("Weed", "weed"), ("tidy:Weed", "tidy_weed")] {
        let mut weed = plans.table(tables::PRUNING).unwrap().clone();
        weed.name = name.into();
        weed.stored = stored.into();
        plans.add_table(weed);
    }
    assert_eq!(plans.check(&COUNTS), Ok(()));
    assert_eq!(plans.job("sweep").unwrap().0, own);
    assert_eq!(plans.job("tidy:sweep").unwrap().0, theirs);
    assert_eq!(plans.handler("Measured").unwrap().0, n.seen);
    assert_eq!(plans.handler("tidy:Measured").unwrap().0, handler);

    // Without the name of the package they are one.
    sweep.name = "sweep".into();
    let again = plans.add(sweep);
    let error = plans.check(&COUNTS).unwrap_err();
    assert_eq!(error.entry, Entry::Plan(again.into()));
}

/// The index follows what is added after somebody has asked, and does not
/// depend on the order in which the plans came.
#[test]
fn the_index_follows_the_plans() {
    let n = nursery();
    let job = n.plans.job_plan(n.confirm).unwrap();
    let mut plans = Plans::new();
    assert_eq!(plans.job("a"), None);
    for name in ["c", "a", "b"] {
        let mut job = job.clone();
        job.name = name.into();
        plans.add(job);
        assert!(plans.job(name).is_some());
    }
    let reserved = plans.reserve::<ryo_plan::work::JobPlan>();
    assert_eq!(plans.job("d"), None);
    let mut last = job.clone();
    last.name = "d".into();
    plans.define(reserved, last);
    let ids = ["a", "b", "c", "d"].map(|name| plans.job(name).unwrap().0);
    assert_eq!(ids, [JobId(1), JobId(2), JobId(0), JobId(3)]);
}

/// Handlers too are found whatever the order in which they came.
#[test]
fn the_index_puts_handlers_in_order() {
    let n = nursery();
    let handler = n.plans.handler_plan(n.on_measured).unwrap();
    let mut plans = Plans::new();
    for name in ["c", "a", "b"] {
        let mut handler = handler.clone();
        handler.name = name.into();
        plans.add(handler);
    }
    let ids = ["a", "b", "c"].map(|name| plans.handler(name).unwrap().0);
    assert_eq!(ids, [HandlerPlanId(1), HandlerPlanId(2), HandlerPlanId(0)]);
}

/// Of several names that come twice, the error is about the first plan that
/// has one of an earlier plan.
#[test]
fn the_first_repeated_name_is_told() {
    let n = nursery();
    let first = n.plans.len() as u32;
    let mut jobs = n.plans.clone();
    for id in [n.tally, n.confirm] {
        jobs.add(jobs.job_plan(id).unwrap().clone());
    }
    let mut handlers = n.plans.clone();
    for id in [n.tallied, n.on_measured] {
        handlers.add(handlers.handler_plan(id).unwrap().clone());
    }
    for plans in [jobs, handlers] {
        let error = plans.check(&COUNTS).unwrap_err();
        assert_eq!(error.entry, Entry::Plan(PlanId(first)), "{error}");
    }
}
