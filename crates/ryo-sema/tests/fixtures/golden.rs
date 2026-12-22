//! The printed form of the completed fixtures against the files kept here, and
//! what the checker leaves open against what `complete` fills in.

use ryo_sema::hir::fixtures::{self, Fixture};
use ryo_sema::hir::{
    Body, Child, DefKind, ExprKind, Literal, Node, PatKind, Program, Slots, TemplatePart, Text,
    WalkEvent,
};
use std::collections::BTreeMap;
use std::path::PathBuf;

/// Set it to write the files anew.
const UPDATE: &str = "RYO_UPDATE_GOLDEN";

fn compare(fixture: &Fixture) {
    let mut path = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    path.extend(["tests", "fixtures", &format!("{}.hir", fixture.name)]);
    let printed = fixture.program.print().to_string();
    if std::env::var_os(UPDATE).is_some() {
        std::fs::write(&path, &printed).unwrap();
    }
    let kept = std::fs::read_to_string(&path).unwrap_or_default();
    let changed = printed
        .lines()
        .zip(kept.lines())
        .position(|(new, old)| new != old);
    if let Some(n) = changed {
        let (new, old) = (
            printed.lines().nth(n).unwrap(),
            kept.lines().nth(n).unwrap(),
        );
        let name = fixture.name;
        panic!(
            "{name}, line {}: `{new}`, not `{old}`; {UPDATE}=1 writes the file",
            n + 1
        );
    }
    assert_eq!(
        printed.lines().count(),
        kept.lines().count(),
        "{}",
        fixture.name
    );
}

#[test]
fn the_completed_programs_print_as_kept() {
    for fixture in fixtures::all() {
        compare(&fixtures::complete(fixture));
    }
}

/// What later tasks fill, apart from the slots of bodies: for each kind, how
/// many are empty and how many are filled.
#[derive(Default)]
struct Later(BTreeMap<&'static str, [usize; 2]>);

impl Later {
    fn see(&mut self, what: &'static str, filled: bool) {
        self.0.entry(what).or_default()[usize::from(filled)] += 1;
    }

    fn literal(&mut self, literal: &Literal) {
        self.see("literal", literal.value.is_some());
    }

    fn text(&mut self, text: &Text) {
        self.see("text", text.value.is_some());
    }

    fn body(&mut self, body: &Body) {
        for event in body.walk() {
            match event {
                WalkEvent::Enter(Node::Expr(id)) => match &body.expr(id).kind {
                    ExprKind::Literal(literal) => self.literal(literal),
                    ExprKind::Template(template) => {
                        for part in &template.parts {
                            if let TemplatePart::Text(text) = part {
                                self.text(text);
                            }
                        }
                    }
                    ExprKind::Element(element) => self.children(&element.children),
                    ExprKind::Fragment(children) => self.children(children),
                    _ => {}
                },
                WalkEvent::Enter(Node::Pat(id)) => match &body.pat(id).kind {
                    PatKind::Literal(literal) => self.literal(&literal.literal),
                    PatKind::Range { low, high, .. } => {
                        self.literal(&low.literal);
                        self.literal(&high.literal);
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }

    fn children(&mut self, children: &[Child]) {
        for child in children {
            if let Child::Text(text) | Child::Raw(text) | Child::Comment(text) = child {
                self.text(text);
            }
        }
    }

    fn program(program: &Program) -> Later {
        let mut later = Later::default();
        for (_, def) in program.defs().iter() {
            match &def.kind {
                DefKind::Let(decl) => later.see("order of a let", decl.order.is_some()),
                DefKind::Route(route) => {
                    for param in &route.params {
                        later.see("origin in a route", param.origin.is_some());
                    }
                }
                DefKind::ClientFn(client) => {
                    for origin in &client.origins {
                        later.see("origin in a client", origin.is_some());
                    }
                    later.see("errors of a client", client.errors.is_some());
                    later.see("effects of a client", client.effects.is_some());
                }
                _ => {}
            }
        }
        for (_, body) in program.bodies().iter() {
            later.body(body);
        }
        later
    }
}

/// The checker's program has nothing filled that a later task computes, and no
/// node that one inserts; the completed program has all of it.
#[test]
fn the_programs_are_as_the_checker_leaves_them() {
    let mut kinds = BTreeMap::new();
    // What the search in the printed form looks for, and whether it is ever
    // printed so.
    let mut found = BTreeMap::new();
    for fixture in fixtures::all() {
        fixture.program.verify().unwrap();
        let later = Later::program(&fixture.program).0;
        for (what, [_, filled]) in &later {
            assert_eq!(*filled, 0, "{}: {what}", fixture.name);
        }
        let mut slots = 0;
        for (_, body) in fixture.program.bodies().iter() {
            let lambdas = body.lambdas().iter().map(|(_, lambda)| &lambda.slots);
            for slot in [&body.slots].into_iter().chain(lambdas) {
                assert_eq!(*slot, Slots::default());
                slots += 1;
            }
        }
        assert!(slots > 0);
        let printed = fixture.program.print().to_string();
        // A node's line begins with its number, and that of a slot with
        // the word `slot`.
        let inserted = ["ResultConversion ", "Link ", "errors:", "effects:"];
        let of = |printed: &str, what: &str| {
            let mut lines = printed.lines().filter_map(|line| line.split_once(' '));
            lines.any(|(_, rest)| rest.starts_with(what))
        };
        for what in inserted {
            assert!(!of(&printed, what), "{}: {what}", fixture.name);
        }

        let complete = fixtures::complete(fixture);
        let printed = complete.program.print().to_string();
        for what in inserted {
            found.entry(what).or_insert(false);
            if of(&printed, what) {
                found.insert(what, true);
            }
        }
        complete.program.verify().unwrap();
        for (what, [empty, filled]) in Later::program(&complete.program).0 {
            assert_eq!(empty, 0, "{}: {what}", complete.name);
            assert_eq!(filled, later[what][0], "{}: {what}", complete.name);
            *kinds.entry(what).or_insert(0) += filled;
        }
        for (_, body) in complete.program.bodies().iter() {
            assert!(body.slots.is_complete());
            assert!(
                body.lambdas()
                    .iter()
                    .all(|(_, lambda)| lambda.slots.is_complete())
            );
        }
    }
    let kinds: Vec<_> = kinds.into_iter().filter(|(_, n)| *n > 0).collect();
    assert_eq!(kinds.len(), 7, "{kinds:?}");
    assert!(found.values().all(|&found| found), "{found:?}");
}
