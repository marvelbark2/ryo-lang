prelude tx

# Transactions and further tries (§26.8, §19). T-DR-01 binds them.
#
# §26.8 writes the block without a name; `body` is the manifest's.

# SFI-68: it sends statements of its own. SF-12: the database is lost, beyond
# the error below, which §19.3(5) gives after the last run.
/// Keeps all that the block does to the database, or nothing if it fails, and
/// gives back its value. It may run several times; Unavailable says that none
/// got through. In a transaction it is a savepoint. An `isolation` other than
/// that of the open transaction is refused by the compiler where it can tell,
/// and is the fault `internal` where it cannot (§19.2).
fn transaction<T>(isolation: Isolation = .serializable, body: () -> T) -> T
    effects none
    errors Unavailable
    marks waits
    native std_tx_transaction

# SFI-68: it waits between tries. SF-12: a negative `times` or `backoff`.
# SFI-72: the last error is the block's own, so the call has it from there.
/// Gives a block more chances, up to `times` after the first, as long as it
/// ends with Timeout, Upstream or Unavailable. The pause is `backoff` at first
/// and twice as long each time. Where a transaction is open, what a failed run
/// wrote is undone before the next (§19.5).
fn retry<T>(times: int = 3, backoff: duration = 200ms, body: () -> T) -> T
    effects none
    errors none
    marks waits
    native std_tx_retry
