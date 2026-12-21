//! The model of the manifest. It holds the effects of §10.2 today; the
//! entries that carry them follow with the parser (T-SL-01).

use std::fmt;

/// One effect of the closed set of §10.2.
///
/// The variants are declared in the order §10.2 lists the effects; that order
/// is the order of [`Effect::ALL`], of [`Effects::iter`] and of an `effects`
/// line in a manifest file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Effect {
    /// `db.read`
    DbRead,
    /// `db.write`
    DbWrite,
    /// `emit`
    Emit,
    /// `publish`
    Publish,
    /// `net.read`
    NetRead,
    /// `net.idem`
    NetIdem,
    /// `net.write`
    NetWrite,
    /// `state.read`
    StateRead,
    /// `state.write`
    StateWrite,
    /// `time`
    Time,
    /// `fs.read`
    FsRead,
    /// `fs.write`
    FsWrite,
    /// `sh`
    Sh,
    /// `env`
    Env,
}

impl Effect {
    /// Every effect, in the order of §10.2.
    pub const ALL: [Effect; 14] = [
        Effect::DbRead,
        Effect::DbWrite,
        Effect::Emit,
        Effect::Publish,
        Effect::NetRead,
        Effect::NetIdem,
        Effect::NetWrite,
        Effect::StateRead,
        Effect::StateWrite,
        Effect::Time,
        Effect::FsRead,
        Effect::FsWrite,
        Effect::Sh,
        Effect::Env,
    ];

    /// The effect's name as §10.2 writes it, such as `db.read`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Effect::DbRead => "db.read",
            Effect::DbWrite => "db.write",
            Effect::Emit => "emit",
            Effect::Publish => "publish",
            Effect::NetRead => "net.read",
            Effect::NetIdem => "net.idem",
            Effect::NetWrite => "net.write",
            Effect::StateRead => "state.read",
            Effect::StateWrite => "state.write",
            Effect::Time => "time",
            Effect::FsRead => "fs.read",
            Effect::FsWrite => "fs.write",
            Effect::Sh => "sh",
            Effect::Env => "env",
        }
    }

    /// The effect named `name`, or `None` if §10.2 has no such effect.
    #[must_use]
    pub fn from_name(name: &str) -> Option<Effect> {
        Effect::ALL.into_iter().find(|e| e.name() == name)
    }

    const fn bit(self) -> u16 {
        1 << (self as u16)
    }
}

impl fmt::Display for Effect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// A set of [`Effect`]s, held in two bytes.
///
/// It displays as an `effects` line writes it: `none`, or the names in the
/// order of §10.2 separated by `", "`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Effects(u16);

impl Effects {
    /// The empty set.
    pub const NONE: Effects = Effects(0);

    /// Whether the set holds `effect`.
    #[must_use]
    pub const fn contains(self, effect: Effect) -> bool {
        self.0 & effect.bit() != 0
    }

    /// The set with `effect` added.
    #[must_use]
    pub const fn with(self, effect: Effect) -> Effects {
        Effects(self.0 | effect.bit())
    }

    /// The union of two sets.
    #[must_use]
    pub const fn union(self, other: Effects) -> Effects {
        Effects(self.0 | other.0)
    }

    /// Whether the set is empty.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// How many effects the set holds.
    #[must_use]
    pub const fn len(self) -> usize {
        self.0.count_ones() as usize
    }

    /// The effects of the set, in the order of §10.2.
    pub fn iter(self) -> impl Iterator<Item = Effect> + Clone {
        Effect::ALL.into_iter().filter(move |e| self.contains(*e))
    }
}

impl FromIterator<Effect> for Effects {
    fn from_iter<I: IntoIterator<Item = Effect>>(iter: I) -> Effects {
        iter.into_iter().fold(Effects::NONE, Effects::with)
    }
}

impl fmt::Debug for Effects {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.iter()).finish()
    }
}

impl fmt::Display for Effects {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.is_empty() {
            return f.write_str("none");
        }
        for (i, e) in self.iter().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            f.write_str(e.name())?;
        }
        Ok(())
    }
}
