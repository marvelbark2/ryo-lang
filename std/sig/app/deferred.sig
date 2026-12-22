prelude deferred

# Markup outside a response (§14.7). T-ST-04 binds it.

# SFI-68: a deferred part may query, and each is finished here. SF-12: one of
# them fails; a text past the size limit, the fault `overflow` (SFI-142).
/// Markup as text, for a mail or a file. Nothing in it is put off: a deferred
/// part is worked out on the spot, by the turn that calls this.
fn render(h: html) -> str
    effects none
    errors none
    marks waits
    native std_deferred_render
