//! Encrypted secret resolution for the `secret()` builtin.
//!
//! ## Resolution order (for `secret("KEY")`)
//!
//!   1. `<KEY>` environment variable                 — plain 12-factor
//!   2. `<KEY>_FILE` environment variable → file     — Docker / k8s file secrets
//!   3. `<KEY>_ENC` environment variable → decrypt   — at-rest encrypted secrets
//!
//! ## Encrypted format (`_ENC`)
//!
//! An encrypted blob has the form:
//!
//! ```text
//! ryo:enc:v1:<base64url(nonce[32] + ciphertext + mac[32])>
//! ```
//!
//! **Cipher:** HMAC-SHA256 in CTR mode (Encrypt-then-MAC authenticated encryption).
//!
//! - `nonce` — 32 random bytes, unique per seal operation.
//! - `ciphertext` — `plaintext XOR keystream`, where
//!   `keystream_block[i] = HMAC-SHA256(master, "ks" || nonce || i.to_le_bytes())`.
//! - `mac` — `HMAC-SHA256(master, "mac" || nonce || ciphertext)` — tamper detection.
//!
//! ## Master key
//!
//! `RYO_MASTER_KEY` — hex-encoded 32 bytes (64 hex chars).
//! Generate a new key: `ryo secret gen-key`
//! Seal a value:       `RYO_MASTER_KEY=<key> ryo secret seal "my password"`
//!
//! ## Audit logging
//!
//! Set `RYO_SECRET_AUDIT=1` to emit a structured log line to **stderr** on
//! every `secret()` access:
//! ```text
//! [ryo:secret] key=<KEY> source=<env|file|encrypted> ts=<unix_secs>
//! ```
//! The secret value is **never** logged.

