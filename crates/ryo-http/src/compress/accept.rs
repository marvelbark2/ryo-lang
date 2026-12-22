//! What a request's `Accept-Encoding` allows, and the choice from it
//! (RFC 9110 §12.5.3).

use std::fmt;

use crate::api::Headers;

/// A content coding this module can apply.
///
/// The order is the server's preference, the one that decides between codings
/// the client likes equally (see the figures on the page of
/// [`compress`](super)).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Coding {
    /// `zstd` (RFC 8878).
    Zstd,
    /// `gzip` (RFC 1952), which a request may also call `x-gzip`.
    Gzip,
    /// `br` (RFC 7932).
    Brotli,
}

impl Coding {
    /// Every coding, the most preferred first.
    pub const ALL: [Coding; 3] = [Coding::Zstd, Coding::Gzip, Coding::Brotli];

    /// The coding's name in `Content-Encoding` and `Accept-Encoding`.
    pub const fn token(self) -> &'static str {
        match self {
            Coding::Zstd => "zstd",
            Coding::Gzip => "gzip",
            Coding::Brotli => "br",
        }
    }

    const fn index(self) -> usize {
        match self {
            Coding::Zstd => 0,
            Coding::Gzip => 1,
            Coding::Brotli => 2,
        }
    }

    /// The coding a request names, without regard to case.
    fn named(token: &[u8]) -> Option<Coding> {
        if token.eq_ignore_ascii_case(b"x-gzip") {
            // RFC 9110 §8.4.1.3: the same coding.
            return Some(Coding::Gzip);
        }
        Coding::ALL
            .into_iter()
            .find(|c| token.eq_ignore_ascii_case(c.token().as_bytes()))
    }
}

impl fmt::Display for Coding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.token())
    }
}

/// A weight in thousandths, 0 to 1000; 0 is "not acceptable".
type Weight = u16;

/// What a request accepts, read from its `Accept-Encoding` fields.
///
/// Small and `Copy`, so it can be read while the request head is borrowed and
/// used once the response is ready.
///
/// How the fields are read:
///
/// - Several fields are one list, in order (RFC 9110 §5.3). `GZIP` names the
///   same coding as `gzip`. Empty list members are skipped, and a coding this
///   module does not have (`deflate`) is ignored.
/// - No field, an empty one, or one that breaks the grammar anywhere gives no
///   coding at all. A field is taken whole or not at all, because what a
///   broken member meant to exclude cannot be known. A weight has at most
///   three decimals and is not over 1.
/// - A coding named twice gets the lower of its weights.
/// - `*` stands for whatever the fields do not name, `identity` included.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AcceptEncoding {
    /// By [`Coding::index`]; `None` when not named.
    codings: [Option<Weight>; 3],
    identity: Option<Weight>,
    any: Option<Weight>,
}

impl AcceptEncoding {
    /// Accepts no coding, as a request without the field.
    ///
    /// The web runtime passes this instead of the request's fields to send a
    /// response uncoded whatever the client accepts, for a page whose length
    /// must not depend on a secret (see "Secrets" on the page of
    /// [`compress`](super)). The response still gets its `Vary` and weak
    /// `ETag`, so the choice does not show in the head's shape.
    pub const NONE: AcceptEncoding = AcceptEncoding {
        codings: [None; 3],
        identity: None,
        any: None,
    };

    /// Reads the `Accept-Encoding` fields of a request.
    pub fn from_headers(headers: &Headers<'_>) -> AcceptEncoding {
        AcceptEncoding::from_fields(headers.get_all("accept-encoding"))
    }

