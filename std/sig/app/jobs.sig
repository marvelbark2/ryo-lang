module std.jobs

# Stored runs in a test (§29.6(3), §29.6(4)). T-TL-09 binds them. How a program
# stores one is in `jobs_app.sig`.

# SFI-68: it reads the stored runs. SFI-82: naming the job here brings none of
# its effects or errors with it. SF-12: the database fails.
/// How many runs of a job are stored and have not been done.
fn waiting(job: job) -> int
    effects none
    errors none
    marks test waits
    native std_jobs_waiting

# SFI-68: it runs their turns. SF-12: the database fails.
# SFI-182: a failed run's own error comes out of this call, and an entry cannot
# say that it may be any. T-SE-06 treats this function by its name.
/// Catches up with the test's clock: jobs, handlers of events, and what these
/// ask for in turn. The first failure ends the call and comes out of it.
fn run_all() -> void
    effects none
    errors none
    marks test waits
    native std_jobs_run_all
