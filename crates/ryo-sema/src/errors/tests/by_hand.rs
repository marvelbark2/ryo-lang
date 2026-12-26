//! The sets of the three programs of [`fixtures`], against tables that were
//! derived by hand from their sources, before there was anything to compare
//! with, and against the slots of the completed programs.
//!
//! A line is a body: whose it is, and after `=` its set, then those of its
//! lambdas, between bars. `-` is the empty set, and `any` the member *any*
//! (§9.8(6)). Two lines with one name are two instances.

use crate::calls::{Calls, Order, library::Library};
use crate::errors::{Inferred, infer};
use crate::hir::fixtures::{self, Fixture};
use crate::hir::{BodyOwner, DefKind, ErrorSet, Program};
use std::fmt::Write;

fn inferred(fixture: &Fixture) -> Inferred {
    let library = Library::of_fixture(&fixture.program, &fixture.library);
    let calls = Calls::new(&fixture.program, &library);
    let inferred = infer(&calls, &Order::of(&calls));
    super::fold::agrees(&calls, &inferred);
    inferred
}

/// A set as the tables write it.
pub(super) fn shown(program: &Program, set: &ErrorSet) -> String {
    let types = &program.types;
    let names = set.errors().iter();
    let names = names.map(|&error| types.text(types.decl_name(error)));
    let names: Vec<&str> = names.chain(set.any().then_some("any")).collect();
    match names.is_empty() {
        true => "-".to_owned(),
        false => names.join(" "),
    }
}

/// What was found, as the tables write it.
fn table(program: &Program, inferred: &Inferred) -> String {
    let mut text = String::new();
    let mut lambdas = inferred.lambdas.iter().peekable();
    for (id, set) in &inferred.bodies {
        let owner = match program.body(*id).owner {
            BodyOwner::Def(def) => program.types.path(def).to_owned(),
            BodyOwner::Site(site) => program.types.label(site).to_owned(),
            BodyOwner::EntryDefault { entry, param } => {
                format!("{}, {param}", program.types.show_entry(entry))
            }
        };
        write!(text, "{owner} = {}", shown(program, set)).unwrap();
        while let Some((_, _, set)) = lambdas.next_if(|(body, ..)| body == id) {
            write!(text, " | {}", shown(program, set)).unwrap();
        }
        text.push('\n');
    }
    assert!(lambdas.next().is_none(), "each lambda is behind its body");
    text
}

const TABLES: [(&str, &str); 3] = [
    ("reading_room", READING_ROOM),
    ("harbour", HARBOUR),
    ("leftovers", LEFTOVERS),
];

#[test]
fn the_fixtures_throw_what_was_derived_by_hand() {
    for (fixture, (name, expected)) in fixtures::all().iter().zip(TABLES) {
        assert_eq!(fixture.name, name);
        let found = table(&fixture.program, &inferred(fixture));
        let (found, expected): (Vec<&str>, Vec<&str>) =
            (found.lines().collect(), expected.trim().lines().collect());
        let differing: Vec<String> = found
            .iter()
            .zip(&expected)
            .filter(|(found, expected)| found != expected)
            .map(|(found, expected)| format!("found   {found}\nby hand {expected}"))
            .collect();
        assert!(differing.is_empty(), "{name}:\n{}", differing.join("\n"));
        assert_eq!(found.len(), expected.len(), "{name}");
    }
}

/// The slots of the completed programs were filled by another walk, which goes up
/// the trees and shares nothing with this one. And what a completed program
/// throws is what the bare one does: no slot is read, and what a later pass has
/// inserted changes nothing.
#[test]
fn the_completed_fixtures_have_the_same_in_their_slots() {
    for bare in fixtures::all() {
        let before = inferred(&bare);
        let fixture = fixtures::complete(bare);
        let program = &fixture.program;
        let found = inferred(&fixture);
        assert_eq!(found.bodies, before.bodies);
        assert_eq!(found.lambdas, before.lambdas);
        assert_eq!(found.clients, before.clients);
        for (id, set) in &found.bodies {
            let slot = program.body(*id).slots.errors.as_ref();
            assert_eq!(slot, Some(set), "{}: {id:?}", fixture.name);
        }
        for (id, lambda, set) in &found.lambdas {
            let slot = program.body(*id).lambda(*lambda).slots.errors.as_ref();
            assert_eq!(slot, Some(set), "{}: {id:?}, {lambda:?}", fixture.name);
        }
        let clients = program.defs().iter();
        let clients: Vec<_> = clients
            .filter_map(|(id, def)| match &def.kind {
                DefKind::ClientFn(client) => Some((id, client.errors.clone()?)),
                _ => None,
            })
            .collect();
        assert_eq!(clients, found.clients, "{}", fixture.name);
        for (_, set) in &found.clients {
            assert_eq!(shown(program, set), "Upstream Timeout");
        }
    }
}

