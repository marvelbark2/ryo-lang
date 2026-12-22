# The library-only forms of README section 5.1, the two sorts of type entries
# of section 6 and the marks of section 7.4, on invented names.
prelude loom

# Definitions: an alias, a record, an enum and an error, each on one line.
type Pattern = [str]
type Thread<T> { fibre: T, twist: int = 0, require twist < 9 else "too tight" }
enum Weft { plain, dyed(colour: str) }

/// The thread broke.
/// The shuttle stops at the place it had reached.
error Snag(at: int, note: str = "a \" and a }") -> 409
error Tangle -> 503

# Opaque types, one of each kind.
type Reel<T, K>
    kind handle
    native loom_reel

type Skein
    kind data
    native loom_skein

type Dye
    kind data noencode
    native loom_dye

type Shed
    kind function
    builtin

# 1. A block: an ordinary last function-typed parameter.
fn weave<T>(times: int = 3, body: () -> T) -> T
    effects none
    errors Snag
    native loom_weave

# 2. Type arguments, under lower-case names.
fn spin<T>(t: type<T>, raw: str) -> T
    effects none
    errors Tangle
    native loom_spin

fn spool<T, K>(t: type<T>, key: type<K>) -> Reel<T, K>
    effects none
    errors none
    native loom_spool

# 3. A job's own arguments.
fn queue_later(j: job, delay: duration, ...job) -> void
    effects emit
    errors none
    marks waits
    native loom_queue_later

# 4. Contexts, before a block.
fn with_extra<T>(...context, body: () -> T) -> T
    effects none
    errors none
    native loom_with_extra

# 5. Bounds.
fn total<T: number>(xs: [T]) -> T
    effects none
    errors none
    native loom_total

fn note<T: encodable>(message: str, data: T) -> void
    effects none
    errors none
    native loom_note

fn least<T: ordered>(xs: [T]) -> T?
    effects none
    errors none
    native loom_least

# 6. An updating receiver.
fn wind<T>(var r: Reel<T, T>, x: T) -> void
    effects none
    errors none
    native loom_wind

# 7. A choice of named types, after the first parameter.
fn Skein.tag(s: Skein, mark: bytes | str) -> Skein
    effects none
    errors none
    native loom_skein_tag

# Marks: a member, a test function that is a member as well, and all four.
/// The length of a skein, read as `s.length`.
fn length(s: Skein) -> int
    effects none
    errors none
    marks member
    native loom_length

fn seen(s: Skein) -> bool
    effects none
    errors none
    marks member test
    prelude

fn hum(s: Skein) -> str
    effects none
    errors none
    marks member toplevel test waits
    native loom_hum

# A component.
fn Swatch(p: Pattern) -> html
    effects none
    errors none
    native loom_swatch
