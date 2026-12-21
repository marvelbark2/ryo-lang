//! Comparison of observations with expectations: the header normalisation,
//! the multiset assignment and the response match that the documentation of
//! `case::run` describes. The ignore list of header fields is shared with the
//! loader, which refuses expectations on those fields.
//!
//! Every template is matched through [`matched`], which treats a variable
//! that is not bound as a defect of this crate rather than a mismatch.
//!
//! The assignment uses Kuhn's augmenting paths: O(n·m) template matches to
//! build the compatibility lists, then O(n²·m) steps. Templates that capture
//! are placed first by a search over their candidates (usually one each: a
//! candidate must have the expected field name), and every complete placement
//! is tried, so that a capture taking an observation another expectation
//! needs cannot fail a match that exists, and a capture whose value depends
//! on which of two fitting observations it takes is reported as ambiguous
//! rather than decided by the order of the observations.

use std::fmt::Write as _;

use super::model::ResponseExpect;
use super::template::{MatchError, Template, Vars};

/// The payload of a panic that reports a defect of this crate, not of the
/// implementation under test: the runner met a template naming a variable
/// that is not bound, which the loader rules out (see `case::load`, "When a
/// capture binds"). The runner's guard reports it as
/// [`super::Outcome::DriverFailed`] with a message that says so, never as a
/// mismatch of the implementation.
#[derive(Debug)]
pub(crate) struct Defect(pub(crate) String);

fn defect(e: &MatchError, t: &Template) -> ! {
    std::panic::panic_any(Defect(format!(
        "{e} in `{}`, which the loader promised bound",
        t.display()
    )))
}

/// Matches `actual` against `t`: the captures on a match, `None` on a
/// mismatch. Every template the runner matches goes through here.
///
/// # Panics
///
/// With a [`Defect`] if `t` names a variable `vars` does not bind.
pub(crate) fn matched(t: &Template, actual: &[u8], vars: &Vars) -> Option<Vars> {
    t.matches(actual, vars).unwrap_or_else(|e| defect(&e, t))
}

/// The bytes `t` stands for, with its variables replaced (for templates the
/// runner sends, which hold no hole).
///
/// # Panics
///
/// With a [`Defect`] if `t` names a variable `vars` does not bind.
pub(crate) fn rendered(t: &Template, vars: &Vars) -> Vec<u8> {
    t.render(vars).unwrap_or_else(|e| defect(&e, t))
}

/// `t` with its variables replaced and its holes kept.
///
/// # Panics
///
/// With a [`Defect`] if `t` names a variable `vars` does not bind.
pub(crate) fn resolved(t: &Template, vars: &Vars) -> Template {
    t.resolve(vars).unwrap_or_else(|e| defect(&e, t))
}

/// The observable header fields of a response: names in lower case, the
/// ignored fields removed, and every `Vary` field in one form (see
/// [`vary_members`]).
pub(crate) fn normalise_headers(headers: &[(String, String)]) -> Vec<(String, String)> {
    let mut out = Vec::with_capacity(headers.len());
    for (name, value) in headers {
        let name = name.to_ascii_lowercase();
        if super::load::ignored_header(&name).is_some() {
            continue;
        }
        if name == "vary" {
            if let Some(members) = vary_members(value) {
                out.push((name, members));
            }
            continue;
        }
        out.push((name, value.clone()));
    }
    out
}

/// The members of a `Vary` value as compared: split at `,`, trimmed, empty
/// members and `Accept-Encoding` (which compression adds, §13.4) dropped,
/// and joined with `, `; `None` when no member is left. The same form
/// whether or not the response was compressed, so that one expectation
/// holds for both (§1.3 leaves compression to the implementation).
pub(crate) fn vary_members(value: &str) -> Option<String> {
    let kept: Vec<&str> = value
        .split(',')
        .map(str::trim)
        .filter(|t| !t.is_empty() && !t.eq_ignore_ascii_case("accept-encoding"))
        .collect();
    (!kept.is_empty()).then(|| kept.join(", "))
}