const READING_ROOM: &str = "
std.mail.queue = -
std.mail.queue = -
reading_room.Frame = -
reading_room.Line = -
reading_room.Waiting = - | -
reading_room.Facts = -
reading_room.Drawn = -
reading_room.as_facts = -
reading_room.as_drawn = -
reading_room.Oops = -
reading_room.timed = -
reading_room.get /shelves = NotFound Invalid | - | - | -
reading_room.on_shelf = -
reading_room.get /books/{book} = NotFound Invalid | -
reading_room.get /books/{book}/forms = NotFound Invalid
reading_room.group /me.get /loans = Unauthorized NotFound Invalid | Unauthorized | -
reading_room.group /me.post /loans/{loan}/renew = Unauthorized Forbidden NotFound Invalid
reading_room.group /me.patch /address = BadRequest Unauthorized NotFound Conflict UnsupportedMediaType Invalid
reading_room.get /door = -
reading_room.misses = -
reading_room.post /door = BadRequest Unauthorized NotFound UnsupportedMediaType Invalid | - | -
reading_room.visits = -
reading_room.reader = Unauthorized
reading_room.me = -
reading_room.group /card.delete /visit = -
reading_room.group /card.post /words = BadRequest Unauthorized NotFound Conflict UnsupportedMediaType Invalid | -
reading_room.group /card.get /words = -
reading_room.NewWords = -
reading_room.catalogue.price_of = -
reading_room.catalogue.widest = -
reading_room.catalogue.widest = -
reading_room.catalogue.names = -
reading_room.desk.longest = -
reading_room.desk.group /desk.post /loans = BadRequest Unauthorized Forbidden NotFound UnsupportedMediaType Invalid CardBlocked
reading_room.desk.group /desk.get /loans/{loan} = Unauthorized NotFound Invalid
reading_room.desk.group /desk.post /loans/{loan}/fines = Unauthorized Forbidden NotFound Invalid
reading_room.desk.group /desk.put /books/{book.isbn} = BadRequest NotFound Conflict UnsupportedMediaType Invalid | -
reading_room.desk.group /desk.post /remarks = BadRequest Unauthorized NotFound UnsupportedMediaType Invalid
reading_room.desk.group /desk.get /remarks = Unauthorized NotFound Invalid | Unauthorized
reading_room.desk.group /desk.delete /books/{book} = NotFound Conflict Invalid
reading_room.desk.group /desk.get /money = Invalid | - | - | - | - | - | -
reading_room.desk.lend = Unauthorized Forbidden Invalid CardBlocked | -
reading_room.desk.charge = Invalid
reading_room.desk.due_of = Unauthorized Forbidden
reading_room.desk.tell = -
reading_room.desk.remind = - | - | -
reading_room.desk.sweep = Invalid | Invalid | - | Invalid
reading_room.desk.on LoanMade = Unauthorized NotFound | NotFound | Unauthorized
reading_room.desk.noted = - | -
reading_room.desk.on LoanMade~2 = -
reading_room.desk.test a copy is lent to one reader = Conflict Invalid CardBlocked any | Invalid CardBlocked | Invalid CardBlocked | Invalid CardBlocked
BadRequest.message = -
Unauthorized.login = -
Forbidden.message = -
NotFound.what = -
Conflict.field = -
Conflict.message = -
UnsupportedMediaType.media = -
Upstream.upstream_status = -
Upstream.message = -
Unavailable.retry_after = -
Overflow.what = -
Timeout.what = -
std.mail.queue.param3 = -
std.mail.queue.param4 = -
std.mail.queue.param5 = -
reading_room.Address.town = -
reading_room.Range.open = -
reading_room.Reader.joined = -
reading_room.Reader.staff = -
reading_room.Book.place = -
reading_room.Book.price = -
reading_room.Loan.reader = Unauthorized
reading_room.Loan.renewals = -
reading_room.Loan.require = -
reading_room.Loan.read = Unauthorized
reading_room.Loan.write = Unauthorized
reading_room.Loan.create = Unauthorized
reading_room.Fine.paid = -
reading_room.LoanMade.days = -
reading_room.LoanMade.require = -
reading_room.Frame.param1 = -
reading_room.get /shelves.param1 = -
reading_room.get /shelves.param2 = -
reading_room.get /shelves.public = -
reading_room.get /shelves.use = -
reading_room.get /books/{book}.public = -
reading_room.get /books/{book}.cache = -
reading_room.get /books/{book}/forms.public = -
reading_room.group /me.error_page = -
reading_room.group /me.require = Forbidden
reading_room.group /me.get /loans.param0 = Invalid
reading_room.group /me.get /loans.param1 = -
reading_room.group /me.post /loans/{loan}/renew.in0 = Unauthorized
reading_room.group /me.post /loans/{loan}/renew.timeout = -
reading_room.group /me.post /loans/{loan}/renew.isolation = -
reading_room.get /door.public = -
reading_room.post /door.public = -
reading_room.post /door.transaction = -
reading_room.post /door.rate_limit = -
reading_room.group /card.require = Forbidden
reading_room.group /card.post /words.invalid = -
reading_room.desk.NewLoan.days = -
reading_room.desk.group /desk.require = Unauthorized Forbidden
reading_room.desk.lend.param2 = -
reading_room.desk.remind.param1 = -
reading_room.desk.remind.retries = -
reading_room.desk.remind.backoff = -
reading_room.desk.remind.unique = -
reading_room.desk.remind.queue = -
reading_room.desk.sweep.every = -
reading_room.desk.sweep.concurrency = -
reading_room.desk.on LoanMade~2.name = -
[coll]sorted_by, 2 = -
[forms]Field, 3 = -
[forms]Field, 4 = -
[once]once, 1 = -
[test]expect, 1 = -
[time]at, 1 = -
[time]at, 2 = -
[time]at, 3 = -
[time]at, 4 = -
[time]today, 0 = -
[web_limits]rate, 2 = -
[web_response]created, 1 = -
[web_response]invalid, 1 = -
[web_response]redirect, 1 = -
[web_response]text, 1 = -
std.auth.sessions, 1 = -
std.auth.sessions, 2 = -
std.auth.sessions, 3 = -
std.cache.public, 1 = -
std.cookies.set, 2 = -
std.cookies.set, 3 = -
std.cookies.set, 4 = -
std.cookies.set, 5 = -
std.cookies.set, 6 = -
std.log.info, 1 = -
std.mail.queue, 3 = -
std.mail.queue, 4 = -
std.mail.queue, 5 = -
std.request.get, 1 = -
std.request.get, 2 = -
";