use base64::Engine as _;
use hmac::{Hmac, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;
const ENC_PREFIX: &str = "ryo:enc:v1:";

// ── Key loading ───────────────────────────────────────────────────────────────

/// Parse a hex-encoded 32-byte master key string.
///
/// # Errors
/// Returns an error string if `hex` is not valid hex or not exactly 32 bytes.
pub fn parse_master_key(hex_str: &str) -> Result<[u8; 32], String> {
    let bytes = hex::decode(hex_str.trim())
        .map_err(|e| format!("RYO_MASTER_KEY: invalid hex encoding: {e}"))?;
    bytes
        .try_into()
        .map_err(|_| "RYO_MASTER_KEY: must be exactly 32 bytes (64 hex chars)".to_string())
}

/// Load `RYO_MASTER_KEY` from the environment.
fn load_master_key() -> Option<[u8; 32]> {
    let hex = std::env::var("RYO_MASTER_KEY").ok()?;
    parse_master_key(&hex).ok()
}

// ── Cryptographic primitives ─────────────────────────────────────────────────

/// Derive one 32-byte keystream block using HMAC-SHA256 in CTR mode.
///
/// `keystream_block[i] = HMAC-SHA256(key, "ks" || nonce || counter.to_le_bytes())`
fn keystream_block(key: &[u8; 32], nonce: &[u8; 32], counter: u64) -> [u8; 32] {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC-SHA256 accepts any non-empty key");
    mac.update(b"ks");
    mac.update(nonce);
    mac.update(&counter.to_le_bytes());
    mac.finalize().into_bytes().into()
}

/// Compute authentication MAC: `HMAC-SHA256(key, "mac" || nonce || ciphertext)`.
fn compute_mac(key: &[u8; 32], nonce: &[u8; 32], ciphertext: &[u8]) -> [u8; 32] {
    let mut mac = HmacSha256::new_from_slice(key).expect("HMAC-SHA256 accepts any non-empty key");
    mac.update(b"mac");
    mac.update(nonce);
    mac.update(ciphertext);
    mac.finalize().into_bytes().into()
}

/// Constant-time byte slice comparison (prevents timing side-channels).
fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

// ── Entropy ───────────────────────────────────────────────────────────────────

/// Generate 32 cryptographically random bytes.
///
/// Uses `/dev/urandom` on Unix (macOS / Linux).
/// Falls back to a SHA-256 hash of multiple entropy sources on other platforms.
pub fn gen_key() -> [u8; 32] {
    random_bytes_32()
}

fn random_bytes_32() -> [u8; 32] {
    #[cfg(unix)]
    {
        use std::io::Read;
        if let Ok(mut f) = std::fs::File::open("/dev/urandom") {
            let mut buf = [0u8; 32];
            if f.read_exact(&mut buf).is_ok() {
                return buf;
            }
        }
    }

    // Fallback: mix available entropy sources via HMAC-SHA256.
    // Not cryptographically ideal — prefer the /dev/urandom path above.
    use sha2::Digest;
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let pid = std::process::id();
    // Heap address provides ASLR entropy.
    let heap_entropy: u64 = {
        let v: Box<u8> = Box::new(0);
        &*v as *const u8 as u64
    };
    // Thread-id entropy.
    let tid_hash = format!("{:?}", std::thread::current().id());

    let mut h = sha2::Sha256::new();
    h.update(b"ryo-secret-keygen-fallback");
    h.update(ts.to_le_bytes());
    h.update(pid.to_le_bytes());
    h.update(heap_entropy.to_le_bytes());
    h.update(tid_hash.as_bytes());
    h.finalize().into()
}

// ── Seal / Unseal ─────────────────────────────────────────────────────────────

/// Encrypt `plaintext` with `master_key`.
///
/// Returns a `ryo:enc:v1:<base64url>` string safe to store in an env var.
pub fn seal(master_key: &[u8; 32], plaintext: &[u8]) -> String {
    let nonce = random_bytes_32();

    // Encrypt: plaintext XOR keystream (HMAC-SHA256 CTR mode).
    let mut ciphertext = plaintext.to_vec();
    for (block_idx, chunk) in ciphertext.chunks_mut(32).enumerate() {
        let ks = keystream_block(master_key, &nonce, block_idx as u64);
        for (b, k) in chunk.iter_mut().zip(ks.iter()) {
            *b ^= k;
        }
    }

    // Authenticate: HMAC-SHA256(master, "mac" || nonce || ciphertext).
    let mac = compute_mac(master_key, &nonce, &ciphertext);

    // Wire format: nonce[32] || ciphertext || mac[32].
    let mut payload = Vec::with_capacity(32 + ciphertext.len() + 32);
    payload.extend_from_slice(&nonce);
    payload.extend_from_slice(&ciphertext);
    payload.extend_from_slice(&mac);

    format!(
        "{}{}",
        ENC_PREFIX,
        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(&payload)
    )
}

/// Decrypt a `ryo:enc:v1:<base64url>` blob produced by [`seal`].
///
/// # Errors
/// - Wrong format / bad base64.
/// - MAC verification failure (wrong key or tampered blob).
/// - Decrypted bytes are not valid UTF-8.
pub fn unseal(master_key: &[u8; 32], blob: &str) -> Result<String, String> {
    let b64 = blob
        .strip_prefix(ENC_PREFIX)
        .ok_or_else(|| format!("secret: not an encrypted blob (expected prefix '{ENC_PREFIX}')"))?;

    let payload = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(b64)
        .map_err(|e| format!("secret: base64 decode error: {e}"))?;

    // Minimum: 32 (nonce) + 32 (mac) = 64 bytes (empty plaintext is valid).
    if payload.len() < 64 {
        return Err("secret: encrypted blob is too short (corrupted)".into());
    }

    let nonce: [u8; 32] = payload[..32].try_into().unwrap();
    let mac_start = payload.len() - 32;
    let ciphertext = &payload[32..mac_start];
    let stored_mac: [u8; 32] = payload[mac_start..].try_into().unwrap();

    // Verify MAC before decrypting (Encrypt-then-MAC, constant-time comparison).
    let expected_mac = compute_mac(master_key, &nonce, ciphertext);
    if !constant_time_eq(&expected_mac, &stored_mac) {
        return Err("secret: authentication failed — wrong master key or tampered blob".into());
    }

    // Decrypt: ciphertext XOR keystream.
    let mut plaintext = ciphertext.to_vec();
    for (block_idx, chunk) in plaintext.chunks_mut(32).enumerate() {
        let ks = keystream_block(master_key, &nonce, block_idx as u64);
        for (b, k) in chunk.iter_mut().zip(ks.iter()) {
            *b ^= k;
        }
    }

    String::from_utf8(plaintext)
        .map_err(|e| format!("secret: decrypted value is not valid UTF-8: {e}"))
}

// ── Resolution ────────────────────────────────────────────────────────────────

/// Resolve a secret for `key` using the enhanced three-tier lookup.
///
/// Resolution order:
///   1. `<KEY>` env var             — plain 12-factor style
///   2. `<KEY>_FILE` env var        — file-based (Docker / k8s secrets)
///   3. `<KEY>_ENC` env var         — at-rest encrypted, decrypted with `RYO_MASTER_KEY`
///
/// Returns `Ok(Some(value))` when found, `Ok(None)` when the key is absent in all
/// three sources, and `Err(msg)` when a source exists but cannot be resolved (e.g.
/// file unreadable, decryption failure, `RYO_MASTER_KEY` missing).
pub fn resolve(key: &str) -> Result<Option<String>, String> {
    // 1. Plain env var.
    if let Ok(val) = std::env::var(key) {
        audit_access(key, "env");
        return Ok(Some(val));
    }

    // 2. File-based: <KEY>_FILE → path to a file containing the secret.
    let file_key = format!("{key}_FILE");
    if let Ok(path) = std::env::var(&file_key) {
        audit_access(key, "file");
        let mut contents = std::fs::read_to_string(&path)
            .map_err(|e| format!("secret('{key}'): cannot read {file_key}={path:?}: {e}"))?;
        // Docker secrets have a trailing newline — strip it (CR+LF safe).
        if contents.ends_with('\n') {
            contents.pop();
            if contents.ends_with('\r') {
                contents.pop();
            }
        }
        return Ok(Some(contents));
    }

    // 3. Encrypted: <KEY>_ENC → ryo:enc:v1:... blob, decrypted with RYO_MASTER_KEY.
    let enc_key = format!("{key}_ENC");
    if let Ok(blob) = std::env::var(&enc_key) {
        let master = load_master_key().ok_or_else(|| {
            format!(
                "secret('{key}'): found {enc_key} but RYO_MASTER_KEY is not set or invalid. \
                 Generate a key with: ryo secret gen-key"
            )
        })?;
        audit_access(key, "encrypted");
        let plaintext = unseal(&master, blob.trim())?;
        return Ok(Some(plaintext));
    }

    Ok(None)
}

// ── Audit logging ─────────────────────────────────────────────────────────────

/// Emit a structured audit log line to stderr when `RYO_SECRET_AUDIT=1`.
///
/// Logs the key name and source — **never** the value.
fn audit_access(key: &str, source: &str) {
    // Only log when explicitly opted in — avoids noise in production logs by default.
    if std::env::var("RYO_SECRET_AUDIT").as_deref() == Ok("1") {
        let ts = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        eprintln!("[ryo:secret] key={key} source={source} ts={ts}");
    }
}

// ── Tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;

    fn test_key() -> [u8; 32] {
        // Deterministic test key: bytes 0..31.
        let mut k = [0u8; 32];
        for (i, b) in k.iter_mut().enumerate() {
            *b = i as u8;
        }
        k
    }

    #[test]
    fn seal_unseal_roundtrip_short() {
        let key = test_key();
        let plaintext = "my-super-secret-password";
        let blob = seal(&key, plaintext.as_bytes());
        assert!(blob.starts_with("ryo:enc:v1:"), "unexpected prefix: {blob}");
        let recovered = unseal(&key, &blob).unwrap();
        assert_eq!(recovered, plaintext);
    }

    #[test]
    fn seal_unseal_roundtrip_long() {
        let key = test_key();
        let plaintext = "x".repeat(1000);
        let blob = seal(&key, plaintext.as_bytes());
        let recovered = unseal(&key, &blob).unwrap();
        assert_eq!(recovered, plaintext);
    }

    #[test]
    fn seal_unseal_empty_string() {
        let key = test_key();
        let blob = seal(&key, b"");
        let recovered = unseal(&key, &blob).unwrap();
        assert_eq!(recovered, "");
    }

    #[test]
    fn unseal_wrong_key_fails() {
        let key = test_key();
        let blob = seal(&key, b"hello world");
        let mut wrong_key = key;
        wrong_key[0] ^= 0xff;
        let result = unseal(&wrong_key, &blob);
        assert!(result.is_err(), "expected auth failure with wrong key");
        assert!(
            result.unwrap_err().contains("authentication failed"),
            "error message should mention authentication"
        );
    }

    #[test]
    fn unseal_tampered_ciphertext_fails() {
        let key = test_key();
        let blob = seal(&key, b"hello world");
        // Flip one character in the base64 payload section.
        let prefix_len = ENC_PREFIX.len();
        let mut chars: Vec<char> = blob[prefix_len..].chars().collect();
        // Target the ciphertext region (after nonce, before mac in base64 space).
        let flip_pos = chars.len() / 2;
        chars[flip_pos] = if chars[flip_pos] == 'A' { 'B' } else { 'A' };
        let tampered = format!("{}{}", ENC_PREFIX, chars.iter().collect::<String>());
        assert!(
            unseal(&key, &tampered).is_err(),
            "tampered blob should fail verification"
        );
    }

    #[test]
    fn unseal_bad_prefix_fails() {
        let key = test_key();
        let result = unseal(&key, "plaintext-not-encrypted");
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("not an encrypted blob"));
    }

    #[test]
    fn unseal_truncated_blob_fails() {
        let key = test_key();
        let result = unseal(&key, "ryo:enc:v1:dG9vc2hvcnQ");
        assert!(result.is_err());
        assert!(result.unwrap_err().contains("too short"));
    }

    #[test]
    fn two_seals_produce_different_blobs() {
        // Each seal uses a fresh nonce → identical plaintext → different ciphertext.
        let key = test_key();
        let blob1 = seal(&key, b"same value");
        let blob2 = seal(&key, b"same value");
        // In the (astronomically unlikely) fallback PRNG path they may collide,
        // so only assert when using OS entropy.
        #[cfg(unix)]
        assert_ne!(
            blob1, blob2,
            "two seals of the same value should produce different blobs (unique nonces)"
        );
        // Both should decrypt correctly regardless.
        assert_eq!(unseal(&key, &blob1).unwrap(), "same value");
        assert_eq!(unseal(&key, &blob2).unwrap(), "same value");
    }

    #[test]
    fn parse_master_key_valid() {
        let bytes: [u8; 32] = [0xab; 32];
        let hex_str = hex::encode(bytes);
        let parsed = parse_master_key(&hex_str).unwrap();
        assert_eq!(parsed, bytes);
    }

    #[test]
    fn parse_master_key_invalid_hex() {
        assert!(parse_master_key("not-hex!").is_err());
    }

    #[test]
    fn parse_master_key_wrong_length() {
        assert!(parse_master_key(&hex::encode([0u8; 16])).is_err());
    }

    #[test]
    fn constant_time_eq_correct() {
        assert!(constant_time_eq(b"abc", b"abc"));
        assert!(!constant_time_eq(b"abc", b"abd"));
        assert!(!constant_time_eq(b"abc", b"ab"));
        assert!(!constant_time_eq(b"", b"x"));
        assert!(constant_time_eq(b"", b""));
    }
}
