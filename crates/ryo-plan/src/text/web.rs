//! The text form of routes, socket routes, results, error pages, markup and
//! client functions.

use core::fmt::{self, Display, Formatter};

use super::{Lines, by, flags, micros, operand, quoted, segment, setting};
use crate::client::{ClientAnswer, ClientPlan, SentAs};
use crate::common::Isolation;
use crate::markup::{AttributeKind, Escape, HoleValue, MarkupPiece, MarkupPlan};
use crate::route::{
    Endpoint, ErrorPagePlan, Guard, Invalid, RateLimit, Resolve, ResultPlan, ResultRow, RoutePlan,
    Segment, SocketPlan, Source, Stage,
};

/// A path, whose holes show the numbers of their values.
fn path(segments: &[Segment]) -> impl Display + '_ {
    by(move |f| {
        segments.iter().try_for_each(|s| match s {
            Segment::Literal(text) => write!(f, "/{}", segment(text)),
            Segment::Param(n) => write!(f, "/{{{n}}}"),
            Segment::Rest(n) => write!(f, "/{{{n}...}}"),
        })?;
        f.write_str(if segments.is_empty() { "/" } else { "" })
    })
}

fn bytes(n: i64) -> impl Display {
    by(move |f| write!(f, "{n}b"))
}

fn text_setting(s: &crate::common::Setting<Box<str>>) -> impl Display + '_ {
    setting(s, |t| quoted(t))
}

impl Display for Resolve {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "{} by {}, {}", self.table, self.find, self.statement)
    }
}

impl Display for Guard {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Guard::Require(g) => write!(f, "require {g}"),
            Guard::Context(c) => write!(f, "{c}"),
        }
    }
}

impl Display for RateLimit {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        let keyed = if self.keyed { " by key" } else { "" };
        write!(f, "{} of {}{keyed}", self.value, quoted(&self.scope))
    }
}

impl Display for Invalid {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        write!(f, "invalid {} with", self.page)?;
        self.inputs.iter().try_for_each(|n| write!(f, " {n}"))
    }
}

impl Display for Source {
    fn fmt(&self, f: &mut Formatter<'_>) -> fmt::Result {
        match self {
            Source::Path(c) => write!(f, "path {c}"),
            Source::PathRest => f.write_str("path, the rest"),
            Source::PathRow(l) => write!(f, "path {}, row of {}", l.key, l.rows),
            Source::Query(c) => write!(f, "query {c}"),
            Source::QueryRow(l) => write!(f, "query {}, row of {}", l.key, l.rows),
            Source::QueryRecord(c) => write!(f, "query, all of it {c}"),
            Source::Body(c) => write!(f, "body {c}"),
            Source::JsonBody => f.write_str("body, any json"),
            Source::RawBody => f.write_str("body, raw"),
            Source::LinkToken => f.write_str("link token"),
            Source::Connection => f.write_str("connection"),
        }
    }
}

impl Lines<'_, '_> {
    fn endpoint(&mut self, e: &Endpoint) -> fmt::Result {
        for (n, i) in e.inputs.iter().enumerate() {
            let default = by(|f| i.default.map_or(Ok(()), |d| write!(f, ", default {d}")));
            let (name, ty, source) = (quoted(&i.name), i.ty, i.source);
            self.line(format_args!("input {n} {name} {ty}: {source}{default}"))?;
        }
        for r in &e.ids {
            self.line(format_args!("ids of {r}"))?;
        }
        for u in &e.statements {
            let many = if u.many { ", many" } else { "" };
            self.line(format_args!("uses {}{many}", u.plan))?;
        }
        self.maybe("cors", e.cors)?;
        self.line(format_args!(
            "timeout {}",
            setting(&e.timeout, |n| micros(*n))
        ))
    }

