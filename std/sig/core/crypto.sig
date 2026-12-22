module std.crypto

# Digests and authentication codes (§26.6). T-SL-04 binds them.
#
# `data` is bytes or text. At the first parameter that is two entries, and at a
# later one a choice (SFI-73, SFI-74). A text counts as its bytes in UTF-8.

/// The SHA-256 digest: 32 bytes.
fn sha256(data: bytes) -> bytes
    effects none
    errors none
    native std_crypto_sha256_bytes

/// The SHA-256 digest of the text in UTF-8: 32 bytes.
fn sha256(data: str) -> bytes
    effects none
    errors none
    native std_crypto_sha256_str

/// The SHA-512 digest: 64 bytes.
fn sha512(data: bytes) -> bytes
    effects none
    errors none
    native std_crypto_sha512_bytes

/// The SHA-512 digest of the text in UTF-8: 64 bytes.
fn sha512(data: str) -> bytes
    effects none
    errors none
    native std_crypto_sha512_str

/// The HMAC of `data` under `key`, with SHA-256: 32 bytes. Compare it with
/// `equal`.
fn hmac_sha256(key: secret, data: bytes | str) -> bytes
    effects none
    errors none
    native std_crypto_hmac_sha256

# SFI-148: the time may tell whether the lengths differ.
/// Whether the bytes are the same. How long it takes tells nothing about the
/// place of a difference.
fn equal(a: bytes, b: bytes) -> bool
    effects none
    errors none
    native std_crypto_equal
