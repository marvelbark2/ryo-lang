//! Types, names and texts in messages, of which no more is shown than people
//! read, so that neither the message nor the work for it grows with them.

use crate::ty::{Ty, TyKind, Types};
use std::fmt::{self, Write as _};

/// How many parts a type can have that is shown.
const PARTS: usize = 40;
/// How many characters of a type are shown.
const TYPE: usize = 120;
/// How many characters of a name are shown.
const NAME: usize = 60;

/// The text of a type, or its beginning.
pub(in crate::web) fn ty(types: &Types, ty: Ty) -> String {
    if has_few_parts(types, ty) {
        return cut(types.show(ty), TYPE);
    }
    match types.kind(ty) {
        TyKind::Declared(def, _) => cut(types.path(def), TYPE),
        TyKind::Record(_) => "{ … }".into(),
        TyKind::Function(..) => "(…) -> …".into(),
        _ => "…".into(),
    }
}

/// The beginning of a name, which is all of it unless it is very long.
pub(in crate::web) fn name(name: &str) -> String {
    cut(name, NAME)
}

/// The first characters of a text, so many at most, and `…` for the others.
pub(in crate::web) fn cut(text: impl fmt::Display, most: usize) -> String {
    let mut short = Short {
        text: String::new(),
        left: most,
    };
    // It fails as soon as there is no room, and so ends the writing.
    if write!(short, "{text}").is_err() {
        short.text.push('…');
    }
    short.text
}

struct Short {
    text: String,
    left: usize,
}

impl fmt::Write for Short {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        if let Some((end, _)) = text.char_indices().nth(self.left) {
            self.text.push_str(&text[..end]);
            self.left = 0;
            return Err(fmt::Error);
        }
        self.left -= text.chars().count();
        self.text.push_str(text);
        Ok(())
    }
}

/// Whether a type has few parts, as they are written.
fn has_few_parts(types: &Types, ty: Ty) -> bool {
    let mut open = vec![ty];
    let mut met = 0;
    while let Some(ty) = open.pop() {
        met += 1;
        let count = match types.kind(ty) {
            TyKind::Record(fields) => fields.len(),
            TyKind::Function(list, _) | TyKind::Declared(_, list) | TyKind::Recursive(_, list) => {
                list.len()
            }
            TyKind::Refined(_, conditions) => conditions.len(),
            _ => 0,
        };
        if met + open.len() + count > PARTS {
            return false;
        }
        types.each_part(ty, &mut |part| open.push(part));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::{NAME, PARTS, TYPE, cut, name, ty};
    use crate::ty::{Ty, Types};

    /// It is counted in characters, and none is cut in two.
    #[test]
    fn a_long_name_is_cut_between_characters() {
        for one in ["x", "é", "名"] {
            let short = one.repeat(NAME);
            assert_eq!(name(&short), short);
            assert_eq!(name(&one.repeat(NAME + 1)), format!("{short}…"));
        }
        assert_eq!(name(""), "");
        assert_eq!(cut("abc", 0), "…");
        assert_eq!(cut("", 0), "");
        assert_eq!(cut(format_args!("{}{}", "ab", "cd"), 3), "abc…");
    }

    /// Neither a type that is deep nor one with long names makes a long text.
    #[test]
    fn a_large_type_is_cut() {
        let mut types = Types::new();
        let mut list = Ty::INT;
        for _ in 0..PARTS - 1 {
            list = types.list(list);
        }
        let whole = types.show(list).to_string();
        assert_eq!(ty(&types, list), whole);
        list = types.list(list);
        assert_eq!(ty(&types, list), "…");
        let def = types.add_def(&"x".repeat(1000));
        types.declare(def, crate::ty::DeclKind::Record, "x", &[]);
        let long = types.declared(def, &[]);
        assert_eq!(ty(&types, long), format!("{}…", "x".repeat(TYPE)));
    }
}