/// A perfect assignment of the `n` expectations to distinct observations of
/// `m` (with `exact`, `n == m` as well), or `None`. `compat(i, j)` says
/// whether expectation `i` accepts observation `j`.
pub(crate) fn assign(
    n: usize,
    m: usize,
    exact: bool,
    compat: impl Fn(usize, usize) -> bool,
) -> Option<Vec<usize>> {
    if n > m || (exact && n != m) {
        return None;
    }
    let edges: Vec<Vec<usize>> = (0..n)
        .map(|i| (0..m).filter(|&j| compat(i, j)).collect())
        .collect();
    let mut owner: Vec<Option<usize>> = vec![None; m];
    fn augment(
        i: usize,
        edges: &[Vec<usize>],
        owner: &mut [Option<usize>],
        seen: &mut [bool],
    ) -> bool {
        for &j in &edges[i] {
            if !seen[j] {
                seen[j] = true;
                if owner[j].is_none_or(|k| augment(k, edges, owner, seen)) {
                    owner[j] = Some(i);
                    return true;
                }
            }
        }
        false
    }
    for i in 0..n {
        let mut seen = vec![false; m];
        if !augment(i, &edges, &mut owner, &mut seen) {
            return None;
        }
    }
    let mut out = vec![0; n];
    for (j, o) in owner.iter().enumerate() {
        if let Some(i) = o {
            out[*i] = j;
        }
    }
    Some(out)
}

/// Why [`match_multiset`] found no match.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Unmatched {
    /// No assignment of the expectations to the observations holds.
    NoAssignment,
    /// Assignments hold that capture different values; the message says
    /// which variable and the values it could take.
    Ambiguous(String),
}

/// How many complete placements of the capturing templates
/// [`match_multiset`] tries before it gives up deciding their captures.
const PLACEMENTS: usize = 10_000;

/// Matches `expected` against `actual` as multisets (see the module
/// documentation). With `exact`, every observation must be matched. Returns
/// the captures, which are the same in every assignment that holds.
pub(crate) fn match_multiset<E, A>(
    expected: &[E],
    actual: &[A],
    exact: bool,
    vars: &Vars,
    captures: impl Fn(&E) -> bool,
    try_match: impl Fn(&E, &A, &Vars) -> Option<Vars>,
) -> Result<Vars, Unmatched> {
    if expected.len() > actual.len() || (exact && expected.len() != actual.len()) {
        return Err(Unmatched::NoAssignment);
    }
    let (capturing, rest): (Vec<usize>, Vec<usize>) =
        (0..expected.len()).partition(|&i| captures(&expected[i]));
    let mut search = Placement {
        expected,
        actual,
        exact,
        try_match: &try_match,
        capturing: &capturing,
        rest: &rest,
        used: vec![false; actual.len()],
        found: None,
        tried: 0,
    };
    search.place(0, vars, &Vars::new())?;
    search.found.ok_or(Unmatched::NoAssignment)
}

/// The search of [`match_multiset`] over the observations each capturing
/// template could take.
struct Placement<'a, E, A, F> {
    expected: &'a [E],
    actual: &'a [A],
    exact: bool,
    try_match: &'a F,
    capturing: &'a [usize],
    rest: &'a [usize],
    used: Vec<bool>,
    /// The captures of the first complete assignment found.
    found: Option<Vars>,
    tried: usize,
}

impl<E, A, F> Placement<'_, E, A, F>
where
    F: Fn(&E, &A, &Vars) -> Option<Vars>,
{
    /// Places capturing template `k` and the ones after it; at the end,
    /// assigns the other expectations to the observations left. Stops with
    /// an error as soon as two assignments capture different values.
    fn place(&mut self, k: usize, bound: &Vars, caught: &Vars) -> Result<(), Unmatched> {
        if k == self.capturing.len() {
            self.tried += 1;
            if self.tried > PLACEMENTS {
                return Err(Unmatched::Ambiguous(format!(
                    "the captures can be placed in more than {PLACEMENTS} ways; make the \
                     capturing expectations more specific"
                )));
            }
            let free: Vec<usize> = (0..self.actual.len()).filter(|&j| !self.used[j]).collect();
            let holds = assign(self.rest.len(), free.len(), self.exact, |i, j| {
                (self.try_match)(&self.expected[self.rest[i]], &self.actual[free[j]], bound)
                    .is_some()
            })
            .is_some();
            if holds {
                match &self.found {
                    None => self.found = Some(caught.clone()),
                    Some(first) if first != caught => {
                        return Err(Unmatched::Ambiguous(ambiguity(first, caught)));
                    }
                    Some(_) => {}
                }
            }
            return Ok(());
        }
        let e = &self.expected[self.capturing[k]];
        for j in 0..self.actual.len() {
            if self.used[j] {
                continue;
            }
            let Some(c) = (self.try_match)(e, &self.actual[j], bound) else {
                continue;
            };
            let mut next_bound = bound.clone();
            next_bound.extend(c.clone());
            let mut next_caught = caught.clone();
            next_caught.extend(c);
            self.used[j] = true;
            let r = self.place(k + 1, &next_bound, &next_caught);
            self.used[j] = false;
            r?;
        }
        Ok(())
    }
}