    /// Reads the values of the `Accept-Encoding` fields, in the order they
    /// were received.
    pub fn from_fields<'a>(fields: impl IntoIterator<Item = &'a [u8]>) -> AcceptEncoding {
        let mut accept = AcceptEncoding::NONE;
        for field in fields {
            for member in field.split(|&b| b == b',') {
                let member = trim(member);
                if member.is_empty() {
                    continue;
                }
                if accept.add(member).is_none() {
                    return AcceptEncoding::NONE;
                }
            }
        }
        accept
    }

    /// Adds one list member; `None` if it breaks the grammar.
    fn add(&mut self, member: &[u8]) -> Option<()> {
        let (name, weight) = match member.iter().position(|&b| b == b';') {
            None => (member, 1000),
            Some(at) => (trim(&member[..at]), parse_weight(trim(&member[at + 1..]))?),
        };
        // `*` is a token character, so it passes here too.
        if !is_token(name) {
            return None;
        }
        let slot = if name == b"*" {
            &mut self.any
        } else if name.eq_ignore_ascii_case(b"identity") {
            &mut self.identity
        } else if let Some(coding) = Coding::named(name) {
            &mut self.codings[coding.index()]
        } else {
            return Some(());
        };
        *slot = Some(slot.map_or(weight, |old| old.min(weight)));
        Some(())
    }

    /// The coding to use, or `None` to send the body as it is.
    ///
    /// The highest weight wins. Between equal weights a coding goes before
    /// `identity`, a coding the client named goes before one that only `*`
    /// admits, and then the order of [`Coding::ALL`] decides. `identity` that
    /// is named neither itself nor by `*` is acceptable, but has no weight to
    /// compete with. When nothing is acceptable, `identity` included, the
    /// answer is `None` as well: an uncoded response serves the client better
    /// than an error.
    pub fn choose(&self) -> Option<Coding> {
        let mut best: Option<(Weight, bool, Coding)> = None;
        for coding in Coding::ALL {
            let named = self.codings[coding.index()];
            let weight = named.or(self.any).unwrap_or(0);
            let named = named.is_some();
            if weight > 0 && best.is_none_or(|(w, n, _)| (weight, named) > (w, n)) {
                best = Some((weight, named, coding));
            }
        }
        let (weight, _, coding) = best?;
        let identity = self.identity.or(self.any).unwrap_or(0);
        (weight >= identity).then_some(coding)
    }
}

/// `OWS` of RFC 9110 §5.6.3 removed from both ends.
pub(super) fn trim(mut s: &[u8]) -> &[u8] {
    while let [b' ' | b'\t', rest @ ..] = s {
        s = rest;
    }
    while let [rest @ .., b' ' | b'\t'] = s {
        s = rest;
    }
    s
}

/// `token` of RFC 9110 §5.6.2.
fn is_token(s: &[u8]) -> bool {
    !s.is_empty()
        && s.iter()
            .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(b))
}

/// `"q=" qvalue` of RFC 9110 §12.4.2, in thousandths.
fn parse_weight(s: &[u8]) -> Option<Weight> {
    let [b'q' | b'Q', b'=', value @ ..] = s else {
        return None;
    };
    let (whole, decimals) = match value {
        [whole @ (b'0' | b'1')] => (*whole, &[][..]),
        [whole @ (b'0' | b'1'), b'.', decimals @ ..] if decimals.len() <= 3 => (*whole, decimals),
        _ => return None,
    };
    let mut weight = Weight::from(whole - b'0') * 1000;
    let mut unit = 100;
    for &d in decimals {
        if !d.is_ascii_digit() {
            return None;
        }
        weight += Weight::from(d - b'0') * unit;
        unit /= 10;
    }
    (weight <= 1000).then_some(weight)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weights_follow_the_grammar() {
        for (text, weight) in [
            ("q=0", 0),
            ("q=0.", 0),
            ("q=0.0", 0),
            ("q=0.000", 0),
            ("q=0.001", 1),
            ("q=0.01", 10),
            ("q=0.5", 500),
            ("Q=0.123", 123),
            ("q=1", 1000),
            ("q=1.", 1000),
            ("q=1.000", 1000),
        ] {
            assert_eq!(parse_weight(text.as_bytes()), Some(weight), "{text}");
        }
        for text in [
            "", "q", "q=", "q=2", "q=1.001", "q=0.0001", "q=.5", "q=-1", "q= 1", "q =1", "q=0,5",
            "q=0.5x", "q=1e0", "x=1", "q=\"1\"", "q=00",
        ] {
            assert_eq!(parse_weight(text.as_bytes()), None, "{text}");
        }
    }

    #[test]
    fn trimming_takes_blanks_only() {
        assert_eq!(trim(b" \t a b\t "), b"a b");
        assert_eq!(trim(b"  "), b"");
        assert_eq!(trim(b"\x0ba"), b"\x0ba");
    }

    #[test]
    fn the_table_and_the_indexes_agree() {
        for (i, coding) in Coding::ALL.into_iter().enumerate() {
            assert_eq!(coding.index(), i);
            assert_eq!(Coding::named(coding.token().as_bytes()), Some(coding));
        }
        assert!(Coding::ALL.is_sorted());
    }
}
