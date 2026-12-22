prelude types

# The standard types that a program could have declared itself: the records,
# enums, errors and aliases of §26.1, each as a declaration of §3.3, and the
# two types the compiler defines, Error and Fault. The compiler lays the
# definitions out, so no task binds anything of this file. The opaque types
# stand in the files of the tasks that bind them (README, section 1).

# --- Failures: §9.2, §9.3, §24.6 ---

# Data: §6.1 counts errors among its examples of data, §6.3 compares them and
# §24.3 encodes them (SFI-76).
/// Any error, whatever its declared type. Has the fields `status`, `name` and
/// `message` (§5.7).
type Error
    kind data
    builtin

# A handle by the letter of SFI-76: nothing compares, encodes, stores or keys
# a fault, and no pattern binds a whole one (§7.9, §9.4). SFI-174: §6.1 does not
# name its kind, and its two fields are text, which is data.
/// A defect met while the program runs, with the fields `name` and `message`
/// (§9.3). It is no Error, and only an arm that names it catches it (§9.4).
type Fault
    kind handle
    builtin

/// One thing wrong with an input: the path of the field, a code of §24.6 and a
/// text for people. The path is empty where it concerns no single field.
type FieldError { field: str, code: str, message: str }

/// The request makes no sense as it was sent.
error BadRequest(message: str = "") -> 400

/// The caller is not signed in. `login` is the page to send a browser to.
error Unauthorized(login: Path? = null) -> 401

/// The caller is known and may not do this.
error Forbidden(message: str = "") -> 403

/// There is no such thing, or none that the caller may know of.
error NotFound(what: str = "") -> 404

/// The path has routes, but none for this method. `allow` names the methods it
/// has.
error MethodNotAllowed(allow: [str]) -> 405

/// The change collides with what is stored. `field`, where there is one, names
/// the value that is taken, or the relation that keeps a row from being deleted
/// (§9.2).
error Conflict(field: str? = null, message: str = "") -> 409

/// The body has more bytes than the route admits.
error PayloadTooLarge(limit: int) -> 413

/// No decoder reads a body of this media type.
error UnsupportedMediaType(media: str = "") -> 415

/// The input was understood and refused. `errors` says all that is wrong.
error Invalid(errors: [FieldError]) -> 422

/// The caller has used up a rate limit, until `retry_after` has passed.
error TooManyRequests(retry_after: duration) -> 429

/// Another service failed or gave an answer that cannot be used.
error Upstream(service: str, upstream_status: int? = null, message: str = "") -> 502

/// The work cannot be done now. It may succeed after `retry_after`.
error Unavailable(retry_after: duration? = null) -> 503

/// A reader fell too far behind what is sent to it (§16.6).
error Overflow(what: str = "") -> 503

/// Something took longer than it was given.
error Timeout(what: str = "") -> 504

# --- The web: §12.12, §13.3 ---

/// A function that stands around the handlers of a route: it is given the
/// request, and a function that runs the rest and yields the response.
type Middleware = (Request, () -> Response) -> Response

/// When a browser sends a cookie along with a request from another site.
enum SameSite { strict, lax, none }

# --- Data: §18.2, §18.8, §19.7, §20.6 ---

/// One page of a query's rows. `next` is what to pass as `after` for the page
/// that follows, or `null` on the last one.
type Page<T> { items: [T], next: str? }

/// A direction of sorting: `asc` puts the least first.
enum Sort { asc, desc }

/// How far a transaction is kept apart from the others, strictest first.
enum Isolation { serializable, repeatable_read, read_committed }

# §20.6 gives two more cases to version 1.1; they are not written here.
/// A database system that `db.open` can connect to.
enum Engine { postgres }

# --- Checked literals: §26.4, §26.14 ---

# SFI-136: `end` is the position after the match. SFI-139: `groups` leaves the
# whole match out, so its first item is what `$1` stands for.
/// Where a pattern matched, and what. Positions count characters, and `end` is
/// the one after the last. A group that took no part is `null`.
type Match { text: str, start: int, end: int, groups: [str?] }

/// How a program ended, and all it wrote to its two outputs.
type ShResult { status: int, out: bytes, err: bytes }

# --- Outbound: §26.11 ---

/// The answer to an outbound request, whatever its status.
type HttpResponse { status: int, headers: map<str, str>, body: bytes }

# --- Numbers and time: §26.3, §26.5 ---

# The order of the cases is that of the runtime's own list of modes. SFI-91:
# the modes mean for negative numbers what IEEE 754 and Java give them.
/// What becomes of the digits that are cut off. `up` goes away from zero and
/// `down` toward it; the three `half` modes differ in exact halves only.
enum Rounding { half_even, half_up, half_down, up, down, ceiling, floor }

/// A day of the week. The order of the cases is the order of the days.
enum Weekday { monday, tuesday, wednesday, thursday, friday, saturday, sunday }

/// A moment as the clocks and calendars of one zone show it. `offset` is how
/// far that zone was ahead of UTC then.
type Civil { year: int, month: int, day: int, hour: int, minute: int, second: int, micro: int, weekday: Weekday, offset: duration }
