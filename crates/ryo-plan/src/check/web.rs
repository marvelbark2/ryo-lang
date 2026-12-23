//! The rules of what the web executes: routes, results, socket routes, error
//! pages, markup; and of client functions, whose paths are like those of
//! routes.

use super::{Checked, Checker, all_named, distinct, named, operand, operands, rule, scale, there};
use crate::client::{ClientAnswer, ClientPlan, SentAs};
use crate::common::{Content, Setting, Verb};
use crate::id::CodecId;
use crate::markup::{AttributeKind, HoleValue, MarkupPiece, MarkupPlan};
use crate::plans::PlanKind;
use crate::route::{
    Endpoint, ErrorPagePlan, Guard, Input, Invalid, Lookup, Resolve, ResultPlan, ResultRow,
    RoutePlan, Segment, SocketPlan, Source,
};

/// What a segment of a path can be the value of.
#[derive(Clone, Copy, PartialEq, Eq)]
enum InPath {
    /// One segment.
    One,
    /// The rest.
    Rest,
    /// Either: a value with a codec program, which a client function sends or
    /// which a route reads.
    Any,
    /// It comes from elsewhere.
    No,
}

/// Whether the segments of a path name just those of its `count` inputs that
/// come from it, and nothing follows the rest. `is` says which these are.
fn path(
    segments: &[Segment],
    what: &'static str,
    count: usize,
    is: impl Fn(usize) -> InPath,
) -> Checked {
    let rest = segments.iter().position(|s| matches!(s, Segment::Rest(_)));
    rule(
        rest.is_none_or(|n| n + 1 == segments.len()),
        "a segment after the rest of a path",
    )?;
    let mut named_by = vec![false; count];
    for s in segments {
        let (n, wants) = match s {
            Segment::Literal(text) => {
                named(text)?;
                continue;
            }
            Segment::Param(n) => (*n, InPath::One),
            Segment::Rest(n) => (*n, InPath::Rest),
        };
        there(what, n, count)?;
        let is = is(n as usize);
        rule(
            is == wants || is == InPath::Any,
            "a segment of a path for a value that is not one",
        )?;
        named_by[n as usize] = true;
    }
    rule(
        (0..count).all(|n| named_by[n] || is(n) == InPath::No),
        "a value from the path that no segment names",
    )
}

