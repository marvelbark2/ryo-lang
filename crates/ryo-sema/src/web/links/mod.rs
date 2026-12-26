//! The paths and the addresses in a program (§13.5).
//!
//! [`check`](check()) puts an [`ExprKind::Link`] around each literal of the type
//! `Path`, which says where it leads: to a route or to an asset. One that leads
//! nowhere is refused. So who renames a route hears of every link to it. A
//! literal of the type `Url` gets no node; of it only the beginning is checked.
//!
//! What is wrong with the text of a path by itself, §13.5(2), is not told here
//! but where literals are read (T-SE-08), and such a literal is passed over.
//!
//! # How a path is looked up
//!
//! The path ends before the first `?` of the text. What follows plays no part
//! (§13.5(3)). Between two `/` stands a segment, which is a text or one hole.
//! Nothing is decoded and capitals count, as in the paths of routes (SFI-379).
//! Then the first of these holds:
//!
//! 1. A path with a segment `.` or `..` leads nowhere.
//! 2. A path below `/assets/` without a hole leads to the file with that name,
//!    if there is one, and also if a route would fit (SFI-389).
//! 3. A path that [`Routes::led`] finds a route for leads there. Verbs and hosts
//!    are left aside (SFI-602), and a hole may face a rest (SFI-390).
//! 4. Any other path leads nowhere.
//!
//! The type of a hole is not compared with that of the parameter that it
//! faces: §13.5(3) asks for the place alone, and types take no part when a
//! request finds its route (§12.2(10)).
//!
//! # Interim readings
//!
//! The specification is silent or unclear in some places. Until it says more,
//! these readings hold:
//!
//! - A raw string is a path literal or an address like any other string.
//! - A path with `.` or `..` leads nowhere even if a parameter faces it, since
//!   no request for it finds a route (§12.2(5)).
//! - The scheme of an address is written in small letters and as a whole
//!   before the first hole. Its host is not empty, and has no hole in it or
//!   right behind it. Behind `mailto:` and `tel:` there is something, and a
//!   hole may stand anywhere in it.
//!
//! What else `Url.parse` would refuse is left to a later pass.
//!
//! # How
//!
//! As in [`results`](super::results), each body is read first and changed
//! afterwards, once and only if there is a link in it. A second run finds the
//! nodes and passes them over; a link without a node is reported again.
//!
//! A path is looked up in the tree of [`Routes`]. The route that was meant is
//! looked for among all of them, so the first hundred reports do that and no
//! others: whoever has that many has renamed a group.
//!
//! Not chosen:
//!
//! - To let the checker of bodies find the route. It would need all headers,
//!   with their groups, before the first body.
//! - To put the node in place of the literal. The holes stand in the literal,
//!   and whoever builds the value needs them.
//! - To mark a dead link with a node, so that a second run is silent. What reads
//!   the nodes would then have a third target that is none.
//! - To compare a link with the text of each route, which costs links times
//!   routes.

mod address;
mod nearest;
mod report;
mod text;

use super::results::around::{self, Around};
use super::routes::Routes;
use crate::calls::acts::is_library_type;
use crate::hir::{
    Body, BodyId, BodyOwner, DefKind, ExprId, ExprKind, LinkTarget, Node, Program, TemplateKind,
    WalkEvent,
};
use crate::ty::Types;
use report::Dead;
use rustc_hash::FxHashSet;
use ryo_base::{Diagnostic, Span};
use text::Written;

/// How many reports look for the route that was meant.
const LOOKS: usize = 100;

/// Finds out where each path in a program leads, and reports those that lead
/// nowhere and the addresses that are none.
///
/// It runs on the finished program, behind
/// [`results::convert`](super::results::convert) and before any slot is
/// filled. `routes` are those that [`routes::check`](super::routes::check()) made
/// of this program. A program that [`Program::verify`] accepts is accepted
/// afterwards as well, whether or not something is reported.
///
/// `knows_all_routes` is `false` if a declaration that is a route, or holds one,
/// could not be read. A path that leads nowhere may lead there, so nothing is
/// said of it.
///
/// `is_asset` says whether the directory of the assets has a file, which is
/// given by its path below it. It gets any text that somebody wrote behind
/// `/assets/`, one with an empty segment too, so it has to look the name up
/// among those of the files and not to open what it names.
///
/// The reports come in the order of the bodies, and for one body in that of the
/// source. A place in a function is reported once, however many instances it
/// has.
pub fn check(
    program: &mut Program,
    routes: &Routes,
    knows_all_routes: bool,
    is_asset: &dyn Fn(&str) -> bool,
) -> Vec<Diagnostic> {
    let mut pass = Pass {
        program,
        routes,
        knows_all_routes,
        is_asset,
        said: FxHashSet::default(),
        looks: LOOKS,
        reports: Vec::new(),
    };
    let mut all: Vec<(BodyId, Vec<(ExprId, LinkTarget)>)> = Vec::new();
    for (id, body) in pass.program.bodies().iter() {
        let links = pass.body(body);
        if !links.is_empty() {
            all.push((id, links));
        }
    }
    let reports = pass.reports;
    for (id, links) in all {
        program
            .edit(id, |edit, _: &mut Types| {
                let nodes = links.into_iter().map(|(literal, target)| Around {
                    expr: literal,
                    ty: edit.body().expr(literal).ty,
                    kind: ExprKind::Link { literal, target },
                });
                let nodes = nodes.collect();
                around::put(edit, nodes);
            })
            .expect("each literal is where it was, inside of its link");
    }
    reports
}

