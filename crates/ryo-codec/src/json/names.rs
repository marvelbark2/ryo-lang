//! The names that an object has given so far, to find one that comes again.
//!
//! They come from outside, so whoever sends them can choose them to collide in
//! any table whose hash is known, and a comparison of each with each would be
//! theirs to pay for with a few kilobytes. An object is mostly written by a
//! program that sorts its keys, or has few: names that come in ascending order
//! go to the end of a list, and only the others into a tree.

use std::borrow::Cow;
use std::collections::BTreeMap;

/// What is known of a name.
pub(super) enum Seen {
    /// It was not given before.
    New,
    /// It was given once, at this place.
    Twice(u32),
    /// It was given more often, and was told of then.
    Again,
}

struct First {
    place: u32,
    twice: bool,
}

/// The names of one object.
#[derive(Default)]
pub(super) struct Names<'t> {
    ascending: Vec<(Cow<'t, str>, First)>,
    others: BTreeMap<Cow<'t, str>, First>,
}

impl<'t> Names<'t> {
    /// Notes that the member at `place` has this name.
    #[expect(
        clippy::ptr_arg,
        reason = "a borrowed name is kept without an allocation"
    )]
    pub(super) fn add(&mut self, name: &Cow<'t, str>, place: u32) -> Seen {
        let first = First {
            place,
            twice: false,
        };
        let above = self.ascending.last().is_none_or(|(last, _)| last < name);
        let found = match above {
            true => None,
            false => {
                let found = self.ascending.binary_search_by(|(n, _)| n.cmp(name));
                found.ok().map(|i| &mut self.ascending[i].1)
            }
        };
        let found = match found {
            Some(first) => Some(first),
            None if self.others.is_empty() => None,
            None => self.others.get_mut(name),
        };
        if let Some(first) = found {
            return match std::mem::replace(&mut first.twice, true) {
                false => Seen::Twice(first.place),
                true => Seen::Again,
            };
        }
        if above {
            self.ascending.push((name.clone(), first));
        } else {
            self.others.insert(name.clone(), first);
        }
        Seen::New
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_found_again_whatever_the_order() {
        let mut names = Names::default();
        let given = ["b", "d", "a", "c", "d", "e", "a", "a", "b", "f", "c"];
        let seen: Vec<_> = (0..)
            .zip(given)
            .map(
                |(place, name)| match names.add(&Cow::Borrowed(name), place) {
                    Seen::New => None,
                    Seen::Twice(first) => Some(Some(first)),
                    Seen::Again => Some(None),
                },
            )
            .collect();
        let mut told = [None; 11];
        told[4] = Some(Some(1));
        told[6] = Some(Some(2));
        told[7] = Some(None);
        told[8] = Some(Some(0));
        told[10] = Some(Some(3));
        assert_eq!(seen, told);
    }
}
