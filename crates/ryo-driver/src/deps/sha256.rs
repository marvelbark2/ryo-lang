//! SHA-256 (FIPS 180-4), which `ryo.lock` pins contents with (§25.5(2)).
//!
//! This crate has no other use for a hash that nobody can forge, so it has no
//! crate for one. The code is the text of the standard: one block at a time,
//! the schedule in an array, nothing that depends on the processor. It takes a
//! few hundred megabytes a second, and a package has at most 64.
//!
//! What is hashed here is public, so nothing is done against somebody who
//! measures how long it takes. It is not for secrets.

use std::fmt::{self, Write};

/// The first bits of the fractional parts of the cube roots of the first 64
/// primes (4.2.2).
const ROUND: [u32; 64] = [
    0x428a_2f98,
    0x7137_4491,
    0xb5c0_fbcf,
    0xe9b5_dba5,
    0x3956_c25b,
    0x59f1_11f1,
    0x923f_82a4,
    0xab1c_5ed5,
    0xd807_aa98,
    0x1283_5b01,
    0x2431_85be,
    0x550c_7dc3,
    0x72be_5d74,
    0x80de_b1fe,
    0x9bdc_06a7,
    0xc19b_f174,
    0xe49b_69c1,
    0xefbe_4786,
    0x0fc1_9dc6,
    0x240c_a1cc,
    0x2de9_2c6f,
    0x4a74_84aa,
    0x5cb0_a9dc,
    0x76f9_88da,
    0x983e_5152,
    0xa831_c66d,
    0xb003_27c8,
    0xbf59_7fc7,
    0xc6e0_0bf3,
    0xd5a7_9147,
    0x06ca_6351,
    0x1429_2967,
    0x27b7_0a85,
    0x2e1b_2138,
    0x4d2c_6dfc,
    0x5338_0d13,
    0x650a_7354,
    0x766a_0abb,
    0x81c2_c92e,
    0x9272_2c85,
    0xa2bf_e8a1,
    0xa81a_664b,
    0xc24b_8b70,
    0xc76c_51a3,
    0xd192_e819,
    0xd699_0624,
    0xf40e_3585,
    0x106a_a070,
    0x19a4_c116,
    0x1e37_6c08,
    0x2748_774c,
    0x34b0_bcb5,
    0x391c_0cb3,
    0x4ed8_aa4a,
    0x5b9c_ca4f,
    0x682e_6ff3,
    0x748f_82ee,
    0x78a5_636f,
    0x84c8_7814,
    0x8cc7_0208,
    0x90be_fffa,
    0xa450_6ceb,
    0xbef9_a3f7,
    0xc671_78f2,
];

/// The first bits of the fractional parts of the square roots of the first
/// eight primes (5.3.3).
const START: [u32; 8] = [
    0x6a09_e667,
    0xbb67_ae85,
    0x3c6e_f372,
    0xa54f_f53a,
    0x510e_527f,
    0x9b05_688c,
    0x1f83_d9ab,
    0x5be0_cd19,
];

const BLOCK: usize = 64;

/// Where the length of the message begins in its last block.
const LENGTH_AT: usize = BLOCK - 8;

/// A hash of 256 bits. It is written as 64 digits, in lower case.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Digest([u8; 32]);

impl Digest {
    /// The hash with these 64 digits, if they are in lower case.
    #[must_use]
    pub fn parse(digits: &str) -> Option<Digest> {
        let digits = digits.as_bytes();
        if digits.len() != 64 {
            return None;
        }
        let value = |digit: u8| match digit {
            b'0'..=b'9' => Some(digit - b'0'),
            b'a'..=b'f' => Some(digit - b'a' + 10),
            _ => None,
        };
        let mut bytes = [0; 32];
        for (byte, [high, low]) in bytes.iter_mut().zip(digits.as_chunks().0) {
            *byte = value(*high)? << 4 | value(*low)?;
        }
        Some(Digest(bytes))
    }
}

impl fmt::Display for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const DIGITS: &[u8; 16] = b"0123456789abcdef";
        for byte in self.0 {
            f.write_char(DIGITS[usize::from(byte >> 4)].into())?;
            f.write_char(DIGITS[usize::from(byte & 15)].into())?;
        }
        Ok(())
    }
}

impl fmt::Debug for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Display::fmt(self, f)
    }
}

/// A hash in the making, whose message comes in pieces.
#[derive(Clone)]
pub struct Sha256 {
    state: [u32; 8],
    /// The bytes that do not fill a block yet.
    rest: [u8; BLOCK],
    /// How many bytes came so far. The standard ends at 2^61 bytes, which
    /// nobody can bring here.
    length: u64,
}

impl Sha256 {
    /// The hash of nothing so far.
    #[must_use]
    pub const fn new() -> Sha256 {
        Sha256 {
            state: START,
            rest: [0; BLOCK],
            length: 0,
        }
    }

    /// How many bytes of the block have been filled.
    const fn filled(&self) -> usize {
        // It is less than 64.
        (self.length % BLOCK as u64) as usize
    }

