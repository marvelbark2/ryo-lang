//! Templates: expected bytes with holes, and text with variables.
//!
//! §1.3 makes a response observable down to its bytes, apart from what it
//! leaves to the implementation, and leaves some values unspecified
//! (generated keys, the random source). An expectation is therefore exact bytes with *holes*
//! where such a value stands:
//!
//! | Written | Means |
//! |---|---|
//! | `{{*}}` | Any run of bytes, possibly empty. Not kept |
//! | `{{?name}}` | Any run of bytes, kept in the variable `name` for later steps |
//! | `{{name}}` | Exactly the bytes of the variable `name`, bound by an earlier capture |
//! | `{{{}}` | The two characters `{{` |
//!
//! Everything else is literal. A name is a lower-case ASCII letter or `_`,
//! then lower-case letters, digits and `_`.
//!
//! **Matching.** Variables are replaced first. What remains is literals and
//! holes; each hole takes the shortest run that lets the rest match, from left
//! to right. With only "match anything" holes, placing each literal at its
//! leftmost possible position finds a match whenever one exists, so the
//! matcher is linear: one prefix check, one suffix check and one `memmem`
//! search per inner literal. Captures are the runs their holes took.
//!
//! A template used to *build* a request (a target, a header value, a body)
//! may hold variables and `{{{}}` but no hole.

use std::collections::BTreeMap;
use std::fmt;

/// The variables of a running script: names bound by captures, with the
/// bytes they captured.
pub type Vars = BTreeMap<String, Vec<u8>>;

/// One piece of a template.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Piece {
    Literal(Vec<u8>),
    Any,
    Capture(String),
    Var(String),
}

/// Expected bytes with holes; see the [module documentation](self).
#[derive(Clone, PartialEq, Eq)]
pub struct Template {
    pieces: Vec<Piece>,
}

/// Why a template could not be read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TemplateError(String);

impl fmt::Display for TemplateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for TemplateError {}

/// Why a match could not be attempted (as opposed to a plain mismatch).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MatchError {
    /// The template names a variable that no earlier step bound. The loader
    /// rules this out for templates of a case, so it signals a defect.
    Unbound(String),
}

impl fmt::Display for MatchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MatchError::Unbound(name) => write!(f, "variable `{name}` is not bound"),
        }
    }
}

fn is_name(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some('a'..='z' | '_'))
        && chars.all(|c| matches!(c, 'a'..='z' | '0'..='9' | '_'))
}

impl Template {
    /// Reads a template written with the notation of the
    /// [module documentation](self).
    ///
    /// # Errors
    ///
    /// An unterminated `{{`, or a hole whose inside is not `*`, `?name`,
    /// `name` or `{`.
    pub fn parse(text: &str) -> Result<Template, TemplateError> {
        let mut pieces: Vec<Piece> = Vec::new();
        let mut literal: Vec<u8> = Vec::new();
        let mut rest = text;
        while let Some(open) = rest.find("{{") {
            literal.extend_from_slice(&rest.as_bytes()[..open]);
            let after = &rest[open + 2..];
            let Some(close) = after.find("}}") else {
                return Err(TemplateError(format!(
                    "`{{{{` at byte {} has no closing `}}}}` (write `{{{{{{}}}}` for a literal `{{{{`)",
                    text.len() - rest.len() + open
                )));
            };
            // `{{{}}`: the inside is `{`, and the closing `}}` follows it.
            let inside = &after[..close];
            let piece = match inside {
                "{" => None,
                "*" => Some(Piece::Any),
                _ if inside.strip_prefix('?').is_some_and(is_name) => {
                    Some(Piece::Capture(inside[1..].to_owned()))
                }
                _ if is_name(inside) => Some(Piece::Var(inside.to_owned())),
                _ => {
                    return Err(TemplateError(format!(
                        "`{{{{{inside}}}}}` is not a hole: write `{{{{*}}}}`, `{{{{?name}}}}`, `{{{{name}}}}` or `{{{{{{}}}}`"
                    )));
                }
            };
            match piece {
                None => literal.extend_from_slice(b"{{"),
                Some(p) => {
                    if !literal.is_empty() {
                        pieces.push(Piece::Literal(std::mem::take(&mut literal)));
                    }
                    pieces.push(p);
                }
            }
            rest = &after[close + 2..];
        }
        literal.extend_from_slice(rest.as_bytes());
        if !literal.is_empty() {
            pieces.push(Piece::Literal(literal));
        }
        Ok(Template { pieces })
    }