/// Describes the first variable that two sets of captures bind differently.
fn ambiguity(a: &Vars, b: &Vars) -> String {
    let differing = a
        .iter()
        .find(|(k, v)| b.get(*k) != Some(*v))
        .map(|(k, _)| k.as_str())
        .or_else(|| b.keys().find(|k| !a.contains_key(*k)).map(String::as_str))
        .unwrap_or("?");
    let value = |v: &Vars| {
        v.get(differing)
            .map_or_else(|| "nothing".to_owned(), |b| show(b))
    };
    format!(
        "the capture `{{{{?{differing}}}}}` is ambiguous: it fits {} and {}, and which one it \
         takes would depend on the order of what was observed",
        value(a),
        value(b)
    )
}

/// Matches expected header fields against observable ones.
fn match_headers(
    expected: &[(String, Template)],
    actual: &[(String, String)],
    exact: bool,
    vars: &Vars,
) -> Result<Vars, Unmatched> {
    match_multiset(
        expected,
        actual,
        exact,
        vars,
        |(_, t)| t.captures().next().is_some(),
        |(n, t), (an, av), vars| {
            if n == an {
                matched(t, av.as_bytes(), vars)
            } else {
                None
            }
        },
    )
}

/// A response as observed, for comparison.
pub(crate) struct Observed<'a> {
    pub(crate) status: u16,
    pub(crate) headers: &'a [(String, String)],
    /// `None` for a connection whose body arrives as chunks.
    pub(crate) body: Option<&'a [u8]>,
}

/// Compares a response with an expectation. On success, the captures; on
/// failure, one message for each part that differs. Every part is matched
/// against `vars`, the variables bound before the expectation: what one part
/// captures is bound only after the whole expectation (the loader refuses a
/// use of it within the expectation).
pub(crate) fn match_response(
    expect: &ResponseExpect,
    seen: &Observed<'_>,
    vars: &Vars,
) -> Result<Vars, Vec<String>> {
    let headers = normalise_headers(seen.headers);
    let mut problems = Vec::new();
    let mut caught = Vars::new();
    if let Some(s) = expect.status
        && s != seen.status
    {
        problems.push(format!("status: expected {s}, got {}", seen.status));
    }
    let list = |h: &[(String, String)]| {
        let mut v: Vec<String> = h.iter().map(|(n, v)| format!("{n}: {v}")).collect();
        v.sort();
        v.join(" | ")
    };
    if let Some(exp) = &expect.headers {
        match match_headers(exp, &headers, true, vars) {
            Ok(c) => caught.extend(c),
            Err(Unmatched::Ambiguous(why)) => problems.push(format!("headers: {why}")),
            Err(Unmatched::NoAssignment) => problems.push(format!(
                "headers: expected exactly [{}], got [{}]",
                exp.iter()
                    .map(|(n, t)| format!("{n}: {}", t.display()))
                    .collect::<Vec<_>>()
                    .join(" | "),
                list(&headers)
            )),
        }
    }
    if !expect.headers_include.is_empty() {
        match match_headers(&expect.headers_include, &headers, false, vars) {
            Ok(c) => caught.extend(c),
            Err(Unmatched::Ambiguous(why)) => problems.push(format!("headers: {why}")),
            Err(Unmatched::NoAssignment) => problems.push(format!(
                "headers: expected to include [{}], got [{}]",
                expect
                    .headers_include
                    .iter()
                    .map(|(n, t)| format!("{n}: {}", t.display()))
                    .collect::<Vec<_>>()
                    .join(" | "),
                list(&headers)
            )),
        }
    }
    for name in &expect.headers_absent {
        if headers.iter().any(|(n, _)| n == name) {
            problems.push(format!(
                "headers: `{name}` must be absent, got [{}]",
                list(&headers)
            ));
        }
    }
    if let Some(t) = &expect.body {
        match seen.body {
            None => problems.push(
                "body: this connection's body arrives later; compare it with expect_body"
                    .to_owned(),
            ),
            Some(b) => match matched(t, b, vars) {
                Some(c) => caught.extend(c),
                None => problems.push(format!(
                    "body: expected {}, got {}",
                    quote(&t.display()),
                    show(b)
                )),
            },
        }
    }
    if problems.is_empty() {
        Ok(caught)
    } else {
        Err(problems)
    }
}

