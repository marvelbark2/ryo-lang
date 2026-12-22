prelude turns_app

# State in the memory of one process (§11.7). T-RT-08 writes the natives and
# T-VM-03 registers them. The type is in `core/turns.sig`.

/// A value that turns can share without a query, for a `let` at the top of a
/// file. It is `initial` after every start, and each instance has its own.
fn atom<T: data>(initial: T) -> Atom<T>
    effects none
    errors none
    marks toplevel
    native std_turns_app_atom

/// What the atom holds at this moment.
fn get<T>(a: Atom<T>) -> T
    effects state.read
    errors none
    native std_turns_app_get

# SFI-61: it yields nothing.
/// Gives the atom another value. If the new one depends on the old, use
/// `update`: between a `get` and a `set` another turn may come first.
fn set<T>(a: Atom<T>, v: T) -> void
    effects state.write
    errors none
    native std_turns_app_set

# That `f` has no effects is T-SE-07's check (SFI-79). What it throws is added
# at the call (SFI-72).
/// Works out the atom's next value from its present one, with no other change
/// in between, and yields the outcome. `f` may have to run more than once.
fn update<T>(a: Atom<T>, f: (T) -> T) -> T
    effects state.write
    errors none
    native std_turns_app_update