impl Checker<'_> {
    fn resolve(&self, r: &Resolve) -> Checked {
        self.table(r.table)?;
        self.function(r.find)?;
        self.statement_id(r.statement)
    }

    fn lookup(&self, l: &Lookup) -> Checked {
        self.codec(l.key)?;
        self.resolve(&l.rows)
    }

    fn input(&self, i: &Input) -> Checked {
        named(&i.name)?;
        self.ty(i.ty)?;
        match &i.source {
            Source::Path(c) | Source::Query(c) | Source::QueryRecord(c) | Source::Body(c) => {
                self.codec(*c)?;
            }
            Source::PathRow(l) | Source::QueryRow(l) => self.lookup(l)?,
            Source::PathRest
            | Source::JsonBody
            | Source::RawBody
            | Source::LinkToken
            | Source::Connection => {}
        }
        i.default.map_or(Ok(()), |d| self.default(d))
    }

    /// Whether `by` resolves the `id`s that these programs read, and no others.
    fn resolves(&self, by: &[Resolve], programs: impl Iterator<Item = CodecId>) -> Checked {
        by.iter().try_for_each(|r| self.resolve(r))?;
        let mut tables: Vec<_> = by.iter().map(|r| r.table).collect();
        tables.sort_unstable();
        rule(
            tables.windows(2).all(|two| two[0] != two[1]),
            "a table whose `id`s are resolved twice",
        )?;
        rule(
            tables
                .iter()
                .all(|t| self.plans.table(*t).is_some_and(|t| t.policies.read)),
            "`id`s that are resolved for a table without a read policy",
        )?;
        let mut programs: Vec<_> = programs.map(CodecId::index).collect();
        programs.sort_unstable();
        programs.dedup();
        rule(
            programs.into_iter().all(|p| {
                let mut own = self.read_ids.own[p].iter();
                own.all(|t| tables.binary_search(t).is_ok())
                    && !(tables.is_empty() && self.read_ids.any[p])
            }),
            "an `id` that nobody resolves, though its table has a read policy",
        )
    }

    fn endpoint(&self, e: &Endpoint) -> Checked {
        path(&e.path, "input", e.inputs.len(), |n| {
            match e.inputs[n].source {
                Source::PathRest => InPath::Rest,
                Source::Path(_) => InPath::Any,
                Source::PathRow(_) => InPath::One,
                _ => InPath::No,
            }
        })?;
        // Each input of the path has a segment, so one more is a second.
        let segments = e.path.iter();
        let holes = segments.filter(|s| !matches!(s, Segment::Literal(_)));
        rule(
            holes.count() == e.path_inputs().count(),
            "an input that two segments of a path name",
        )?;
        e.host.as_ref().map_or(Ok(()), |h| self.named_setting(h))?;
        e.guards.iter().try_for_each(|g| match g {
            Guard::Require(f) => self.function(*f),
            Guard::Context(c) => self.context(*c),
        })?;
        rule(
            e.guards
                .is_sorted_by_key(|g| matches!(g, Guard::Context(_))),
            "a `require` after a context",
        )?;
        distinct(e.inputs.iter().map(|i| &i.name), "two inputs of one name")?;
        e.inputs.iter().try_for_each(|i| self.input(i))?;
        rule(
            count(e, |s| is_record(s) || is_whole_body(s)) <= 1,
            "two inputs that are a record or a body",
        )?;
        let programs = e.inputs.iter().filter_map(|i| match i.source {
            Source::Path(c) | Source::Query(c) | Source::QueryRecord(c) | Source::Body(c) => {
                Some(c)
            }
            _ => None,
        });
        self.resolves(&e.ids, programs)?;
        e.statements.iter().try_for_each(|u| {
            self.plan(
                u.plan,
                &[PlanKind::Statement, PlanKind::Part],
                "a plan that is no statement and no part where one is named",
            )
        })?;
        self.lets(e.cors)?;
        self.setting(&e.timeout)?;
        self.setting(&e.max_body)?;
        e.rate_limit.as_ref().map_or(Ok(()), |r| {
            named(&r.scope)?;
            self.a_let(r.value)
        })
    }

    pub(super) fn route_plan(&self, p: &RoutePlan) -> Checked {
        let e = &p.endpoint;
        self.endpoint(e)?;
        rule(
            count(e, |s| *s == Source::Connection) == 0,
            "a connection for what is no socket route",
        )?;
        let is_get = p.verb == Verb::Get;
        let elsewhere = |s: &Source| match s {
            Source::Body(_) => is_get,
            Source::QueryRecord(_) => !is_get,
            _ => false,
        };
        rule(
            count(e, elsewhere) == 0,
            "a record from the body of a `get`, or from the query string of another route",
        )?;
        rule(!p.safe || is_get, "a safe route that is no `get`")?;
        rule(
            !p.safe || !(p.transaction || p.idempotent),
            "a safe route that is a transaction or idempotent",
        )?;
        rule(
            !p.safe || count(e, is_whole_body) == 0,
            "a body of a safe route",
        )?;
        rule(
            !p.transaction || count(e, |s| *s == Source::RawBody) == 0,
            "a transaction with a body that can be read only once",
        )?;
        rule(p.safe || p.cache.is_none(), "a cache of what is not safe")?;
        self.function(p.handler)?;
        p.results.iter().try_for_each(|r| self.result_id(*r))?;
        self.setting(&p.isolation)?;
        self.lets(p.cache)?;
        if let Some(Invalid { page, inputs }) = &p.invalid {
            self.function(*page)?;
            let all = e.inputs.len();
            inputs.iter().try_for_each(|i| there("input", *i, all))?;
            rule(
                inputs.iter().copied().eq(0..all as u32),
                "a page for a form that does not take all inputs in their order",
            )?;
            rule(
                count(e, is_record) == 1,
                "a page for a form of a route without a record",
            )?;
        }
        p.error_page.map_or(Ok(()), |f| self.function(f))?;
        self.functions(&p.middleware)
    }

    pub(super) fn result_plan(&self, p: &ResultPlan) -> Checked {
        self.signature(&p.signature)?;
        match p.row {
            ResultRow::Empty | ResultRow::Html => Ok(()),
            ResultRow::Stream(c) => {
                rule(c != Content::Text, "a result that is a stream of text")?;
                self.content(c)
            }
            ResultRow::Data(c) => self.codec(c),
        }
    }

    pub(super) fn socket_plan(&self, p: &SocketPlan) -> Checked {
        let e = &p.endpoint;
        self.endpoint(e)?;
        rule(
            count(e, |s| *s == Source::Connection) == 1,
            "a socket route without its one connection",
        )?;
        rule(
            count(e, |s| matches!(s, Source::Body(_)) || is_whole_body(s)) == 0,
            "a body of a socket route",
        )?;
        self.function(p.body)?;
        for c in [p.incoming, p.outgoing] {
            rule(
                matches!(c, Content::Json(_) | Content::Bytes),
                "a message that is neither JSON nor bytes",
            )?;
            self.content(c)?;
        }
        let incoming = match p.incoming {
            Content::Json(c) => Some(c),
            _ => None,
        };
        self.resolves(&p.message_ids, incoming.into_iter())
    }

    pub(super) fn error_page_plan(&self, p: &ErrorPagePlan) -> Checked {
        all_named(&p.path)?;
        self.function(p.page)
    }

    pub(super) fn markup_plan(&self, p: &MarkupPlan) -> Checked {
        self.signature(&p.signature)?;
        rule(
            p.document == p.begins_with_html(),
            "markup of which it is not said right whether it is a document",
        )?;
        let mut after_text = false;
        for piece in &p.pieces {
            let is_text = matches!(piece, MarkupPiece::Constant(_));
            rule(!(is_text && after_text), "two constants of markup in a row")?;
            after_text = is_text;
            match piece {
                MarkupPiece::Constant(text) => {
                    rule(!text.is_empty(), "a constant of markup that is empty")?;
                }
                MarkupPiece::Content {
                    operand: n,
                    escape: _,
                    scale: digits,
                } => {
                    operand(*n, &p.signature)?;
                    scale(*digits)?;
                }
                MarkupPiece::Attribute {
                    name,
                    kind,
                    value,
                    scale: digits,
                } => {
                    named(name)?;
                    scale(*digits)?;
                    rule(
                        !matches!(kind, AttributeKind::Action(Verb::Get | Verb::Post)),
                        "a method in the address of a form that a browser can send with it",
                    )?;
                    match value {
                        HoleValue::Operand(n) => operand(*n, &p.signature)?,
                        HoleValue::Asset(file) => {
                            named(file)?;
                            rule(
                                matches!(kind, AttributeKind::Address | AttributeKind::Action(_)),
                                "a file of the assets where no address stands",
                            )?;
                        }
                    }
                }
                MarkupPiece::Deferred {
                    component,
                    name,
                    arguments,
                    fallback,
                } => {
                    self.function(*component)?;
                    named(name)?;
                    let all = arguments.iter().chain(fallback);
                    operands(all.copied(), &p.signature)?;
                }
            }
        }
        Ok(())
    }

    pub(super) fn client_plan(&self, p: &ClientPlan) -> Checked {
        self.signature(&p.signature)?;
        named(&p.client)?;
        named(&p.function)?;
        rule(
            p.sent.len() == p.signature.params.len(),
            "a client function that does not send each of its operands",
        )?;
        path(&p.path, "parameter", p.sent.len(), |n| match p.sent[n].to {
            SentAs::Path => InPath::Any,
            SentAs::Query | SentAs::Fields | SentAs::Body => InPath::No,
        })?;
        distinct(p.sent.iter().map(|s| &s.name), "two values of one name")?;
        p.sent.iter().try_for_each(|s| {
            named(&s.name)?;
            self.codec(s.codec)
        })?;
        let has_body = matches!(p.verb, Verb::Post | Verb::Put | Verb::Patch);
        let sent = |to| p.sent.iter().filter(|s| s.to == to).count();
        rule(
            sent(SentAs::Body) <= usize::from(has_body),
            "more bodies than the method has",
        )?;
        rule(
            !has_body || sent(SentAs::Fields) == 0,
            "a record in the query string of a method that has a body",
        )?;
        rule(
            p.idempotent
                || !matches!(p.verb, Verb::Post | Verb::Patch)
                || p.retries == Setting::Known(0),
            "another try of a call that must not be repeated",
        )?;
        self.setting(&p.base)?;
        self.lets(p.auth.into_iter().chain(p.headers.iter().copied()))?;
        self.setting(&p.timeout)?;
        self.setting(&p.retries)?;
        match p.answer {
            ClientAnswer::Nothing => Ok(()),
            ClientAnswer::Value(c) => {
                rule(c != Content::Html, "an answer that is markup")?;
                self.content(c)
            }
            ClientAnswer::Stream(c) => {
                rule(
                    matches!(c, Content::Json(_) | Content::Bytes),
                    "a stream of an answer that is neither JSON nor bytes",
                )?;
                self.content(c)
            }
        }
    }
}

/// How many inputs have such a source.
fn count(e: &Endpoint, is: impl Fn(&Source) -> bool) -> usize {
    e.inputs.iter().filter(|i| is(&i.source)).count()
}

fn is_record(s: &Source) -> bool {
    matches!(s, Source::QueryRecord(_) | Source::Body(_))
}

/// Whether it is the body as a whole, whatever it holds.
fn is_whole_body(s: &Source) -> bool {
    matches!(s, Source::JsonBody | Source::RawBody)
}
