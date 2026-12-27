//! What a unit does, as three sets of effects and a bit, and what of it counts
//! for a unit that leaves it for later.

use super::Part;
use crate::calls::Place;
use crate::hir::Slots;
use ryo_sig::Effects;

/// The effects by when they happen, and whether an `sql` literal can run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(super) struct Marks {
    pub(super) effects: Effects,
    pub(super) after_commit: Effects,
    pub(super) after_response: Effects,
    pub(super) runs_sql: bool,
}

impl Marks {
    pub(super) const fn of(effects: Effects) -> Marks {
        Marks {
            effects,
            after_commit: Effects::NONE,
            after_response: Effects::NONE,
            runs_sql: false,
        }
    }

    /// Those of a body or a lambda. A slot that is not computed has `unknown`.
    pub(super) fn of_slots(slots: &Slots, unknown: Effects) -> Marks {
        Marks {
            effects: slots.effects.unwrap_or(unknown),
            after_commit: slots.after_commit.unwrap_or(unknown),
            after_response: slots.after_response.unwrap_or(unknown),
            runs_sql: slots.runs_sql.unwrap_or(true),
        }
    }

    pub(super) const fn union(self, other: Marks) -> Marks {
        Marks {
            effects: self.effects.union(other.effects),
            after_commit: self.after_commit.union(other.after_commit),
            after_response: self.after_response.union(other.after_response),
            runs_sql: self.runs_sql || other.runs_sql,
        }
    }

    /// The effects of all three sets.
    pub(super) const fn all(self) -> Effects {
        self.effects
            .union(self.after_commit)
            .union(self.after_response)
    }
}

/// When something runs, seen from the unit that has it run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum When {
    Now,
    AfterCommit,
    AfterResponse,
}

impl When {
    /// When a function runs that is given there. `None` for one that has a turn
    /// of its own: what it does is no part of what the unit does.
    pub(super) const fn of(place: Place) -> Option<When> {
        Some(match place {
            Place::Page => return None,
            Place::AfterCommit => When::AfterCommit,
            Place::AfterResponse => When::AfterResponse,
            Place::Library
            | Place::Sudo
            | Place::Handed
            | Place::Kept
            | Place::Message
            | Place::Producer
            | Place::Statement
            | Place::Branch => When::Now,
        })
    }

    /// Which part of the user's answer a part of the answer of what it uses
    /// goes to. What a block for the commit leaves for the commit is of the
    /// same kind as the block. Once the response is sent nothing is told apart
    /// any more, since no rule asks when exactly such work is done (§12.9(3)).
    pub(super) const fn part(self, of: Part) -> Part {
        match (self, of) {
            (When::Now, of) => of,
            (When::AfterCommit, Part::Effects | Part::AfterCommit) => Part::AfterCommit,
            (When::AfterCommit, Part::AfterResponse) | (When::AfterResponse, _) => {
                Part::AfterResponse
            }
        }
    }

    /// The marks of what is used, as they count for the user.
    pub(super) const fn marks(self, used: Marks) -> Marks {
        let mut marks = Marks::of(Effects::NONE);
        marks.runs_sql = used.runs_sql;
        let sets = [
            (Part::Effects, used.effects),
            (Part::AfterCommit, used.after_commit),
            (Part::AfterResponse, used.after_response),
        ];
        let mut n = 0;
        while n < sets.len() {
            let (part, set) = sets[n];
            let to = match self.part(part) {
                Part::Effects => &mut marks.effects,
                Part::AfterCommit => &mut marks.after_commit,
                Part::AfterResponse => &mut marks.after_response,
            };
            *to = to.union(set);
            n += 1;
        }
        marks
    }
}
