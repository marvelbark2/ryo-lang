prelude sh

# Running a program of the system (§26.14). T-OT-04 binds it.

# SFI-68: it waits for the program to end. SF-12: a `timeout` of zero or less; a
# program that a signal ended, which has no status; output past the size limit
# (SFI-142).
/// Runs the command, with `input` for it to read, and yields what it wrote and
/// its status. Look at the status: only Timeout, for a program that had to be
/// stopped, and NotFound, for one that could not be started, are thrown.
fn run(c: Sh, timeout: duration = 30s, input: bytes? = null) -> ShResult
    effects sh
    errors NotFound, Timeout
    marks waits
    native std_sh_run