struct Pass<'p> {
    program: &'p Program,
    routes: &'p Routes,
    knows_all_routes: bool,
    is_asset: &'p dyn Fn(&str) -> bool,
    /// Where something was said about a path, and where about an address.
    said: FxHashSet<(bool, Span)>,
    /// How many more reports look for the route that was meant.
    looks: usize,
    reports: Vec<Diagnostic>,
}

impl Pass<'_> {
    /// The links of a body that lead somewhere. The others are reported.
    fn body(&mut self, body: &Body) -> Vec<(ExprId, LinkTarget)> {
        let mut links = Vec::new();
        let mut wrong: Vec<(Span, ExprId)> = Vec::new();
        // What the last link that was met stands around.
        let mut known = None;
        for event in body.walk() {
            let WalkEvent::Enter(Node::Expr(id)) = event else {
                continue;
            };
            if let ExprKind::Link { literal, .. } = body.expr(id).kind {
                known = Some(literal);
                continue;
            }
            if known == Some(id) {
                continue;
            }
            match self.read(body, id) {
                Some(Read::Path(written)) => match self.follow(&written) {
                    Leads::To(target) => links.push((id, target)),
                    Leads::Nowhere => wrong.push((body.expr(id).span, id)),
                    Leads::Unread => {}
                },
                Some(Read::Address(written)) if address::fault(&written).is_some() => {
                    wrong.push((body.expr(id).span, id));
                }
                Some(Read::Address(_)) | None => {}
            }
        }
        wrong.sort_unstable();
        for (at, id) in wrong {
            self.report(body, at, id);
        }
        links
    }

    /// The text of a path or an address, if that is what the expression is.
    fn read<'b>(&self, body: &'b Body, id: ExprId) -> Option<Read<'b>> {
        let expr = body.expr(id);
        let is_path = match &expr.kind {
            ExprKind::Literal(_) | ExprKind::Template(_) => {
                match is_library_type(self.program, expr.ty, "Path") {
                    true => true,
                    false if is_library_type(self.program, expr.ty, "Url") => false,
                    false => return None,
                }
            }
            _ => return None,
        };
        let written = match &expr.kind {
            ExprKind::Literal(literal) => Written::of_literal(literal)?,
            ExprKind::Template(template) if template.kind == TemplateKind::Str => {
                Written::of_parts(&template.parts)
            }
            _ => return None,
        };
        Some(match is_path {
            true => Read::Path(written),
            false => Read::Address(written),
        })
    }

    fn follow(&self, written: &Written<'_>) -> Leads {
        let Some(path) = written.path() else {
            return Leads::Unread;
        };
        if path.has_dots() {
            return Leads::Nowhere;
        }
        if let Some(file) = path.below_assets()
            && (self.is_asset)(file)
        {
            return Leads::To(LinkTarget::Asset(file.into()));
        }
        let led = self.routes.led(&path.pieces);
        led.map_or(Leads::Nowhere, |led| {
            Leads::To(LinkTarget::Route(led.route))
        })
    }

    fn report(&mut self, body: &Body, at: Span, id: ExprId) {
        match self.read(body, id) {
            Some(Read::Address(written)) => {
                let Some(fault) = address::fault(&written) else {
                    return;
                };
                if self.said.insert((false, at)) {
                    self.reports.push(report::address(at, &written, fault));
                }
            }
            Some(Read::Path(written)) => {
                let Some(path) = written.path().filter(|_| self.knows_all_routes) else {
                    return;
                };
                if !self.said.insert((true, at)) {
                    return;
                }
                let near = (self.looks > 0).then(|| {
                    self.looks -= 1;
                    nearest::nearest(self.routes, &path.pieces)
                });
                let dead = Dead {
                    at,
                    written: &written,
                    pieces: &path.pieces,
                    file: path.below_assets().filter(|_| !path.has_dots()),
                    in_test: self.is_test(body),
                    has_routes: !self.routes.all().is_empty(),
                    near: near.flatten(),
                };
                self.reports.push(report::nowhere(self.program, &dead));
            }
            None => {}
        }
    }

    fn is_test(&self, body: &Body) -> bool {
        let BodyOwner::Def(def) = body.owner else {
            return false;
        };
        matches!(self.program.def(def).kind, DefKind::Test(_))
    }
}

/// Where a path leads.
enum Leads {
    To(LinkTarget),
    Nowhere,
    /// It is not well formed, which T-SE-08 reports.
    Unread,
}

/// What a literal is, with its text.
enum Read<'b> {
    Path(Written<'b>),
    Address(Written<'b>),
}
