prelude held

# Work for later in the turn (§26.8, §19.6). T-DR-02 binds both.
#
# §26.8 writes the block without a name; `body` is the manifest's. What a block
# throws is logged and never reaches the caller (SFI-72), and what it does is
# recorded apart from the effects of the code around it (SFI-79).

# SF-12: a call where no turn runs, as while a top-level `let` is computed.
/// Keeps the block until the commit of the turn and runs it before the response
/// is sent. If the turn fails, it never runs.
fn after_commit(body: () -> void) -> void
    effects none
    errors none
    native std_held_after_commit

# SF-12: as for `after_commit`.
/// Keeps the block until the response is out and runs it then, in a new turn
/// with its own transaction. If the turn fails, it never runs.
fn after_response(body: () -> void) -> void
    effects none
    errors none
    native std_held_after_response
