//! Execution modes and environmental needs.

use std::fmt;
use std::str::FromStr;

/// A way of executing a program (§29.8(3); plan ch. 5).
///
/// Every executing case runs in each mode it names, and each run must give
/// the case's expected observations. The order of the variants is the order
/// of the report's columns.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Mode {
    /// The LIR interpreter.
    Vm,
    /// The interpreter with shadow checks of every slot (T-VM-02).
    VmShadow,
    /// The native tier.
    Jit,
    /// An executable produced by `ryo build`.
    Built,
}

impl Mode {
    /// Every mode, in report order.
    pub const ALL: [Mode; 4] = [Mode::Vm, Mode::VmShadow, Mode::Jit, Mode::Built];

    /// The mode's name as `case.toml` and the report write it: `vm`,
    /// `vm-shadow`, `jit` or `built`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Mode::Vm => "vm",
            Mode::VmShadow => "vm-shadow",
            Mode::Jit => "jit",
            Mode::Built => "built",
        }
    }

    const fn bit(self) -> u8 {
        1 << self as u8
    }
}

impl fmt::Display for Mode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for Mode {
    type Err = String;

    /// Reads a mode name; anything but the four names is an error.
    fn from_str(s: &str) -> Result<Mode, String> {
        Mode::ALL
            .into_iter()
            .find(|m| m.name() == s)
            .ok_or_else(|| format!("unknown mode `{s}` (modes: vm, vm-shadow, jit, built)"))
    }
}

/// A set of [`Mode`]s, as a bit set.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ModeSet(u8);

impl ModeSet {
    /// No mode.
    pub const EMPTY: ModeSet = ModeSet(0);
    /// All four modes.
    pub const ALL: ModeSet = ModeSet(0b1111);

    /// The set holding `modes`.
    #[must_use]
    pub fn of(modes: &[Mode]) -> ModeSet {
        modes.iter().fold(ModeSet::EMPTY, |s, &m| s.with(m))
    }

    /// This set with `mode` added.
    #[must_use]
    pub const fn with(self, mode: Mode) -> ModeSet {
        ModeSet(self.0 | mode.bit())
    }

    /// Whether `mode` is in the set.
    #[must_use]
    pub const fn contains(self, mode: Mode) -> bool {
        self.0 & mode.bit() != 0
    }

    /// The modes in both sets.
    #[must_use]
    pub const fn intersection(self, other: ModeSet) -> ModeSet {
        ModeSet(self.0 & other.0)
    }

    /// Whether the set is empty.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The modes of the set, in report order.
    pub fn iter(self) -> impl Iterator<Item = Mode> {
        Mode::ALL.into_iter().filter(move |&m| self.contains(m))
    }
}

impl fmt::Debug for ModeSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_set().entries(self.iter()).finish()
    }
}

/// Something a case needs from its environment, beyond a driver that offers
/// its modes. Where it is not provided, a case can pass or fail by the check of
/// its program alone; what would need more is reported as "need unavailable",
/// never as passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Need {
    /// A database of the reference engine (§17.9(2)), private to the case.
    /// For a check, it turns on the §20.3 and §20.4 checks (`ryo check
    /// --db`); for an execution, the instance's `DATABASE_URL` names it.
    Database,
}

impl Need {
    /// Every need, in order.
    pub const ALL: [Need; 1] = [Need::Database];

    /// The need's name as `case.toml` writes it: `database`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Need::Database => "database",
        }
    }
}

impl fmt::Display for Need {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

impl FromStr for Need {
    type Err = String;

    /// Reads a need name; anything but the known names is an error.
    fn from_str(s: &str) -> Result<Need, String> {
        Need::ALL
            .into_iter()
            .find(|n| n.name() == s)
            .ok_or_else(|| format!("unknown need `{s}` (needs: database)"))
    }
}