/// How many bytes of a value [`show`] and [`excerpt`] print.
pub(crate) const LIMIT: usize = 2_000;

/// Bytes for a human reader (a mismatch, a report): text as a quoted,
/// escaped string; anything else as hex. Long values are cut, saying how
/// much is left out, so this is never used where values are compared; see
/// [`show_full`].
pub(crate) fn show(bytes: &[u8]) -> String {
    let cut = bytes.len().min(LIMIT);
    let more = bytes.len() - cut;
    let tail = if more > 0 {
        format!("…({more} more bytes)")
    } else {
        String::new()
    };
    match std::str::from_utf8(bytes) {
        Ok(text) => {
            let mut end = cut;
            while !text.is_char_boundary(end) {
                end -= 1;
            }
            format!("{}{tail}", quote(&text[..end]))
        }
        Err(_) => {
            let hex: String = bytes[..cut].iter().map(|b| format!("{b:02x}")).collect();
            format!("hex:{hex}{tail}")
        }
    }
}

/// Bytes in the same form as [`show`], whole: what a transcript records, so
/// that two observations differ in their transcript lines exactly when they
/// differ (an escape is a function of the bytes, and text and hex cannot be
/// confused: hex is prefixed, text is quoted).
pub(crate) fn show_full(bytes: &[u8]) -> String {
    match std::str::from_utf8(bytes) {
        Ok(text) => quote(text),
        Err(_) => {
            let mut hex = String::with_capacity(4 + 2 * bytes.len());
            hex.push_str("hex:");
            for b in bytes {
                let _ = write!(hex, "{b:02x}");
            }
            hex
        }
    }
}

/// A string quoted with `"` and escaped as Rust's `escape_debug` does.
pub(crate) fn quote(text: &str) -> String {
    format!("\"{}\"", text.escape_debug())
}

