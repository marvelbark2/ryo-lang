prelude json

# Values of the type `json` (§26.7, §6.9). T-CD-01 binds them.

/// Reads a text as JSON. Throws Invalid if it is not well formed, or nested
/// deeper than §24.4 allows.
fn parse_json(text: str) -> json
    effects none
    errors Invalid
    native std_json_parse_json

# SFI-68: it waits where the value holds `html` with deferred parts, which are
# rendered in place (§24.3); which calls can wait is D-71's rule.
/// The value as JSON (§24.3). A number that JSON readers would not get right,
/// such as an infinite `float` or an `int` past 2^53, is the fault `encoding`.
fn to_json<T: encodable>(x: T) -> json
    effects none
    errors none
    marks waits
    native std_json_to_json

# The bound is `data` and not `encodable`, because §24.4 reads a `secret` and
# §6.1(3) never writes one. SFI-167: a type that §24.4 has no row for, such as
# `html`, is for the checker to refuse.
/// Reads the value as a `T` and passes over members that `T` lacks (§24.4).
/// Throws Invalid with one error for each thing that does not fit.
fn decode<T: data>(j: json, t: type<T>) -> T
    effects none
    errors Invalid
    native std_json_decode

# SF-12: a text past the size limit, the fault `overflow` (SFI-142).
/// The value written as JSON text, without white space (§24.3).
fn text(j: json) -> str
    effects none
    errors none
    native std_json_text

# SFI-124: a member that is JSON's null is a value, not the `null` of Ryo.
/// The member `key` of an object. `null` if there is none, or if the value is
/// no object.
fn get(j: json, key: str) -> json?
    effects none
    errors none
    native std_json_get

/// The element at position `index` of an array, counted from zero. `null` if
/// there is none, or if the value is no array.
fn at(j: json, index: int) -> json?
    effects none
    errors none
    native std_json_at

/// The text, if the value is a string.
fn as_str(j: json) -> str?
    effects none
    errors none
    native std_json_as_str

# SFI-168: §26.7 does not say what counts as an `int` or a `decimal`. Here and
# below it is what §24.4 reads as one, so `1.0` and `1e3` are no `int`.
/// The number, if it is written without a point or an exponent and an `int`
/// can hold it.
fn as_int(j: json) -> int?
    effects none
    errors none
    native std_json_as_int

# SFI-168: a string counts, because §24.3 writes a `decimal` as one.
/// The number, if a `decimal` can hold all its digits and it is written without
/// an exponent, as a number or as the text of a string.
fn as_decimal(j: json) -> decimal?
    effects none
    errors none
    native std_json_as_decimal

/// The truth value, if the value is `true` or `false`.
fn as_bool(j: json) -> bool?
    effects none
    errors none
    native std_json_as_bool

/// The elements, if the value is an array.
fn as_list(j: json) -> [json]?
    effects none
    errors none
    native std_json_as_list

/// The members by name, if the value is an object.
fn as_map(j: json) -> map<str, json>?
    effects none
    errors none
    native std_json_as_map
