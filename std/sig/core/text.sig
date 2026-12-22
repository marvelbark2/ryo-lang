prelude text

# Text and patterns (§26.4). T-SL-04 binds them over the runtime's functions,
# with the pattern type. Lengths and positions count characters, that is
# Unicode scalar values, from zero (§6.7).
#
# A result past the size limit is the fault `overflow` in every function here
# (SF-12, SFI-142). The comments name it where a text can grow.

# A handle: nothing compares, encodes, stores or keys a pattern; it is written
# as a literal and given to a function (§6.7(4), SFI-76). Native: the value is
# a compiled pattern of the image, and a record would offer its source text as
# a field that §26 does not have.
/// A pattern in the syntax of RE2, written `re"…"` and checked when the
/// program is compiled.
type Regex
    kind handle
    native std_text_regex

/// The number of characters.
fn len(s: str) -> int
    effects none
    errors none
    native std_text_len

/// Whether the text has no character.
fn is_empty(s: str) -> bool
    effects none
    errors none
    native std_text_is_empty

/// The text without the white space at both ends.
fn trim(s: str) -> str
    effects none
    errors none
    native std_text_trim

/// The text without the white space before its first other character.
fn trim_start(s: str) -> str
    effects none
    errors none
    native std_text_trim_start

/// The text without the white space after its last other character.
fn trim_end(s: str) -> str
    effects none
    errors none
    native std_text_trim_end

# SF-12: a result past the size limit, the fault `overflow` (SFI-142).
/// The text in lower case, by Unicode's mapping and no language's own.
fn lower(s: str) -> str
    effects none
    errors none
    native std_text_lower

# SF-12: a result past the size limit, the fault `overflow` (SFI-142).
/// The text in upper case, by Unicode's mapping and no language's own. It can
/// be longer than `s`.
fn upper(s: str) -> str
    effects none
    errors none
    native std_text_upper

# SFI-150: an empty `t` is found at position 0, here and in the three below.
/// Whether `t` occurs in the text. An empty `t` always does.
fn contains(s: str, t: str) -> bool
    effects none
    errors none
    native std_text_contains

/// Whether the text begins with `t`.
fn starts_with(s: str, t: str) -> bool
    effects none
    errors none
    native std_text_starts_with

/// Whether the text ends with `t`.
fn ends_with(s: str, t: str) -> bool
    effects none
    errors none
    native std_text_ends_with

# SFI-149: the first occurrence.
/// The position at which `t` first occurs, or `null` if it does not.
fn index_of(s: str, t: str) -> int?
    effects none
    errors none
    native std_text_index_of

# SF-12: a negative `n`; the fault `index` for now (SFI-132).
/// The first `n` characters, or the whole text if it has fewer.
fn take(s: str, n: int) -> str
    effects none
    errors none
    native std_text_take

# SF-12: a negative `n`; the fault `index` for now (SFI-132).
/// What is left without the first `n` characters; empty if there are fewer.
fn skip(s: str, n: int) -> str
    effects none
    errors none
    native std_text_skip

# SF-12: a negative position, or a `to` before `from`; the fault `index` for
# now, on the positions as given (SFI-132). SFI-136: `to` is outside.
/// The characters from position `from` up to `to`, without the one at `to`.
/// Positions past the end count as the end.
fn slice(s: str, from: int, to: int) -> str
    effects none
    errors none
    native std_text_slice

# SF-12: an empty `sep`; the fault `refinement` for now (SFI-134). SFI-151:
# empty parts are kept.
/// The parts between the occurrences of `sep`, empty ones included: one more
/// than there are occurrences.
fn split(s: str, sep: str) -> [str]
    effects none
    errors none
    native std_text_split

# SFI-137: what ends a line.
/// The lines without their ends, which are `\n` or `\r\n`. An end at the very
/// end of the text begins no further line.
fn lines(s: str) -> [str]
    effects none
    errors none
    native std_text_lines

/// The characters, each a text of its own.
fn chars(s: str) -> [str]
    effects none
    errors none
    native std_text_chars

# SF-12: an empty `from`, the fault `refinement` for now (SFI-134); a result
# past the size limit, the fault `overflow` (SFI-142). SFI-149: every
# occurrence.
/// The text with `to` in place of every `from`, from left to right.
fn replace(s: str, from: str, to: str) -> str
    effects none
    errors none
    native std_text_replace

# SF-12: a negative `n`, the fault `refinement` for now (SFI-133); a result
# past the size limit, the fault `overflow` (SFI-142).
/// The text `n` times in a row; empty for zero.
fn repeat(s: str, n: int) -> str
    effects none
    errors none
    native std_text_repeat

# SF-12: a negative `n`, the fault `refinement` for now (SFI-133); a `fill`
# that is not one character, likewise (SFI-135); a result past the size limit,
# the fault `overflow` (SFI-142). SFI-152: what `n` means.
/// The text with `fill` put before it until it has `n` characters. A text that
/// has as many already is unchanged.
fn pad_start(s: str, n: int, fill: str = " ") -> str
    effects none
    errors none
    native std_text_pad_start

# SF-12: as for `pad_start` (SFI-133, SFI-135, SFI-142, SFI-152).
/// The text with `fill` put after it until it has `n` characters. A text that
/// has as many already is unchanged.
fn pad_end(s: str, n: int, fill: str = " ") -> str
    effects none
    errors none
    native std_text_pad_end

# SFI-138: only the digits of ASCII are kept.
/// The text as a name for a URL: ASCII letters in lower case, ASCII digits,
/// and single hyphens between them for all the rest.
fn slug(s: str) -> str
    effects none
    errors none
    native std_text_slug

# SFI-84: the name is also the word of a type.
/// The bytes of the text in UTF-8.
fn bytes(s: str) -> bytes
    effects none
    errors none
    native std_text_bytes

/// Whether the pattern describes the text as a whole. To look inside it, use
/// `find`.
fn matches(s: str, re: Regex) -> bool
    effects none
    errors none
    native std_text_matches

/// The first place at which the pattern matches, or `null`.
fn find(s: str, re: Regex) -> Match?
    effects none
    errors none
    native std_text_find

# SFI-141: an empty match right after a match is not one of them.
/// All places at which the pattern matches, from left to right, without
/// overlap.
fn find_all(s: str, re: Regex) -> [Match]
    effects none
    errors none
    native std_text_find_all

# SF-12: a `$n` in `to` for which the pattern has no group, the fault `index`
# for now (SFI-140); a result past the size limit, the fault `overflow`
# (SFI-142).
/// The text with `to` in place of every match. In `to`, `$1` is what the first
/// group matched, and so on up to `$9`; any other `$` is itself.
fn replace_all(s: str, re: Regex, to: str) -> str
    effects none
    errors none
    native std_text_replace_all