/// The parts of two differing lines worth showing: the byte offset of their
/// first difference, and each line, whole if it is short, otherwise cut to a
/// window around that offset with what is left out counted.
pub(crate) fn excerpt(left: &str, right: &str) -> (usize, String, String) {
    const BEFORE: usize = 200;
    let first = left
        .bytes()
        .zip(right.bytes())
        .position(|(a, b)| a != b)
        .unwrap_or_else(|| left.len().min(right.len()));
    let cut = |line: &str| -> String {
        if line.len() <= LIMIT {
            return line.to_owned();
        }
        let mut start = first.saturating_sub(BEFORE).min(line.len());
        while !line.is_char_boundary(start) {
            start -= 1;
        }
        let mut end = (start + LIMIT).min(line.len());
        while !line.is_char_boundary(end) {
            end -= 1;
        }
        let mut out = String::new();
        if start > 0 {
            let _ = write!(out, "…({start} bytes before)");
        }
        out.push_str(&line[start..end]);
        if end < line.len() {
            let _ = write!(out, "…({} more bytes)", line.len() - end);
        }
        out
    };
    (first, cut(left), cut(right))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(list: &[(&str, &str)]) -> Vec<(String, String)> {
        list.iter()
            .map(|(n, v)| ((*n).to_owned(), (*v).to_owned()))
            .collect()
    }

    #[test]
    fn ignored_and_framing_headers_are_removed() {
        let got = normalise_headers(&h(&[
            ("Server", "ryo/1"),
            ("Date", "now"),
            ("X-Ryo-Request-Id", "01j"),
            ("Content-Length", "2"),
            ("Content-Type", "application/json"),
            ("Vary", "Accept-Encoding"),
            ("vary", "Origin, accept-encoding"),
            ("Vary", "Cookie"),
        ]));
        assert_eq!(
            got,
            h(&[
                ("content-type", "application/json"),
                ("vary", "Origin"),
                ("vary", "Cookie")
            ])
        );
    }

    #[test]
    fn vary_has_one_form_with_or_without_compression() {
        let plain = normalise_headers(&h(&[("Vary", "Origin,Cookie")]));
        let compressed = normalise_headers(&h(&[("Vary", "Origin,Cookie,Accept-Encoding")]));
        assert_eq!(plain, h(&[("vary", "Origin, Cookie")]));
        assert_eq!(compressed, plain);
        assert_eq!(
            normalise_headers(&h(&[("Vary", " Origin ,, Cookie ")])),
            plain
        );
        // A `Vary` with no member left is no field at all.
        assert_eq!(normalise_headers(&h(&[("Vary", "")])), h(&[]));
        assert_eq!(normalise_headers(&h(&[("Vary", " , ")])), h(&[]));
    }

    #[test]
    fn assignment_finds_a_matching_whatever_the_order() {
        // Greedy in order would give 0→0 and fail for 1; augmenting fixes it.
        let compat = |i: usize, j: usize| matches!((i, j), (0, 0) | (0, 1) | (1, 0));
        assert_eq!(assign(2, 2, true, compat), Some(vec![1, 0]));
        assert_eq!(assign(2, 3, true, |_, _| true), None);
        assert!(assign(2, 3, false, |_, _| true).is_some());
        assert_eq!(assign(1, 1, true, |_, _| false), None);
        assert_eq!(assign(0, 0, true, |_, _| false), Some(vec![]));
    }

    #[test]
    fn show_cuts_and_escapes() {
        assert_eq!(show(b"a\nb"), "\"a\\nb\"");
        assert_eq!(show(&[0xff, 0x00]), "hex:ff00");
        let long = vec![b'x'; 2_005];
        assert!(show(&long).ends_with("…(5 more bytes)"));
    }

    #[test]
    fn show_full_keeps_every_byte() {
        let mut long = vec![b'x'; 5_000];
        long[4_999] = b'y';
        let shown = show_full(&long);
        assert_eq!(shown.len(), 5_002);
        assert!(shown.ends_with("y\""));
        assert_eq!(show_full(&[0xff, 0x00]), "hex:ff00");
        assert_ne!(show_full(&[b'a'; 3_000]), show_full(&[b'b'; 3_000]));
    }

    #[test]
    fn excerpts_show_the_first_difference() {
        assert_eq!(
            excerpt("abc", "abd"),
            (2, "abc".to_owned(), "abd".to_owned())
        );
        assert_eq!(excerpt("ab", "abc").0, 2);
        let left = format!("{}a{}", "x".repeat(3_000), "z".repeat(3_000));
        let right = format!("{}b{}", "x".repeat(3_000), "z".repeat(3_000));
        let (at, l, r) = excerpt(&left, &right);
        assert_eq!(at, 3_000);
        assert!(l.starts_with("…(2800 bytes before)"), "{l}");
        assert!(l.contains("xa") && r.contains("xb"));
        assert!(l.ends_with("more bytes)") && l.len() < LIMIT + 60);
        // A cut never splits a character.
        let left = format!("{}é{}", "é".repeat(1_500), "a");
        let right = format!("{}é{}", "é".repeat(1_500), "b");
        let (_, l, _) = excerpt(&left, &right);
        assert!(l.contains('é'));
    }

    fn fixed(v: &str) -> Template {
        Template::parse(v).expect("a template")
    }

    fn headers_match(
        expected: &[(&str, &str)],
        actual: &[(&str, &str)],
    ) -> Result<Vars, Unmatched> {
        let e: Vec<(String, Template)> = expected
            .iter()
            .map(|(n, v)| ((*n).to_owned(), fixed(v)))
            .collect();
        let a = h(actual);
        match_multiset(
            &e,
            &a,
            false,
            &Vars::new(),
            |(_, t)| t.captures().next().is_some(),
            |(n, t), (an, av), vars| {
                if n == an {
                    matched(t, av.as_bytes(), vars)
                } else {
                    None
                }
            },
        )
    }

    #[test]
    fn captures_are_placed_so_that_the_rest_matches() {
        let cookies = [("set-cookie", "a=1"), ("set-cookie", "b=2")];
        let rev = [("set-cookie", "b=2"), ("set-cookie", "a=1")];
        for actual in [&cookies[..], &rev[..]] {
            let got = headers_match(&[("set-cookie", "{{?c}}"), ("set-cookie", "a=1")], actual)
                .unwrap_or_else(|_| panic!("matches: {actual:?}"));
            assert_eq!(got.get("c").map(Vec::as_slice), Some(&b"b=2"[..]));
        }
        match headers_match(&[("set-cookie", "{{?c}}")], &cookies) {
            Err(Unmatched::Ambiguous(why)) => {
                assert!(
                    why.contains("{{?c}}") && why.contains("a=1") && why.contains("b=2"),
                    "{why}"
                );
            }
            other => panic!("ambiguous: {other:?}"),
        }
        // Equal values in two fields are not an ambiguity.
        let same = [("set-cookie", "a=1"), ("set-cookie", "a=1")];
        assert!(headers_match(&[("set-cookie", "{{?c}}")], &same).is_ok());
        assert!(matches!(
            headers_match(&[("set-cookie", "{{?c}}"), ("x", "1")], &cookies),
            Err(Unmatched::NoAssignment)
        ));
    }
}
