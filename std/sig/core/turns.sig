prelude turns

# Waiting, and the state of one process. T-RT-08 writes the natives and
# T-VM-03 registers them. The functions of an Atom are the application
# library's (`turns_app.sig`).

# §6.1 names it among the handles.
/// State that outlives a turn: one value of `T` in the memory of this process,
/// gone when it ends (§11.7). Each process has its own.
type Atom<T>
    kind handle
    native std_turns_atom

# SFI-68: a suspension point (§11.4, §26.5). SF-12: a negative `d`.
/// Lets time pass before the task goes on. Other tasks run meanwhile.
fn sleep(d: duration) -> void
    effects none
    errors none
    marks waits
    native std_turns_sleep
