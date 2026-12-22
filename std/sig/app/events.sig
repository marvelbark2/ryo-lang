prelude events

# Events: making known what has happened (§22.4). T-JB-02 binds it.

# SFI-68: where no transaction is open it stores the event at once. SF-12: that
# fails. That the argument names a declared type or enum is T-JB-02's check
# (SFI-79).
/// Makes an event known. Every `on` for its type gets it later, each in a job
/// of its own, and the caller learns nothing of how they fare. Inside a
/// transaction it counts only if that commits.
fn emit<T: encodable>(e: T) -> void
    effects emit
    errors none
    marks waits
    native std_events_emit
