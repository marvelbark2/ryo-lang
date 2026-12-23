//! The continuation turns of a region that run, and in what each was started.
//!
//! A continuation turn has nobody above it whose signals reach it. But a block
//! that runs again takes back whatever was started in it, and a turn that is
//! stopped stops what it has started: directly, or by way of a continuation
//! turn that may have ended since. So a turn keeps the *scopes* that it was
//! started in, which are the blocks with a mark and the continuation turns, and
//! hands them on to those that it starts, as far as somebody can still ask for
//! them. Turns that start one another without end therefore have no more scopes
//! each time.
//!
//! The alternative was that each turn keeps those that it has started: then one
//! that lasts keeps many that have ended, or has to be told of each end.

use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use super::turn::Started;
use crate::signal::node::Node;

#[derive(Default)]
pub(crate) struct Beside {
    /// How many scopes there have been.
    scopes: u64,
    /// The marks that can still be taken back.
    marks: BTreeSet<u64>,
    /// The turns that run, by number: in the order started. That is also the
    /// number of the turn's scope.
    running: BTreeMap<u64, Rc<Started>>,
    /// Each scope with each running turn that was started in it, at any depth.
    inside: BTreeSet<(u64, u64)>,
}

impl Beside {
    fn number(&mut self) -> u64 {
        self.scopes += 1;
        self.scopes
    }

    /// The scope of a new mark.
    pub(crate) fn begin_mark(&mut self) -> u64 {
        let scope = self.number();
        self.marks.insert(scope);
        scope
    }

    /// Nobody asks for the scope of the mark any more.
    pub(crate) fn end_mark(&mut self, scope: u64) {
        self.marks.remove(&scope);
    }

    /// Enters the turn `started`, which the task `by` starts.
    pub(crate) fn enter(&mut self, started: &Rc<Started>, by: &Rc<Node>) {
        let number = self.number();
        started.number.set(number);
        let mut scopes = started.node.scopes.borrow_mut();
        let mut above = Some(by);
        while let Some(node) = above {
            let of_node = node.scopes.borrow();
            let asked = of_node.iter().copied();
            scopes.extend(asked.filter(|s| self.marks.contains(s) || self.running.contains_key(s)));
            // What the first task of a turn was started in is all there is.
            above = node.over_branch();
        }
        self.inside.extend(scopes.iter().map(|&s| (s, number)));
        scopes.push(number);
        self.running.insert(number, started.clone());
    }

    /// The turn `started` runs no more.
    pub(crate) fn leave(&mut self, started: &Started) {
        let number = started.number.get();
        self.running.remove(&number);
        for &scope in started.node.scopes.borrow().iter() {
            self.inside.remove(&(scope, number));
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.running.is_empty()
    }

    /// Those that run, in the order started.
    pub(crate) fn all(&self) -> Vec<Rc<Started>> {
        self.running.values().cloned().collect()
    }

    /// Those that run and were started in `scope`, in the order started.
    pub(crate) fn started_in(&self, scope: u64) -> Vec<Rc<Started>> {
        let inside = self.inside.range((scope, 0)..=(scope, u64::MAX));
        inside
            .filter_map(|(_, number)| self.running.get(number).cloned())
            .collect()
    }
}
