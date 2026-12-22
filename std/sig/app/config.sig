prelude config

# Settings from the environment (§25.3). T-TL-06 binds it.

# `T` is what the place expects, not what `default` has. T-SE-04 takes it from
# there, before SFI-80 would, and refuses a type that §25.3(1) does not list and
# a `null` that is written out. Where a call may stand is a pass of T-TL-06
# (SFI-79); that is more than the top of a file, so there is no `toplevel`.
/// A setting of the machine that runs the program, read as the type that is
/// wanted here. `default` stands in for one that is missing. A program does not
/// start while a setting without a default is missing, or while any cannot be
/// read as its type; it says at once which ones, and never fails here later.
fn env<T>(name: str, default: T? = null) -> T
    effects env
    errors none
    native std_config_env
