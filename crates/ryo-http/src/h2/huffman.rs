//! The Huffman code of HPACK (RFC 7541 §5.2 and Appendix B), decoded.
//!
//! The code is canonical: within one length, codes are consecutive in the
//! order of their symbols. So the code lengths alone determine it, and the
//! decoder needs, for each length, the first code and the number of codes,
//! plus the symbols sorted by length: tables computed at compile time from
//! the 257 lengths below, a few hundred bytes in all.
//!
//! Rejected: the table-driven decoder that reads four bits at a time (a
//! state table of 256 states by 16 inputs, about 12 KiB of static data).
//! It is faster per byte, but request heads are short and the bit-by-bit
//! decoder is small enough to check by eye against the code's lengths.

/// The code length of each symbol, 0 to 255, then 256 (end of string),
/// from RFC 7541 Appendix B.
const LENGTHS: [u8; 257] = [
    13, 23, 28, 28, 28, 28, 28, 28, 28, 24, 30, 28, 28, 30, 28, 28, //
    28, 28, 28, 28, 28, 28, 30, 28, 28, 28, 28, 28, 28, 28, 28, 28, //
    6, 10, 10, 12, 13, 6, 8, 11, 10, 10, 8, 11, 8, 6, 6, 6, //
    5, 5, 5, 6, 6, 6, 6, 6, 6, 6, 7, 8, 15, 6, 12, 10, //
    13, 6, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, 7, //
    7, 7, 7, 7, 7, 7, 7, 7, 8, 7, 8, 13, 19, 13, 14, 6, //
    15, 5, 6, 5, 6, 5, 6, 6, 6, 5, 7, 7, 6, 6, 6, 5, //
    6, 7, 6, 5, 5, 6, 7, 7, 7, 7, 7, 15, 11, 14, 13, 28, //
    20, 22, 20, 20, 22, 22, 22, 23, 22, 23, 23, 23, 23, 23, 24, 23, //
    24, 24, 22, 23, 24, 23, 23, 23, 23, 21, 22, 23, 22, 23, 23, 24, //
    22, 21, 20, 22, 22, 23, 23, 21, 23, 22, 22, 24, 21, 22, 23, 23, //
    21, 21, 22, 21, 23, 22, 23, 23, 20, 22, 22, 22, 23, 22, 22, 23, //
    26, 26, 20, 19, 22, 23, 22, 25, 26, 26, 26, 27, 27, 26, 24, 25, //
    19, 21, 26, 27, 27, 26, 27, 24, 21, 21, 26, 26, 28, 27, 27, 27, //
    20, 24, 20, 21, 22, 21, 21, 23, 22, 22, 25, 25, 24, 24, 26, 23, //
    26, 27, 26, 26, 27, 27, 27, 27, 27, 28, 27, 27, 27, 27, 27, 26, //
    30,
];

/// The longest code.
const MAX_LEN: usize = 30;

/// The end-of-string symbol, which must not appear in a string.
const EOS: u16 = 256;

/// For each length: how many codes have it, the first of them, and where
/// its symbols start in [`SYMBOLS`].
struct Tables {
    count: [u32; MAX_LEN + 1],
    first: [u32; MAX_LEN + 1],
    offset: [u16; MAX_LEN + 1],
    symbols: [u16; 257],
}

const TABLES: Tables = build();

const fn build() -> Tables {
    let mut count = [0u32; MAX_LEN + 1];
    let mut i = 0;
    while i < 257 {
        count[LENGTHS[i] as usize] += 1;
        i += 1;
    }
    let mut first = [0u32; MAX_LEN + 1];
    let mut offset = [0u16; MAX_LEN + 1];
    let mut code = 0u32;
    let mut at = 0u16;
    let mut len = 1;
    while len <= MAX_LEN {
        first[len] = code;
        offset[len] = at;
        code = (code + count[len]) << 1;
        at += count[len] as u16;
        len += 1;
    }
    let mut symbols = [0u16; 257];
    let mut next = offset;
    let mut s = 0;
    while s < 257 {
        let l = LENGTHS[s] as usize;
        symbols[next[l] as usize] = s as u16;
        next[l] += 1;
        s += 1;
    }
    Tables {
        count,
        first,
        offset,
        symbols,
    }
}