    /// A template that matches exactly `bytes`.
    #[must_use]
    pub fn exact(bytes: impl Into<Vec<u8>>) -> Template {
        let bytes = bytes.into();
        Template {
            pieces: if bytes.is_empty() {
                Vec::new()
            } else {
                vec![Piece::Literal(bytes)]
            },
        }
    }

    /// Whether the template holds a hole (`{{*}}` or a capture).
    #[must_use]
    pub fn has_holes(&self) -> bool {
        self.pieces
            .iter()
            .any(|p| matches!(p, Piece::Any | Piece::Capture(_)))
    }

    /// The names the template captures, in order.
    pub fn captures(&self) -> impl Iterator<Item = &str> {
        self.pieces.iter().filter_map(|p| match p {
            Piece::Capture(n) => Some(n.as_str()),
            _ => None,
        })
    }

    /// The variables the template reads, in order.
    pub fn variables(&self) -> impl Iterator<Item = &str> {
        self.pieces.iter().filter_map(|p| match p {
            Piece::Var(n) => Some(n.as_str()),
            _ => None,
        })
    }

    /// The bytes the template stands for, with variables replaced. Holes
    /// produce nothing; callers use this only for templates without holes.
    ///
    /// # Errors
    ///
    /// [`MatchError::Unbound`] for a variable not in `vars`.
    pub fn render(&self, vars: &Vars) -> Result<Vec<u8>, MatchError> {
        let mut out = Vec::new();
        for p in &self.pieces {
            match p {
                Piece::Literal(b) => out.extend_from_slice(b),
                Piece::Var(n) => out
                    .extend_from_slice(vars.get(n).ok_or_else(|| MatchError::Unbound(n.clone()))?),
                Piece::Any | Piece::Capture(_) => {}
            }
        }
        Ok(out)
    }

    /// The template with its variables replaced by their bytes; holes stay.
    ///
    /// # Errors
    ///
    /// [`MatchError::Unbound`] for a variable not in `vars`.
    pub fn resolve(&self, vars: &Vars) -> Result<Template, MatchError> {
        let mut pieces: Vec<Piece> = Vec::new();
        for p in &self.pieces {
            let piece = match p {
                Piece::Var(n) => Piece::Literal(
                    vars.get(n)
                        .ok_or_else(|| MatchError::Unbound(n.clone()))?
                        .clone(),
                ),
                other => other.clone(),
            };
            match (pieces.last_mut(), piece) {
                (Some(Piece::Literal(prev)), Piece::Literal(b)) => prev.extend_from_slice(&b),
                (_, Piece::Literal(b)) if b.is_empty() => {}
                (_, piece) => pieces.push(piece),
            }
        }
        Ok(Template { pieces })
    }

    /// Matches `actual` against the template. `Ok(Some(captures))` on a
    /// match, with each captured name and the bytes its hole took;
    /// `Ok(None)` on a mismatch.
    ///
    /// # Errors
    ///
    /// [`MatchError::Unbound`] for a variable not in `vars`.
    pub fn matches(&self, actual: &[u8], vars: &Vars) -> Result<Option<Vars>, MatchError> {
        // Resolve variables, merging adjacent literals, so that what is left
        // alternates literals and holes.
        let mut literals: Vec<Vec<u8>> = vec![Vec::new()];
        let mut holes: Vec<Option<&str>> = Vec::new();
        for p in &self.pieces {
            match p {
                Piece::Literal(b) => literals
                    .last_mut()
                    .expect("never empty")
                    .extend_from_slice(b),
                Piece::Var(n) => literals
                    .last_mut()
                    .expect("never empty")
                    .extend_from_slice(vars.get(n).ok_or_else(|| MatchError::Unbound(n.clone()))?),
                Piece::Any => {
                    holes.push(None);
                    literals.push(Vec::new());
                }
                Piece::Capture(n) => {
                    holes.push(Some(n));
                    literals.push(Vec::new());
                }
            }
        }
        let mut captured = Vars::new();
        let first = &literals[0];
        if holes.is_empty() {
            return Ok((actual == first.as_slice()).then_some(captured));
        }
        let last = &literals[literals.len() - 1];
        if actual.len() < first.len() + last.len()
            || !actual.starts_with(first)
            || !actual.ends_with(last)
        {
            return Ok(None);
        }
        let end = actual.len() - last.len();
        let mut pos = first.len();
        for (i, hole) in holes.iter().enumerate() {
            let next = &literals[i + 1];
            let at = if i + 1 == holes.len() {
                end
            } else {
                match memchr::memmem::find(&actual[pos..end], next) {
                    Some(offset) => pos + offset,
                    None => return Ok(None),
                }
            };
            if let Some(name) = hole {
                captured.insert((*name).to_owned(), actual[pos..at].to_vec());
            }
            pos = if i + 1 == holes.len() {
                end
            } else {
                at + next.len()
            };
        }
        Ok(Some(captured))
    }

