prelude bytes

# Bytes and secrets (§26.6). T-SL-04 binds them. `b + c`, `b[i]` and `b[a..b]`
# are operators and indexes of the language (§7.6) and have no entry.

/// The number of bytes.
fn len(b: bytes) -> int
    effects none
    errors none
    native std_bytes_len

# SFI-145: the field error is T-SL-04's to choose.
/// The text that the bytes hold in UTF-8. Throws Invalid if it is not UTF-8.
fn text(b: bytes) -> str
    effects none
    errors Invalid
    native std_bytes_text

# SF-12: a result past the size limit, the fault `overflow` (SFI-142). SFI-144:
# lower case.
/// Two hexadecimal digits for each byte, in lower case.
fn hex(b: bytes) -> str
    effects none
    errors none
    native std_bytes_hex

# SF-12: a result past the size limit, the fault `overflow` (SFI-142). SFI-143:
# both alphabets are padded with `=`.
/// The bytes in base 64, padded. With `url_safe`, `-` and `_` stand for `+` and
/// `/`; `from_base64` does not read that form.
fn base64(b: bytes, url_safe: bool = false) -> str
    effects none
    errors none
    native std_bytes_base64

# SFI-144: either case, an even number of digits, nothing else. SFI-145.
/// The bytes that a text of hexadecimal digits stands for. Throws Invalid for
/// any other text.
fn from_hex(s: str) -> bytes
    effects none
    errors Invalid
    native std_bytes_from_hex

# SFI-143: the standard alphabet with its padding, nothing else. SFI-145.
/// The bytes that a text in base 64 stands for. Throws Invalid for any other
/// text, and for the URL-safe form.
fn from_base64(s: str) -> bytes
    effects none
    errors Invalid
    native std_bytes_from_base64

# SFI-84: the name is also the word of a type.
/// Wraps a text so that the program can use it and not show it (§6.9).
fn secret(text: str) -> secret
    effects none
    errors none
    native std_bytes_secret

/// The text inside a secret. Every other way of showing it is closed (§6.9),
/// and the surface file names the places that use this one (§29.3).
fn reveal(x: secret) -> str
    effects none
    errors none
    native std_bytes_reveal