const HARBOUR: &str = "
harbour.office_key = -
harbour.office = -
harbour.no_storm = -
harbour.group /api.get /berths = NotFound Invalid | - | - | -
harbour.group /api.get /visits = NotFound Invalid | -
harbour.group /api.post /berths/{berth}/visits = BadRequest NotFound UnsupportedMediaType Invalid Unavailable Storm Full | Invalid Full
harbour.group /api.group /papers.put /{visit} = NotFound Invalid
harbour.group /api.patch /berths/{berth} = BadRequest NotFound Conflict UnsupportedMediaType Invalid
harbour.group /api.delete /visits/{visit} = NotFound Invalid
harbour.brief_of = -
harbour.plan_of = -
harbour.manned = -
harbour.later_visits = Invalid | -
harbour.report_of = -
harbour.get /papers/{path...} = NotFound Invalid
harbour.get /open/{berth} = Forbidden NotFound Invalid
harbour.get /tides = Overflow
harbour.get /tides/{day} = NotFound Invalid Upstream Timeout | Upstream Timeout
harbour.group /live.ws /berths/{berth} = NotFound Invalid Overflow | -
harbour.archive_url = -
harbour.archive = -
harbour.recent = -
harbour.tidy = -
harbour.how_many = -
harbour.draw = NotFound Invalid Upstream Timeout
harbour.middle = - | -
harbour.letters = - | -
harbour.third = -
harbour.give_back = any
harbour.piers = - | -
harbour.by_depth = - | -
harbour.both = Upstream Timeout | Upstream Timeout | Upstream Timeout | - | - | -
harbour.test a ship has a name = Conflict Invalid Upstream Timeout | Invalid
harbour.watch.berths = -
harbour.watch.tide = -
harbour.watch.words = -
BadRequest.message = -
Unauthorized.login = -
Forbidden.message = -
NotFound.what = -
Conflict.field = -
Conflict.message = -
UnsupportedMediaType.media = -
Upstream.upstream_status = -
Upstream.message = -
Unavailable.retry_after = -
Overflow.what = -
Timeout.what = -
std.mail.queue.param3 = -
std.mail.queue.param4 = -
std.mail.queue.param5 = -
harbour.Wanted.deep = -
harbour.Wanted.size = -
harbour.Plan.stay = -
harbour.Plan.require = -
harbour.Report.nights = -
harbour.no_storm.param1 = -
harbour.group /api.cors = -
harbour.group /api.require = Forbidden
harbour.group /api.post /berths/{berth}/visits.idempotent = -
harbour.group /api.group /papers.transaction = -
harbour.group /api.group /papers.require = Forbidden
harbour.group /api.group /papers.put /{visit}.max_body = -
harbour.get /papers/{path...}.public = -
harbour.get /tides.public = -
harbour.get /tides.timeout = -
harbour.get /tides/{day}.public = -
harbour.group /live.require = Forbidden
harbour.group /live.ws /berths/{berth}.max_body = -
harbour.Berth.mode = -
harbour.Berth.tags = -
harbour.Visit.stay = -
harbour.Visit.nights = -
harbour.Full.there = -
harbour.tides.timeout = -
harbour.tides.base = -
harbour.tides.auth = -
harbour.tides.at.timeout = -
harbour.tides.at.retries = -
harbour.tides.reserve.idempotent = -
harbour.tidy.every = -
harbour.tidy.transaction = -
harbour.draw.queue = -
harbour.draw.timeout = -
harbour.draw.transaction = -
harbour.give_back.param1 = -
harbour.watch.Answer.case1.at = -
[coll]parallel_map, 1 = -
[config]env, 1 = -
[sh]run, 1 = -
[sh]run, 2 = -
[sockets]close, 1 = -
[sockets]close, 2 = -
[time]at, 1 = -
[time]at, 2 = -
[time]at, 3 = -
[time]at, 4 = -
[time]date, 1 = -
[tx]transaction, 0 = -
[web_response]download, 2 = -
[web_response]redirect#1, 1 = -
[web_response]respond, 1 = -
std.cors.allow, 1 = -
std.cors.allow, 2 = -
std.cors.allow, 3 = -
std.cors.allow, 4 = -
std.log.info, 1 = -
std.log.warn, 1 = -
std.mail.queue, 3 = -
std.mail.queue, 4 = -
std.mail.queue, 5 = -
std.request.post, 1 = -
std.request.post, 2 = -
std.request.post, 3 = -
std.request.post, 4 = -
";

const LEFTOVERS: &str = "
leftovers.keep = Conflict Invalid
leftovers.hold = Invalid
leftovers.front = -
leftovers.get / = -
leftovers.get /lost = -
leftovers.broken = -
leftovers.guess = -
leftovers.same = -
leftovers.same = -
leftovers.twice = -
leftovers.shape = -
leftovers.front_of = -
leftovers.size_of = -
leftovers.unwrap = -
leftovers.as_long = -
leftovers.shorter = -
BadRequest.message = -
Unauthorized.login = -
Forbidden.message = -
NotFound.what = -
Conflict.field = -
Conflict.message = -
UnsupportedMediaType.media = -
Upstream.upstream_status = -
Upstream.message = -
Unavailable.retry_after = -
Overflow.what = -
Timeout.what = -
std.mail.queue.param3 = -
std.mail.queue.param4 = -
std.mail.queue.param5 = -
leftovers.get /.public = -
leftovers.get /lost.public = -
";