    /// Takes the next piece of the message.
    pub fn update(&mut self, mut bytes: &[u8]) {
        let filled = self.filled();
        self.length += bytes.len() as u64;
        if filled > 0 {
            let (piece, others) = bytes.split_at(bytes.len().min(BLOCK - filled));
            self.rest[filled..filled + piece.len()].copy_from_slice(piece);
            if filled + piece.len() < BLOCK {
                return;
            }
            compress(&mut self.state, &self.rest);
            bytes = others;
        }
        let (blocks, rest) = bytes.as_chunks::<BLOCK>();
        for block in blocks {
            compress(&mut self.state, block);
        }
        self.rest[..rest.len()].copy_from_slice(rest);
    }

    /// The hash of the whole message.
    #[must_use]
    pub fn finish(mut self) -> Digest {
        let bits = self.length * 8;
        let mut filled = self.filled();
        self.rest[filled] = 0x80;
        filled += 1;
        if filled > LENGTH_AT {
            self.rest[filled..].fill(0);
            compress(&mut self.state, &self.rest);
            filled = 0;
        }
        self.rest[filled..LENGTH_AT].fill(0);
        self.rest[LENGTH_AT..].copy_from_slice(&bits.to_be_bytes());
        compress(&mut self.state, &self.rest);
        let mut bytes = [0; 32];
        for (four, word) in bytes.as_chunks_mut().0.iter_mut().zip(self.state) {
            *four = word.to_be_bytes();
        }
        Digest(bytes)
    }
}

impl Default for Sha256 {
    fn default() -> Sha256 {
        Sha256::new()
    }
}

impl fmt::Debug for Sha256 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut shown = f.debug_struct("Sha256");
        shown.field("length", &self.length).finish_non_exhaustive()
    }
}

/// The hash of a message that is there as a whole.
#[must_use]
pub fn sha256(message: &[u8]) -> Digest {
    let mut hash = Sha256::new();
    hash.update(message);
    hash.finish()
}

/// Takes one block into the state (6.2.2).
fn compress(state: &mut [u32; 8], block: &[u8; BLOCK]) {
    let mut words = [0u32; 64];
    for (word, four) in words.iter_mut().zip(block.as_chunks::<4>().0) {
        *word = u32::from_be_bytes(*four);
    }
    for at in 16..64 {
        let (near, far) = (words[at - 2], words[at - 15]);
        let near = near.rotate_right(17) ^ near.rotate_right(19) ^ near >> 10;
        let far = far.rotate_right(7) ^ far.rotate_right(18) ^ far >> 3;
        words[at] = near
            .wrapping_add(words[at - 7])
            .wrapping_add(far)
            .wrapping_add(words[at - 16]);
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
    for (word, round) in words.into_iter().zip(ROUND) {
        let first = h
            .wrapping_add(e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25))
            .wrapping_add(e & f ^ !e & g)
            .wrapping_add(round)
            .wrapping_add(word);
        let second = (a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22))
            .wrapping_add(a & b ^ a & c ^ b & c);
        (h, g, f, e) = (g, f, e, d.wrapping_add(first));
        (d, c, b, a) = (c, b, a, first.wrapping_add(second));
    }
    for (old, new) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
        *old = old.wrapping_add(new);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The examples that were published with the standard, the long message
    /// among them.
    #[test]
    fn the_examples_of_the_standard() {
        let examples: [(&[u8], &str); 4] = [
            (
                b"abc",
                "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad",
            ),
            (
                b"",
                "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855",
            ),
            (
                b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq",
                "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1",
            ),
            (
                b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmn\
                  hijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu",
                "cf5b16a778af8380036ce59e7b0492370b249b11e8f07a51afac45037afee9d1",
            ),
        ];
        for (message, digits) in examples {
            assert_eq!(sha256(message).to_string(), digits);
        }
        let mut long = Sha256::new();
        for _ in 0..1000 {
            long.update(&[b'a'; 1000]);
        }
        assert_eq!(
            long.finish().to_string(),
            "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
        );
    }

    #[test]
    fn a_message_in_pieces_has_the_hash_of_the_whole() {
        let message: Vec<u8> = (0..=130).map(|at: u8| at.wrapping_mul(37) ^ 5).collect();
        let mut seen = Vec::new();
        for length in 0..=130 {
            let message = &message[..length];
            let whole = sha256(message);
            for piece in 1..=length.max(1) {
                let mut hash = Sha256::new();
                message.chunks(piece).for_each(|one| hash.update(one));
                assert_eq!(hash.finish(), whole, "{length} bytes by {piece}");
            }
            for cut in 0..=length {
                let mut hash = Sha256::new();
                let (left, right) = message.split_at(cut);
                hash.update(left);
                hash.update(&[]);
                hash.update(right);
                assert_eq!(hash.finish(), whole, "{length} bytes cut at {cut}");
            }
            assert!(!seen.contains(&whole), "{length}");
            seen.push(whole);
        }
    }

    #[test]
    fn a_hash_is_read_as_it_is_written() {
        let hash = sha256(b"abc");
        let digits = hash.to_string();
        assert_eq!(Digest::parse(&digits), Some(hash));
        assert_eq!(format!("{hash:?}"), digits);
        let longer = format!("{digits}0");
        let foreign = digits.replacen('b', "g", 1);
        let wide = format!("é{}", &digits[2..]);
        for bad in [
            "",
            &digits[1..],
            &longer,
            &digits.to_uppercase(),
            &foreign,
            &wide,
        ] {
            assert_eq!(Digest::parse(bad), None, "{bad}");
        }
    }
}