    fn stage(&mut self, s: &Stage<'_>) -> fmt::Result {
        let number = by(|f| match s.step() {
            Some(n) => write!(f, "{n:>2}"),
            None => f.write_str(" +"),
        });
        let commas = |f: &mut Formatter<'_>, all: &[&dyn Display]| {
            all.iter()
                .enumerate()
                .try_for_each(|(i, x)| write!(f, "{} {x}", if i == 0 { "" } else { "," }))
        };
        let what = by(|f| match s {
            Stage::Read => f.write_str("read"),
            Stage::Match { host, path: p } => {
                write!(f, "match {}", path(p))?;
                host.map_or(Ok(()), |h| write!(f, " on {}", text_setting(h)))
            }
            Stage::Admit {
                max_body,
                rate_limit,
            } => {
                write!(f, "admit {}", setting(max_body, |n| bytes(*n)))?;
                rate_limit.map_or(Ok(()), |r| write!(f, ", rate {r}"))
            }
            Stage::Origin { cors } => {
                f.write_str("origin")?;
                cors.map_or(Ok(()), |l| write!(f, " {l}"))
            }
            Stage::Guards { guards, rate_limit } => {
                f.write_str("guards")?;
                let rate = rate_limit.map(|r| by(move |f| write!(f, "rate {r}")));
                let mut all: Vec<&dyn Display> = Vec::new();
                all.extend(guards.iter().map(|g| g as &dyn Display));
                all.extend(rate.iter().map(|r| r as &dyn Display));
                commas(f, &all)
            }
            Stage::MiddlewareIn(all) => {
                f.write_str("middleware in")?;
                let all: Vec<&dyn Display> = all.iter().map(|x| x as &dyn Display).collect();
                commas(f, &all)
            }
            Stage::Inputs { endpoint, invalid } => {
                f.write_str("inputs:")?;
                let part = |f: &mut Formatter<'_>, name, all: &[u32]| {
                    if all.is_empty() {
                        return Ok(());
                    }
                    write!(f, " {name}")?;
                    all.iter().try_for_each(|n| write!(f, " {n}"))
                };
                let of_path: Vec<u32> = endpoint.path_inputs().map(|(n, _)| n).collect();
                let rows: Vec<u32> = endpoint.row_inputs().map(|(n, ..)| n).collect();
                let others: Vec<u32> = endpoint.request_inputs().map(|(n, _)| n).collect();
                part(f, "path", &of_path)?;
                part(f, "rows", &rows)?;
                part(f, "request", &others)?;
                f.write_str(if endpoint.ids.is_empty() { "" } else { " ids" })?;
                invalid.map_or(Ok(()), |i| write!(f, ", {i}"))
            }
            Stage::Idempotent => f.write_str("the answer of before, if there is one"),
            Stage::Handler(h) => write!(f, "handler {h}"),
            Stage::Result { results, cache } => {
                f.write_str("result")?;
                let all: Vec<&dyn Display> = results.iter().map(|x| x as &dyn Display).collect();
                commas(f, &all)?;
                cache.map_or(Ok(()), |l| write!(f, ", cache {l}"))
            }
            Stage::MiddlewareOut(all) => {
                f.write_str("middleware out")?;
                let all: Vec<&dyn Display> = all.iter().rev().map(|x| x as &dyn Display).collect();
                commas(f, &all)
            }
            Stage::Commit {
                transaction: true,
                isolation,
            } => {
                let isolation = setting(isolation, |i: &Isolation| *i);
                write!(f, "commit {isolation}")
            }
            Stage::Commit { .. } => f.write_str("release the snapshot"),
            Stage::AfterCommit => f.write_str("after commit"),
            Stage::Send => f.write_str("send"),
            Stage::AfterResponse => f.write_str("after response"),
        });
        self.line(format_args!("{number} {what}"))
    }

    pub(super) fn route_plan(&mut self, p: &RoutePlan) -> fmt::Result {
        self.line(format_args!("{} {}", p.verb, path(&p.endpoint.path)))?;
        self.below(|out| p.stages().try_for_each(|s| out.stage(&s)))?;
        self.endpoint(&p.endpoint)?;
        // Else it stands beside the inputs.
        if !p.stages().any(|s| matches!(s, Stage::Inputs { .. })) {
            p.invalid.iter().try_for_each(|i| self.line(i))?;
        }
        self.maybe("error page", p.error_page)?;
        self.list(
            "is",
            flags(&[
                (p.safe, "safe"),
                (p.transaction, "a transaction"),
                (p.idempotent, "idempotent"),
            ]),
        )?;
        let isolation = setting(&p.isolation, |i: &Isolation| *i);
        self.line(format_args!("isolation {isolation}"))
    }

    pub(super) fn socket_plan(&mut self, p: &SocketPlan) -> fmt::Result {
        self.line(format_args!("ws {}", path(&p.endpoint.path)))?;
        self.below(|out| p.stages().try_for_each(|s| out.stage(&s)))?;
        self.endpoint(&p.endpoint)?;
        self.line(format_args!("body {}", p.body))?;
        self.line(format_args!("incoming {}", p.incoming))?;
        self.line(format_args!("outgoing {}", p.outgoing))?;
        let mut ids = p.message_ids.iter();
        ids.try_for_each(|r| self.line(format_args!("message ids of {r}")))
    }

    pub(super) fn result_plan(&mut self, p: &ResultPlan) -> fmt::Result {
        self.line(&p.signature)?;
        match p.row {
            ResultRow::Empty => self.line("empty"),
            ResultRow::Html => self.line("html"),
            ResultRow::Stream(c) => self.line(format_args!("stream of {c}")),
            ResultRow::Data(c) => self.line(format_args!("data {c}")),
        }
    }

    pub(super) fn error_page_plan(&mut self, p: &ErrorPagePlan) -> fmt::Result {
        let below = by(|f| {
            f.write_str(if p.path.is_empty() { "/" } else { "" })?;
            let mut segments = p.path.iter();
            segments.try_for_each(|s| write!(f, "/{}", segment(s)))
        });
        self.line(format_args!("below {below}"))?;
        self.line(format_args!("page {}", p.page))
    }

    pub(super) fn markup_plan(&mut self, p: &MarkupPlan) -> fmt::Result {
        self.line(&p.signature)?;
        self.list("is", flags(&[(p.document, "a document")]))?;
        let scale = |s: Option<u8>| by(move |f| s.map_or(Ok(()), |s| write!(f, ", scale {s}")));
        p.pieces.iter().try_for_each(|piece| match piece {
            MarkupPiece::Constant(text) => self.line(quoted(text)),
            MarkupPiece::Content {
                operand: n,
                escape,
                scale: s,
            } => {
                let escape = match escape {
                    Escape::Text => "text",
                    Escape::Markup => "markup",
                    Escape::Raw => "raw",
                };
                let (n, s) = (operand(*n), scale(*s));
                self.line(format_args!("{n} as {escape}{s}"))
            }
            MarkupPiece::Attribute {
                name,
                kind,
                value,
                scale: s,
            } => {
                let kind = by(|f| match kind {
                    AttributeKind::Address => f.write_str("address"),
                    AttributeKind::Action(v) => write!(f, "action of {v}"),
                    AttributeKind::Flag => f.write_str("flag"),
                    AttributeKind::Class => f.write_str("class"),
                    AttributeKind::Plain => f.write_str("plain"),
                    AttributeKind::Raw => f.write_str("raw"),
                });
                let value = by(|f| match value {
                    HoleValue::Operand(n) => write!(f, "{}", operand(*n)),
                    HoleValue::Asset(file) => write!(f, "asset {}", quoted(file)),
                });
                let (name, s) = (quoted(name), scale(*s));
                self.line(format_args!("attribute {name} = {value} as {kind}{s}"))
            }
            MarkupPiece::Deferred {
                component,
                name,
                arguments,
                fallback,
            } => {
                let fallback = by(|f| {
                    fallback.map_or(Ok(()), |n| write!(f, ", or {} if it fails", operand(n)))
                });
                let arguments = by(|f| {
                    let mut all = arguments.iter().enumerate();
                    all.try_for_each(|(i, n)| {
                        write!(f, "{}{}", if i == 0 { "" } else { ", " }, operand(*n))
                    })
                });
                let name = quoted(name);
                self.line(format_args!(
                    "deferred {component} {name} ({arguments}){fallback}"
                ))
            }
        })
    }

    pub(super) fn client_plan(&mut self, p: &ClientPlan) -> fmt::Result {
        let (client, function) = (quoted(&p.client), quoted(&p.function));
        self.line(format_args!("function {function} of {client}"))?;
        self.line(&p.signature)?;
        let base = text_setting(&p.base);
        self.line(format_args!("{} {} at {base}", p.verb, path(&p.path)))?;
        for (n, s) in p.sent.iter().enumerate() {
            let to = match s.to {
                SentAs::Path => "path",
                SentAs::Query => "query",
                SentAs::Fields => "query, all of it",
                SentAs::Body => "body",
            };
            self.line(format_args!(
                "{} {}: {to} {}",
                operand(n as u32),
                quoted(&s.name),
                s.codec
            ))?;
        }
        self.maybe("auth", p.auth)?;
        self.list("headers", &p.headers)?;
        self.line(format_args!(
            "timeout {}",
            setting(&p.timeout, |n| micros(*n))
        ))?;
        self.line(format_args!("retries {}", setting(&p.retries, |n| *n)))?;
        self.list("is", flags(&[(p.idempotent, "idempotent")]))?;
        match p.answer {
            ClientAnswer::Nothing => self.line("answer is not read"),
            ClientAnswer::Value(c) => self.line(format_args!("answer {c}")),
            ClientAnswer::Stream(c) => self.line(format_args!("answer, a stream of {c}")),
        }
    }
}
