prelude sh_types

# Commands (§26.14). T-OT-04 binds the type.

# A handle: it is run, and nothing compares, encodes, stores or keys it
# (SFI-76).
/// A program and its arguments, written `sh"…"`. No shell reads it.
type Sh
    kind handle
    native std_sh_types_sh
