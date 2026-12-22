prelude cron_types

# Schedules (§22.5). T-JB-03 binds the type.

# A handle: it is only given to the option `every` of a job (SFI-76). Native: it
# is written as a literal and has no fields.
/// The minutes at which a job runs, written `cron"…"` with five fields.
type Cron
    kind handle
    native std_cron_types_cron
