prelude markup_json

# Data and trusted text in a page (§14.6, §14.3). T-WR-04 binds them.

# SFI-68: `html` inside the value is written with its deferred parts, which are
# rendered in place (§24.3); which calls can wait is D-71's rule.
# SFI-187: §14.6 shows `id` and does not say that it may be left out, so it has
# no default.
/// Hands a value to the scripts of a page: an element that shows nothing and
/// holds the value as JSON, to be found by its `id`. No text in the value can
/// break out of it. What JSON cannot hold is the fault `encoding` (§24.3).
fn Json<T: encodable>(id: str, value: T) -> html
    effects none
    errors none
    marks waits
    native std_markup_json_json

/// Vouches for a text as finished markup. A page takes it as it is, so text
/// that a user wrote must never come here.
fn raw(text: str) -> Raw
    effects none
    errors none
    native std_markup_json_raw
