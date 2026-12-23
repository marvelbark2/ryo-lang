//! The rules of what the web executes: routes, results, socket routes, error
//! pages, markup; and of client functions, whose paths are like those of
//! routes.

use super::{Checked, Checker, all_named, named, operand, operands, rule, there};
use crate::client::{ClientAnswer, ClientPlan, SentAs};
use crate::markup::{HoleValue, MarkupPiece, MarkupPlan};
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
    /// Either: a client function says that a value goes into its path, and not
    /// how much of the path it is.
    Any,
    /// It comes from elsewhere.
    No,
}

/// Whether the segments of a path name just those of its `count` inputs that
/// come from it. `is` says which these are.
fn path(
    segments: &[Segment],
    what: &'static str,
    count: usize,
    is: impl Fn(usize) -> InPath,
) -> Checked {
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

    fn endpoint(&self, e: &Endpoint) -> Checked {
        path(&e.path, "input", e.inputs.len(), |n| {
            match e.inputs[n].source {
                Source::PathRest => InPath::Rest,
                s if s.is_in_path() => InPath::One,
                _ => InPath::No,
            }
        })?;
        let rest = e.path.iter().position(|s| matches!(s, Segment::Rest(_)));
        rule(
            rest.is_none_or(|n| n + 1 == e.path.len()),
            "a segment after the rest of a path",
        )?;
        e.host.as_ref().map_or(Ok(()), |h| self.named_setting(h))?;
        e.guards.iter().try_for_each(|g| match g {
            Guard::Require(f) => self.function(*f),
            Guard::Context(c) => self.context(*c),
        })?;
        e.inputs.iter().try_for_each(|i| self.input(i))?;
        e.ids.iter().try_for_each(|r| self.resolve(r))?;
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
        self.endpoint(&p.endpoint)?;
        let mut inputs = p.endpoint.inputs.iter();
        rule(
            inputs.all(|i| i.source != Source::Connection),
            "a connection for what is no socket route",
        )?;
        self.function(p.handler)?;
        p.results.iter().try_for_each(|r| self.result_id(*r))?;
        self.setting(&p.isolation)?;
        self.lets(p.cache)?;
        if let Some(Invalid { page, inputs }) = &p.invalid {
            self.function(*page)?;
            let count = p.endpoint.inputs.len();
            inputs.iter().try_for_each(|i| there("input", *i, count))?;
        }
        p.error_page.map_or(Ok(()), |f| self.function(f))?;
        self.functions(&p.middleware)
    }

    pub(super) fn result_plan(&self, p: &ResultPlan) -> Checked {
        self.signature(&p.signature)?;
        match p.row {
            ResultRow::Empty | ResultRow::Html => Ok(()),
            ResultRow::Stream(c) => self.content(c),
            ResultRow::Data(c) => self.codec(c),
        }
    }

    pub(super) fn socket_plan(&self, p: &SocketPlan) -> Checked {
        self.endpoint(&p.endpoint)?;
        self.function(p.body)?;
        self.content(p.incoming)?;
        self.content(p.outgoing)?;
        p.message_ids.iter().try_for_each(|r| self.resolve(r))
    }

    pub(super) fn error_page_plan(&self, p: &ErrorPagePlan) -> Checked {
        all_named(&p.path)?;
        self.function(p.page)
    }

    pub(super) fn markup_plan(&self, p: &MarkupPlan) -> Checked {
        self.signature(&p.signature)?;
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
                    scale: _,
                } => operand(*n, &p.signature)?,
                MarkupPiece::Attribute {
                    name,
                    kind: _,
                    value,
                    scale: _,
                } => {
                    named(name)?;
                    match value {
                        HoleValue::Operand(n) => operand(*n, &p.signature)?,
                        HoleValue::Asset(file) => named(file)?,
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
        p.sent.iter().try_for_each(|s| {
            named(&s.name)?;
            self.codec(s.codec)
        })?;
        self.setting(&p.base)?;
        self.lets(p.auth.into_iter().chain(p.headers.iter().copied()))?;
        self.setting(&p.timeout)?;
        self.setting(&p.retries)?;
        match p.answer {
            ClientAnswer::Nothing => Ok(()),
            ClientAnswer::Value(c) | ClientAnswer::Stream(c) => self.content(c),
        }
    }
}
