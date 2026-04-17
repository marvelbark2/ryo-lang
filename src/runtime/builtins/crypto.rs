use crate::runtime::value::Value;
use base64::{Engine as _, engine::general_purpose};
use hmac::{Hmac, Mac};
use sha1::Sha1;
use sha2::{Digest, Sha224, Sha256, Sha384, Sha512};

type HmacSha1 = Hmac<Sha1>;
type HmacSha256 = Hmac<Sha256>;
type HmacSha512 = Hmac<Sha512>;

pub fn call(name: &str, args: &[Value]) -> Option<Result<Value, String>> {
    match name {
        // ── SHA family ───────────────────────────────────────────────────
        "__crypto_sha1" => {
            let s = match get_str(args, 0, "__crypto_sha1") {
                Ok(s) => s,
                Err(e) => return Some(Err(e)),
            };
            let mut h = Sha1::new();
            h.update(s.as_bytes());
            Some(Ok(Value::str(hex::encode(h.finalize()))))
        }

        "__crypto_sha224" => {
            let s = match get_str(args, 0, "__crypto_sha224") {
                Ok(s) => s,
                Err(e) => return Some(Err(e)),
            };
            let mut h = Sha224::new();
            h.update(s.as_bytes());
            Some(Ok(Value::str(hex::encode(h.finalize()))))
        }

        "__crypto_sha256" => {
            let s = match get_str(args, 0, "__crypto_sha256") {
                Ok(s) => s,
                Err(e) => return Some(Err(e)),
            };
            let mut h = Sha256::new();
            h.update(s.as_bytes());
            Some(Ok(Value::str(hex::encode(h.finalize()))))
        }

        "__crypto_sha384" => {
            let s = match get_str(args, 0, "__crypto_sha384") {
                Ok(s) => s,
                Err(e) => return Some(Err(e)),
            };
            let mut h = Sha384::new();
            h.update(s.as_bytes());
            Some(Ok(Value::str(hex::encode(h.finalize()))))
        }

        "__crypto_sha512" => {
            let s = match get_str(args, 0, "__crypto_sha512") {
                Ok(s) => s,
                Err(e) => return Some(Err(e)),
            };
            let mut h = Sha512::new();
            h.update(s.as_bytes());
            Some(Ok(Value::str(hex::encode(h.finalize()))))
        }

        // ── HMAC ─────────────────────────────────────────────────────────
        // __crypto_hmac_sha256(key, data) → hex string
        "__crypto_hmac_sha256" => {
            if args.len() < 2 {
                return Some(Err("hmac_sha256(key, data) expects 2 args".into()));
            }
            let key = match args[0].as_str_val() {
                Some(s) => s.to_string(),
                None => return Some(Err("hmac_sha256: key must be a string".into())),
            };
            let data = match args[1].as_str_val() {
                Some(s) => s.to_string(),
                None => return Some(Err("hmac_sha256: data must be a string".into())),
            };
            Some(match HmacSha256::new_from_slice(key.as_bytes()) {
                Ok(mut mac) => {
                    mac.update(data.as_bytes());
                    Ok(Value::str(hex::encode(mac.finalize().into_bytes())))
                }
                Err(e) => Err(format!("hmac_sha256: invalid key length: {e}")),
            })
        }

        // __crypto_hmac_sha512(key, data) → hex string
        "__crypto_hmac_sha512" => {
            if args.len() < 2 {
                return Some(Err("hmac_sha512(key, data) expects 2 args".into()));
            }
            let key = match args[0].as_str_val() {
                Some(s) => s.to_string(),
                None => return Some(Err("hmac_sha512: key must be a string".into())),
            };
            let data = match args[1].as_str_val() {
                Some(s) => s.to_string(),
                None => return Some(Err("hmac_sha512: data must be a string".into())),
            };
            Some(match HmacSha512::new_from_slice(key.as_bytes()) {
                Ok(mut mac) => {
                    mac.update(data.as_bytes());
                    Ok(Value::str(hex::encode(mac.finalize().into_bytes())))
                }
                Err(e) => Err(format!("hmac_sha512: invalid key length: {e}")),
            })
        }

        // ── Constant-time compare ────────────────────────────────────────
        // __crypto_constant_eq(a, b) → bool  (timing-safe)
        "__crypto_constant_eq" => {
            if args.len() < 2 {
                return Some(Err("constant_eq(a, b) expects 2 args".into()));
            }
            let a = match args[0].as_str_val() {
                Some(s) => s.to_string(),
                None => return Some(Err("constant_eq: both args must be strings".into())),
            };
            let b = match args[1].as_str_val() {
                Some(s) => s.to_string(),
                None => return Some(Err("constant_eq: both args must be strings".into())),
            };
            // Constant-time comparison via XOR fold
            let a_bytes = a.as_bytes();
            let b_bytes = b.as_bytes();
            if a_bytes.len() != b_bytes.len() {
                return Some(Ok(Value::bool_(false)));
            }
            let diff = a_bytes
                .iter()
                .zip(b_bytes.iter())
                .fold(0u8, |acc, (x, y)| acc | (x ^ y));
            Some(Ok(Value::bool_(diff == 0)))
        }

        // ── Base64 digest variants ───────────────────────────────────────
        // __crypto_sha256_b64(s) → standard base64 of SHA-256 digest
        "__crypto_sha256_b64" => {
            let s = match get_str(args, 0, "__crypto_sha256_b64") {
                Ok(s) => s,
                Err(e) => return Some(Err(e)),
            };
            let mut h = Sha256::new();
            h.update(s.as_bytes());
            Some(Ok(Value::str(
                general_purpose::STANDARD.encode(h.finalize().as_slice()),
            )))
        }

        // __crypto_sha512_b64(s) → standard base64 of SHA-512 digest
        "__crypto_sha512_b64" => {
            let s = match get_str(args, 0, "__crypto_sha512_b64") {
                Ok(s) => s,
                Err(e) => return Some(Err(e)),
            };
            let mut h = Sha512::new();
            h.update(s.as_bytes());
            Some(Ok(Value::str(
                general_purpose::STANDARD.encode(h.finalize().as_slice()),
            )))
        }

        // __crypto_sha256_b64url(s) → URL-safe base64 (no pad) of SHA-256
        "__crypto_sha256_b64url" => {
            let s = match get_str(args, 0, "__crypto_sha256_b64url") {
                Ok(s) => s,
                Err(e) => return Some(Err(e)),
            };
            let mut h = Sha256::new();
            h.update(s.as_bytes());
            Some(Ok(Value::str(
                general_purpose::URL_SAFE_NO_PAD.encode(h.finalize().as_slice()),
            )))
        }

        // ── HMAC-SHA1 ───────────────────────────────────────────────────
        // __crypto_hmac_sha1(key, data) → hex string
        "__crypto_hmac_sha1" => {
            if args.len() < 2 {
                return Some(Err("hmac_sha1(key, data) expects 2 args".into()));
            }
            let key = match args[0].as_str_val() {
                Some(s) => s.to_string(),
                None => return Some(Err("hmac_sha1: key must be a string".into())),
            };
            let data = match args[1].as_str_val() {
                Some(s) => s.to_string(),
                None => return Some(Err("hmac_sha1: data must be a string".into())),
            };
            Some(match HmacSha1::new_from_slice(key.as_bytes()) {
                Ok(mut mac) => {
                    mac.update(data.as_bytes());
                    Ok(Value::str(hex::encode(mac.finalize().into_bytes())))
                }
                Err(e) => Err(format!("hmac_sha1: invalid key length: {e}")),
            })
        }

        // ── UUID v4 ──────────────────────────────────────────────────────
        // __crypto_uuid4() → "xxxxxxxx-xxxx-4xxx-yxxx-xxxxxxxxxxxx"
        "__crypto_uuid4" => {
            use argon2::password_hash::rand_core::{OsRng, RngCore};
            let mut bytes = [0u8; 16];
            OsRng.fill_bytes(&mut bytes);
            // Set version 4 and variant bits (RFC 4122)
            bytes[6] = (bytes[6] & 0x0f) | 0x40;
            bytes[8] = (bytes[8] & 0x3f) | 0x80;
            let uuid = format!(
                "{:08x}-{:04x}-{:04x}-{:04x}-{:012x}",
                u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]),
                u16::from_be_bytes([bytes[4], bytes[5]]),
                u16::from_be_bytes([bytes[6], bytes[7]]),
                u16::from_be_bytes([bytes[8], bytes[9]]),
                {
                    let hi =
                        u32::from_be_bytes([bytes[10], bytes[11], bytes[12], bytes[13]]) as u64;
                    let lo = u16::from_be_bytes([bytes[14], bytes[15]]) as u64;
                    (hi << 16) | lo
                },
            );
            Some(Ok(Value::str(uuid)))
        }

        // ── UUID v7 ──────────────────────────────────────────────────────
        // __crypto_uuid7() → time-ordered "xxxxxxxx-xxxx-7xxx-yxxx-xxxxxxxxxxxx"
        // 48-bit ms timestamp | 4-bit ver (7) | 12 random bits | 2-bit var | 62 random bits
        "__crypto_uuid7" => {
            use argon2::password_hash::rand_core::{OsRng, RngCore};
            let ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64;

            let mut rnd = [0u8; 10];
            OsRng.fill_bytes(&mut rnd);

            // bytes 0-5: 48-bit timestamp
            let t = ms.to_be_bytes(); // 8 bytes, use last 6
            let b0 = t[2];
            let b1 = t[3];
            let b2 = t[4];
            let b3 = t[5];
            let b4 = t[6];
            let b5 = t[7];
            // byte 6: version nibble (0x7) | top 4 bits of rand
            let b6 = 0x70 | (rnd[0] & 0x0f);
            // byte 7: random
            let b7 = rnd[1];
            // byte 8: variant bits (10xxxxxx)
            let b8 = 0x80 | (rnd[2] & 0x3f);
            // bytes 9-15: random
            let uuid = format!(
                "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
                b0,
                b1,
                b2,
                b3,
                b4,
                b5,
                b6,
                b7,
                b8,
                rnd[3],
                rnd[4],
                rnd[5],
                rnd[6],
                rnd[7],
                rnd[8],
                rnd[9],
            );
            Some(Ok(Value::str(uuid)))
        }

        // ── ULID ─────────────────────────────────────────────────────────
        // __crypto_ulid() → 26-char Crockford base32 — lexicographically sortable
        // Layout: 10 chars timestamp (48 ms bits) + 16 chars random (80 bits)
        "__crypto_ulid" => {
            use argon2::password_hash::rand_core::{OsRng, RngCore};
            const ENC: &[u8] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

            let ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis() as u64;

            let mut rnd = [0u8; 10];
            OsRng.fill_bytes(&mut rnd);

            let mut out = [0u8; 26];

            // 10 base32 chars from 48-bit timestamp (MSB first)
            let mut t = ms;
            for i in (0..10).rev() {
                out[i] = ENC[(t & 0x1f) as usize];
                t >>= 5;
            }

            // 16 base32 chars from 80 random bits (10 bytes)
            let mut r: u128 = 0;
            for &b in &rnd {
                r = (r << 8) | b as u128;
            }
            for i in (10..26).rev() {
                out[i] = ENC[(r & 0x1f) as usize];
                r >>= 5;
            }

            Some(Ok(Value::str(String::from_utf8(out.to_vec()).unwrap())))
        }

        // ── CUID ─────────────────────────────────────────────────────────
        // __crypto_cuid() → 24-char collision-resistant ID (CUID2-style)
        // Starts with a random lowercase letter; body = base36(sha256(ts+rand))
        "__crypto_cuid" => {
            use argon2::password_hash::rand_core::{OsRng, RngCore};

            let ms = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_millis();

            let mut seed = [0u8; 16];
            OsRng.fill_bytes(&mut seed);

            // Random leading letter (a-z)
            let first = (b'a' + (seed[0] % 26)) as char;

            // Entropy = little-endian ms bytes ++ random seed
            let mut payload = ms.to_le_bytes().to_vec();
            payload.extend_from_slice(&seed);

            let mut h = Sha256::new();
            h.update(&payload);
            let digest = h.finalize();

            // base36-encode first 16 bytes of the digest → strips to 23 chars
            const B36: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
            let mut n = u128::from_be_bytes(digest[..16].try_into().unwrap());
            let mut body: Vec<u8> = Vec::with_capacity(25);
            while n > 0 {
                body.push(B36[(n % 36) as usize]);
                n /= 36;
            }
            body.reverse();
            while body.len() < 23 {
                body.insert(0, b'0');
            }
            body.truncate(23);

            let result = format!("{}{}", first, String::from_utf8(body).unwrap());
            Some(Ok(Value::str(result)))
        }

        // ── Random bytes ─────────────────────────────────────────────────
        // __crypto_rand_hex(n) → n random bytes as lowercase hex string
        "__crypto_rand_hex" => {
            use argon2::password_hash::rand_core::{OsRng, RngCore};
            let n = args
                .first()
                .and_then(|v| v.as_number())
                .map(|n| n as usize)
                .unwrap_or(32)
                .min(4096);
            let mut bytes = vec![0u8; n];
            OsRng.fill_bytes(&mut bytes);
            Some(Ok(Value::str(hex::encode(&bytes))))
        }

        // __crypto_rand_b64(n) → n random bytes as URL-safe base64 (no pad)
        "__crypto_rand_b64" => {
            use argon2::password_hash::rand_core::{OsRng, RngCore};
            let n = args
                .first()
                .and_then(|v| v.as_number())
                .map(|n| n as usize)
                .unwrap_or(32)
                .min(4096);
            let mut bytes = vec![0u8; n];
            OsRng.fill_bytes(&mut bytes);
            Some(Ok(Value::str(
                general_purpose::URL_SAFE_NO_PAD.encode(&bytes),
            )))
        }

        _ => None,
    }
}

// ── Helper ───────────────────────────────────────────────────────────────────

fn get_str(args: &[Value], idx: usize, fn_name: &str) -> Result<String, String> {
    match args
        .get(idx)
        .and_then(|v| v.as_str_val().map(|s| s.to_string()))
    {
        Some(s) => Ok(s),
        None => Err(format!("{fn_name}: arg {idx} must be a string")),
    }
}