/// A string that is not valid Huffman code: it contains the end-of-string
/// symbol, or ends with padding longer than seven bits or not made of ones
/// (RFC 7541 §5.2).
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct HuffmanError;

/// Decodes `src`, appending the bytes to `dst`.
pub(crate) fn decode(src: &[u8], dst: &mut Vec<u8>) -> Result<(), HuffmanError> {
    let t = &TABLES;
    dst.reserve(src.len() + src.len() / 2);
    let mut code = 0u32;
    let mut len = 0usize;
    for &byte in src {
        for shift in (0..8).rev() {
            code = (code << 1) | u32::from((byte >> shift) & 1);
            len += 1;
            if len > MAX_LEN {
                return Err(HuffmanError);
            }
            let idx = code.wrapping_sub(t.first[len]);
            if code >= t.first[len] && idx < t.count[len] {
                let sym = t.symbols[t.offset[len] as usize + idx as usize];
                if sym == EOS {
                    return Err(HuffmanError);
                }
                dst.push(sym as u8);
                code = 0;
                len = 0;
            }
        }
    }
    // Padding: at most seven bits, all ones (the start of EOS).
    if len > 7 || code != (1u32 << len) - 1 {
        return Err(HuffmanError);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(s: &str) -> Vec<u8> {
        let s: String = s.split_whitespace().collect();
        (0..s.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn decodes_the_examples_of_rfc_7541_appendix_c4() {
        for (code, text) in [
            ("f1e3 c2e5 f23a 6ba0 ab90 f4ff", "www.example.com"),
            ("a8eb 1064 9cbf", "no-cache"),
            ("25a8 49e9 5ba9 7d7f", "custom-key"),
            ("25a8 49e9 5bb8 e8b4 bf", "custom-value"),
            ("6402", "302"),
            ("aec3 771a 4b", "private"),
            (
                "d07a be94 1054 d444 a820 0595 040b 8166 e082 a62d 1bff",
                "Mon, 21 Oct 2013 20:13:21 GMT",
            ),
        ] {
            let mut out = Vec::new();
            decode(&hex(code), &mut out).unwrap();
            assert_eq!(out, text.as_bytes());
        }
    }

    #[test]
    fn the_code_is_complete_and_canonical() {
        // Kraft's equality: a complete prefix code.
        let sum: u64 = LENGTHS
            .iter()
            .map(|&l| 1u64 << (MAX_LEN - l as usize))
            .sum();
        assert_eq!(sum, 1u64 << MAX_LEN);
        // Spot checks against RFC 7541 Appendix B.
        let code_of = |s: u16| {
            let l = LENGTHS[s as usize] as usize;
            let t = &TABLES;
            let pos = (t.offset[l]..t.offset[l] + t.count[l] as u16)
                .position(|i| t.symbols[i as usize] == s)
                .unwrap();
            t.first[l] + pos as u32
        };
        assert_eq!(code_of(b'0' as u16), 0x0);
        assert_eq!(code_of(b' ' as u16), 0x14);
        assert_eq!(code_of(b'a' as u16), 0x3);
        assert_eq!(code_of(0), 0x1ff8);
        assert_eq!(code_of(EOS), 0x3fff_ffff);
    }

    #[test]
    fn refuses_bad_padding_and_the_end_of_string_symbol() {
        let mut out = Vec::new();
        // '0' is 00000; padding of three zeros is not made of ones.
        assert_eq!(decode(&[0b0000_0000], &mut out), Err(HuffmanError));
        // A whole byte of ones is padding longer than seven bits.
        assert_eq!(decode(&[0b0000_0111, 0xff], &mut out), Err(HuffmanError));
        // The end-of-string symbol: thirty ones.
        assert_eq!(
            decode(&[0xff, 0xff, 0xff, 0xfc], &mut out),
            Err(HuffmanError)
        );
        out.clear();
        // '0' then three ones of padding.
        decode(&[0b0000_0111], &mut out).unwrap();
        assert_eq!(out, b"0");
        out.clear();
        decode(&[], &mut out).unwrap();
        assert!(out.is_empty());
    }
}
