module std.random

# Random values (§26.3). Each call has the effect `time`, which §10.2 gives to
# the random source: another run of a transaction draws other values.
# T-SL-03 binds `int` and `float`, T-SL-04 `bytes` and `token`.

# SF-12: a `lo` greater than `hi`; the system's source of random bytes fails.
/// A whole number from `lo` to `hi`, both included, each as likely as the
/// others.
fn int(lo: int, hi: int) -> int
    effects time
    errors none
    native std_random_int

# SF-12: the system's source of random bytes fails.
/// A number that is at least zero and less than one.
fn float() -> float
    effects time
    errors none
    native std_random_float

# SF-12: a negative `n`, or one past the size limit (SFI-142); the source
# fails.
/// `n` bytes that nobody can predict, fit for keys.
fn bytes(n: int) -> bytes
    effects time
    errors none
    native std_random_bytes

# SF-12: a negative `bytes`, or one past the size limit (SFI-142); the source
# fails.
/// `bytes` random bytes as text that may stand in a URL, fit for a link or a
/// key that must not be guessed.
fn token(bytes: int = 32) -> str
    effects time
    errors none
    native std_random_token
