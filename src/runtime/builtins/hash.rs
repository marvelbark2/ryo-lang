use crate::runtime::value::Value;

pub fn call(name: &str, args: &[Value]) -> Option<Result<Value, String>> {
    match name {
        // ── bcrypt ───────────────────────────────────────────────────────
        // __hash_bcrypt_hash(password, cost?) → "$2b$..." string
        "__hash_bcrypt_hash" => {
            let password = match args
                .first()
                .and_then(|v| v.as_str_val().map(|s| s.to_string()))
            {
                Some(s) => s,
                None => {
                    return Some(Err(
                        "bcrypt_hash(password, cost?) arg 0 must be a string".into()
                    ));
                }
            };
            let cost = args
                .get(1)
                .and_then(|v| v.as_number())
                .map(|n| n as u32)
                .unwrap_or(12);
            Some(
                bcrypt::hash(&password, cost)
                    .map(|h| Value::str(h))
                    .map_err(|e| format!("bcrypt_hash: {e}")),
            )
        }

        // __hash_bcrypt_verify(password, hash) → bool
        "__hash_bcrypt_verify" => {
            if args.len() < 2 {
                return Some(Err("bcrypt_verify(password, hash) expects 2 args".into()));
            }
            let password = match args[0].as_str_val() {
                Some(s) => s.to_string(),
                None => return Some(Err("bcrypt_verify: password must be a string".into())),
            };
            let hash = match args[1].as_str_val() {
                Some(s) => s.to_string(),
                None => return Some(Err("bcrypt_verify: hash must be a string".into())),
            };
            Some(
                bcrypt::verify(&password, &hash)
                    .map(|ok| Value::bool_(ok))
                    .map_err(|e| format!("bcrypt_verify: {e}")),
            )
        }

        // ── argon2 ───────────────────────────────────────────────────────
        // __hash_argon2_hash(password) → "$argon2id$..." PHC string
        "__hash_argon2_hash" => {
            let password = match args
                .first()
                .and_then(|v| v.as_str_val().map(|s| s.to_string()))
            {
                Some(s) => s,
                None => return Some(Err("argon2_hash(password) arg 0 must be a string".into())),
            };
            use argon2::{
                Argon2,
                password_hash::{PasswordHasher, SaltString, rand_core::OsRng},
            };
            let salt = SaltString::generate(&mut OsRng);
            let argon2 = Argon2::default();
            Some(
                argon2
                    .hash_password(password.as_bytes(), &salt)
                    .map(|h| Value::str(h.to_string()))
                    .map_err(|e| format!("argon2_hash: {e}")),
            )
        }

        // __hash_argon2_verify(password, hash) → bool
        "__hash_argon2_verify" => {
            if args.len() < 2 {
                return Some(Err("argon2_verify(password, hash) expects 2 args".into()));
            }
            let password = match args[0].as_str_val() {
                Some(s) => s.to_string(),
                None => return Some(Err("argon2_verify: password must be a string".into())),
            };
            let hash_str = match args[1].as_str_val() {
                Some(s) => s.to_string(),
                None => return Some(Err("argon2_verify: hash must be a string".into())),
            };
            use argon2::{
                Argon2,
                password_hash::{PasswordHash, PasswordVerifier},
            };
            Some(match PasswordHash::new(&hash_str) {
                Ok(parsed) => Argon2::default()
                    .verify_password(password.as_bytes(), &parsed)
                    .map(|_| Value::bool_(true))
                    .or(Ok(Value::bool_(false))),
                Err(e) => Err(format!("argon2_verify: invalid hash: {e}")),
            })
        }

        // ── bcrypt utilities ─────────────────────────────────────────────
        // __hash_bcrypt_cost(hash) → number — extract cost factor from stored hash
        "__hash_bcrypt_cost" => {
            let hash_str = match args
                .first()
                .and_then(|v| v.as_str_val().map(|s| s.to_string()))
            {
                Some(s) => s,
                None => return Some(Err("bcrypt_cost(hash) arg 0 must be a string".into())),
            };
            // BCrypt hash format: $2b$<cost>$<22-char salt><31-char hash>
            let parts: Vec<&str> = hash_str.splitn(4, '$').collect();
            if parts.len() < 3 {
                return Some(Err("bcrypt_cost: not a valid bcrypt hash".into()));
            }
            match parts[2].parse::<f64>() {
                Ok(cost) => Some(Ok(Value::number(cost))),
                Err(_) => Some(Err("bcrypt_cost: could not parse cost field".into())),
            }
        }

        // __hash_bcrypt_needs_rehash(hash, min_cost) → bool
        //   Returns true if the hash was generated with a cost < min_cost.
        //   Use after authentication to upgrade old hashes transparently.
        "__hash_bcrypt_needs_rehash" => {
            if args.len() < 2 {
                return Some(Err(
                    "bcrypt_needs_rehash(hash, min_cost) expects 2 args".into()
                ));
            }
            let hash_str = match args[0].as_str_val() {
                Some(s) => s.to_string(),
                None => return Some(Err("bcrypt_needs_rehash: hash must be a string".into())),
            };
            let min_cost = match args[1].as_number() {
                Some(n) => n as u32,
                None => return Some(Err("bcrypt_needs_rehash: min_cost must be a number".into())),
            };
            let parts: Vec<&str> = hash_str.splitn(4, '$').collect();
            if parts.len() < 3 {
                return Some(Err("bcrypt_needs_rehash: not a valid bcrypt hash".into()));
            }
            match parts[2].parse::<u32>() {
                Ok(cost) => Some(Ok(Value::bool_(cost < min_cost))),
                Err(_) => Some(Err("bcrypt_needs_rehash: could not parse cost field".into())),
            }
        }

        // ── Password strength check ──────────────────────────────────────
        // __hash_password_strength(password) → { score: 0-4, feedback: string }
        //   0 = very weak, 1 = weak, 2 = fair, 3 = strong, 4 = very strong
        "__hash_password_strength" => {
            let password = match args
                .first()
                .and_then(|v| v.as_str_val().map(|s| s.to_string()))
            {
                Some(s) => s,
                None => return Some(Err("password_strength(password) expects a string".into())),
            };
            let len = password.len();
            let has_lower = password.bytes().any(|b| b.is_ascii_lowercase());
            let has_upper = password.bytes().any(|b| b.is_ascii_uppercase());
            let has_digit = password.bytes().any(|b| b.is_ascii_digit());
            let has_symbol = password.bytes().any(|b| !b.is_ascii_alphanumeric());
            let variety = [has_lower, has_upper, has_digit, has_symbol]
                .iter()
                .filter(|&&x| x)
                .count();
            let score = match (len, variety) {
                (l, _) if l < 6 => 0,
                (l, v) if l < 8 || v < 2 => 1,
                (l, v) if l < 12 || v < 3 => 2,
                (l, v) if l < 16 || v < 4 => 3,
                _ => 4,
            };
            let feedback = match score {
                0 => "Too short. Use at least 6 characters.",
                1 => "Weak. Add uppercase letters, digits, or symbols.",
                2 => "Fair. Try a longer password with more character variety.",
                3 => "Strong. Consider adding more length or symbols.",
                _ => "Very strong.",
            };
            use std::collections::HashMap;
            use std::sync::Arc;
            let mut map: HashMap<Arc<str>, Value> = HashMap::new();
            map.insert(Arc::from("score"), Value::number(score as f64));
            map.insert(Arc::from("feedback"), Value::str(feedback));
            Some(Ok(Value::map(map)))
        }

        _ => None,
    }
}
