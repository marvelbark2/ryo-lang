//! The first parameter of a function, as written: what tells functions of
//! one name apart (§4.6(4), §4.6(6)).
//!
//! Two are written with one type if their tokens are equal, the space
//! between them left out, where the name of a type counts as what it stands
//! for, qualified or not, and a type parameter as its place in its list,
//! whatever its bound. What only a comparison of types shows, such as two
//! names of one alias, is found when bodies are checked.

use super::flat::{At, Flat};
use super::standard::{Standard, Written};
use super::table::Item;
use crate::ty::Types;
use rustc_hash::FxHashMap;
use ryo_base::Symbol;
use ryo_sig::ParamForm;
use ryo_syntax::kinds::SyntaxKind;
use ryo_syntax::lex::Lexer;
use ryo_syntax::token::{LexContext, TokenSource};

/// The first parameter of a function.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum First {
    /// There is no parameter.
    Nothing,
    /// The type, by its number in [`Keys`].
    Type(u32),
    /// The type is missing, or names something that is not there; or it is
    /// one that no program can write.
    Unknown,
}

/// One token of a type, or the name of a type in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Part {
    Text(Symbol),
    Type(Item),
    Param(u32),
}

/// What an `UPPER` in a type stands for: a type or a type parameter, or
/// nothing.
type Meaning<'a> = &'a dyn Fn(At) -> Option<Part>;

/// The types that were seen, each with a number.
#[derive(Debug, Default)]
pub(super) struct Keys {
    numbers: FxHashMap<Box<[Part]>, u32>,
    parts: Vec<Part>,
}

impl Keys {
    fn number(&mut self) -> First {
        let next = self.numbers.len() as u32;
        if let Some(&known) = self.numbers.get(&*self.parts) {
            return First::Type(known);
        }
        self.numbers.insert(self.parts.as_slice().into(), next);
        First::Type(next)
    }

    /// The first parameter of the function at a place in a tree. `text` is
    /// that of its file.
    ///
    /// A type with a mistake of its syntax has a number too. It is that of no
    /// whole type, for then its tokens would be one.
    pub(super) fn of_function(
        &mut self,
        flat: &Flat,
        function: At,
        text: &str,
        types: &mut Types,
        meaning: Meaning<'_>,
    ) -> First {
        use SyntaxKind::{COLON, L_PAREN, NEWLINE, PARAM, PARAMS, QUAL_UPPER, R_PAREN};
        let Some(list) = flat.after(function, L_PAREN) else {
            return First::Unknown;
        };
        if flat.kind(list) == R_PAREN {
            return First::Nothing;
        }
        let first = (flat.kind(list) == PARAMS).then(|| flat.children(list).next());
        let first = first.flatten().filter(|&one| flat.kind(one) == PARAM);
        let Some(ty) = first.and_then(|param| flat.after(param, COLON)) else {
            return First::Unknown;
        };
        self.parts.clear();
        let (mut at, end) = (ty, flat.next(ty));
        while at < end {
            let elem = flat.get(at);
            let mut next = at + 1;
            let part = match elem.kind {
                QUAL_UPPER => {
                    next = flat.next(at);
                    // One that breaks off ends in something that is no name.
                    let last = flat.children(at).last();
                    let last = last.filter(|&one| flat.kind(one) == SyntaxKind::UPPER);
                    match last.and_then(meaning) {
                        Some(part) => Some(part),
                        None => return First::Unknown,
                    }
                }
                SyntaxKind::UPPER => match meaning(at) {
                    Some(part) => Some(part),
                    None => return First::Unknown,
                },
                kind if kind.is_token() && kind != NEWLINE => {
                    let word = &text[elem.start as usize..elem.end as usize];
                    Some(Part::Text(types.name(word)))
                }
                _ => None,
            };
            self.parts.extend(part);
            at = next;
        }
        self.number()
    }

    /// The first parameter of a function of the library.
    pub(super) fn of_entry(
        &mut self,
        written: Written<'_>,
        standard: &Standard,
        types: &mut Types,
    ) -> First {
        let Some(param) = written.function.params().first() else {
            return First::Nothing;
        };
        match param.form {
            ParamForm::Ordinary | ParamForm::UpdatedReceiver => {}
            // No program can declare such a parameter.
            ParamForm::TypeArgument
            | ParamForm::Job
            | ParamForm::JobRest
            | ParamForm::ContextRest => return First::Unknown,
        }
        let text = &written.text[param.range.to_usize()];
        let Some((_, ty)) = text.split_once(':') else {
            return First::Unknown;
        };
        let type_params = type_params(written.function.signature());
        self.parts.clear();
        let mut depth = 0;
        for (kind, word) in tokens(ty) {
            match kind {
                SyntaxKind::EQ if depth == 0 => break,
                SyntaxKind::L_PAREN
                | SyntaxKind::L_BRACK
                | SyntaxKind::L_BRACE
                | SyntaxKind::DOT_L_BRACE => depth += 1,
                SyntaxKind::R_PAREN | SyntaxKind::R_BRACK | SyntaxKind::R_BRACE => depth -= 1,
                _ => {}
            }
            let symbol = types.name(word);
            self.parts.push(if kind != SyntaxKind::UPPER {
                Part::Text(symbol)
            } else if let Some(place) = type_params.iter().position(|one| *one == word) {
                Part::Param(place as u32)
            } else if let Some(item) = standard.root(symbol) {
                Part::Type(item)
            } else {
                return First::Unknown;
            });
        }
        self.number()
    }
}

/// The tokens of a piece of a signature.
fn tokens(text: &str) -> impl Iterator<Item = (SyntaxKind, &str)> {
    let mut lexer = Lexer::new(text);
    std::iter::from_fn(move || {
        let token = lexer.next_token(LexContext::Type);
        let word = &text[token.range.to_usize()];
        (token.kind != SyntaxKind::EOF).then_some((token.kind, word))
    })
}

/// The names of the type parameters that a signature begins with: the
/// first `UPPER` of each part of the list between the outermost angle
/// brackets.
fn type_params(signature: &str) -> Vec<&str> {
    let mut found = Vec::new();
    if !signature.starts_with('<') {
        return found;
    }
    let (mut depth, mut expected) = (0, false);
    for (kind, word) in tokens(signature) {
        match kind {
            SyntaxKind::LT | SyntaxKind::L_PAREN | SyntaxKind::L_BRACK => {
                depth += 1;
                expected = depth == 1;
            }
            SyntaxKind::GT | SyntaxKind::R_PAREN | SyntaxKind::R_BRACK => {
                depth -= 1;
                if depth == 0 {
                    break;
                }
            }
            SyntaxKind::COMMA if depth == 1 => expected = true,
            SyntaxKind::UPPER if expected => {
                found.push(word);
                expected = false;
            }
            _ => {}
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::type_params;

    #[test]
    fn type_parameters_are_read_without_their_bounds() {
        for (signature, names) in [
            ("(xs: [T]) -> T", &[][..]),
            ("<T>(xs: [T]) -> T", &["T"]),
            ("<T: encodable, U>(x: T) -> U", &["T", "U"]),
            ("<T, R: Row>(f: (T) -> R) -> R", &["T", "R"]),
        ] {
            assert_eq!(type_params(signature), names, "{signature}");
        }
    }
}
