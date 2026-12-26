//! A number for each unit, so that what is found out about units lies in
//! vectors.

use crate::calls::{Calls, Unit};
use crate::ty::{Id, TypeId};
use rustc_hash::FxHashMap;

/// The units of a program, counted from 0: each body with its lambdas behind
/// it, then the types of functions, then the decoders.
#[derive(Debug, Clone)]
pub(super) struct Units {
    all: Vec<Unit>,
    /// The number of each body. Its lambdas have the numbers after it.
    bodies: Vec<usize>,
    values: FxHashMap<TypeId, usize>,
    decoders: usize,
}

impl Units {
    pub(super) fn of(calls: &Calls<'_>) -> Units {
        let mut all = Vec::new();
        let mut bodies = Vec::with_capacity(calls.program().bodies().len());
        for (id, body) in calls.program().bodies().iter() {
            bodies.push(all.len());
            all.push(Unit::Body(id));
            all.extend(body.lambdas().ids().map(|lambda| Unit::Lambda(id, lambda)));
        }
        let mut values = FxHashMap::default();
        for ty in calls.value_types() {
            values.insert(ty, all.len());
            all.push(Unit::Values(ty));
        }
        let decoders = all.len();
        all.extend(calls.decoders().map(Unit::Decoder));
        Units {
            all,
            bodies,
            values,
            decoders,
        }
    }

    pub(super) fn len(&self) -> usize {
        self.all.len()
    }

    pub(super) fn all(&self) -> &[Unit] {
        &self.all
    }

    /// Its number. `None` for a type of which no function is a value.
    pub(super) fn number(&self, unit: Unit) -> Option<usize> {
        Some(match unit {
            Unit::Body(body) => self.bodies[body.index()],
            Unit::Lambda(body, lambda) => self.bodies[body.index()] + 1 + lambda.index(),
            Unit::Values(ty) => return self.values.get(&ty).copied(),
            Unit::Decoder(id) => self.decoders + id.index(),
        })
    }
}