    /// The template as written, for messages.
    #[must_use]
    pub fn display(&self) -> String {
        let mut out = String::new();
        for p in &self.pieces {
            match p {
                Piece::Literal(b) => {
                    out.push_str(&String::from_utf8_lossy(b).replace("{{", "{{{}}"))
                }
                Piece::Any => out.push_str("{{*}}"),
                Piece::Capture(n) => {
                    out.push_str("{{?");
                    out.push_str(n);
                    out.push_str("}}");
                }
                Piece::Var(n) => {
                    out.push_str("{{");
                    out.push_str(n);
                    out.push_str("}}");
                }
            }
        }
        out
    }
}

impl fmt::Debug for Template {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Template({:?})", self.display())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(t: &str, actual: &str) -> Option<Vec<(String, String)>> {
        Template::parse(t)
            .unwrap()
            .matches(actual.as_bytes(), &Vars::new())
            .unwrap()
            .map(|c| {
                c.into_iter()
                    .map(|(k, v)| (k, String::from_utf8(v).unwrap()))
                    .collect()
            })
    }

    #[test]
    fn literal_templates_match_exactly() {
        assert!(m("abc", "abc").is_some());
        assert!(m("abc", "abcd").is_none());
        assert!(m("", "").is_some());
        assert!(m("", "x").is_none());
    }

    #[test]
    fn holes_take_the_shortest_run_from_the_left() {
        assert_eq!(
            m("a{{?x}}b{{?y}}", "a1b2b3").unwrap(),
            vec![("x".into(), "1".into()), ("y".into(), "2b3".into())]
        );
        assert_eq!(m("{{?x}}", "").unwrap(), vec![("x".into(), String::new())]);
        assert!(
            m("a{{*}}a", "a").is_none(),
            "prefix and suffix may not overlap"
        );
        assert!(m("a{{*}}a", "aa").is_some());
        assert_eq!(
            m(
                r#"{"id":"{{?id}}","title":"{{*}}"}"#,
                r#"{"id":"issue_01","title":"Leak"}"#
            )
            .unwrap(),
            vec![("id".into(), "issue_01".into())]
        );
        assert!(m("x{{*}}y{{*}}z", "x--z").is_none());
    }

    #[test]
    fn variables_must_equal_their_bytes() {
        let t = Template::parse("/issues/{{id}}").unwrap();
        let mut vars = Vars::new();
        assert_eq!(
            t.matches(b"/issues/7", &vars),
            Err(MatchError::Unbound("id".into()))
        );
        vars.insert("id".into(), b"7".to_vec());
        assert!(t.matches(b"/issues/7", &vars).unwrap().is_some());
        assert!(t.matches(b"/issues/8", &vars).unwrap().is_none());
        assert_eq!(t.render(&vars).unwrap(), b"/issues/7");
    }

    #[test]
    fn escapes_and_errors() {
        let t = Template::parse("a{{{}}b").unwrap();
        assert!(!t.has_holes());
        assert!(t.matches(b"a{{b", &Vars::new()).unwrap().is_some());
        assert_eq!(t.display(), "a{{{}}b");
        assert!(Template::parse("a{{b").is_err());
        assert!(Template::parse("{{Bad}}").is_err());
        assert!(Template::parse("{{? x}}").is_err());
        assert!(Template::parse("{{}}").is_err());
        assert!(Template::parse("}} alone is literal").is_ok());
    }

    #[test]
    fn exact_templates_match_bytes_that_look_like_holes() {
        let t = Template::exact(b"{{*}}".to_vec());
        assert!(t.matches(b"{{*}}", &Vars::new()).unwrap().is_some());
        assert!(t.matches(b"x", &Vars::new()).unwrap().is_none());
    }
}
