prelude jobs_app

# Leaving work to a job (§22.1). T-JB-01 binds them. `...job` stands for the
# parameters that the job itself declares.
#
# Naming the job brings none of its effects or errors with it (§22.1(2),
# SFI-82).

# SFI-68: where no transaction is open it stores the run at once. SF-12: that
# fails.
/// Has a job do something soon, apart from this turn. Inside a transaction the
/// job hears of it only after the commit.
fn enqueue(j: job, ...job) -> void
    effects emit
    errors none
    marks waits
    native std_jobs_app_enqueue

# SFI-68: as for `enqueue`. SF-12: the run cannot be stored; a negative `delay`.
/// As `enqueue`, but the job starts no sooner than `delay` from now.
fn enqueue_in(j: job, delay: duration, ...job) -> void
    effects emit
    errors none
    marks waits
    native std_jobs_app_enqueue_in

# SFI-68: as for `enqueue`. SF-12: the run cannot be stored; a `when` that is
# past.
/// As `enqueue`, but the job starts no sooner than at `when`.
fn enqueue_at(j: job, when: time, ...job) -> void
    effects emit
    errors none
    marks waits
    native std_jobs_app_enqueue_at
