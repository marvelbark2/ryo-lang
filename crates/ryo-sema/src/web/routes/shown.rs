//! Types and names in messages, of which no more is shown than people read.
//!
//! A type can have thousands of parts, and each route of a program can have a
//! mistake about the same one. So the text of a type has a limit, and so has
//! the work to make it.

use crate::ty::{Condition, Presence, Ty, TyKind, Types};
use std::borrow::Cow;

/// How many parts a type can have that is shown.
const PARTS: usize = 40;
/// How many characters of a name are shown.
const NAME: usize = 60;

/// The text of a type, or a word for it if it is too long.
pub(super) fn ty(types: &Types, ty: Ty) -> Cow<'static, str> {
    match is_short(types, ty) {
        true => Cow::Owned(types.show(ty).to_string()),
        false => match types.kind(ty) {
            TyKind::Record(_) => Cow::Borrowed("{ … }"),
            TyKind::Function(..) => Cow::Borrowed("(…) -> …"),
            _ => Cow::Borrowed("…"),
        },
    }
}

/// The beginning of a name, which is all of it unless it is very long.
pub(super) fn name(name: &str) -> Cow<'_, str> {
    match name.char_indices().nth(NAME) {
        Some((end, _)) => Cow::Owned(format!("{}…", &name[..end])),
        None => Cow::Borrowed(name),
    }
}

/// Whether a type has few parts, and no long name in what is written of it.
fn is_short(types: &Types, ty: Ty) -> bool {
    let is_name = |text: &str| text.len() <= 4 * NAME;
    let is_site = |site| is_name(types.label(types.used_site(site).0));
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
        let is_right = match types.kind(ty) {
            TyKind::Record(fields) => fields.iter().all(|field| {
                let default = match field.presence() {
                    Presence::Default(default) => is_site(default),
                    _ => true,
                };
                default && is_name(types.text(field.name))
            }),
            TyKind::Declared(def, _) | TyKind::Recursive(def, _) => is_name(types.path(def)),
            TyKind::Refined(_, conditions) => {
                let mut all = conditions.iter().map(|&one| types.condition(one));
                all.all(|one| match *one {
                    Condition::Pattern(pattern) => is_name(types.text(pattern)),
                    Condition::Invariant(line) => is_site(line),
                    _ => true,
                })
            }
            _ => true,
        };
        if !is_right {
            return false;
        }
        types.each_part(ty, &mut |part| open.push(part));
    }
    true
}

#[cfg(test)]
mod tests {
    use super::{NAME, name};

    /// It is counted in characters, and none is cut in two.
    #[test]
    fn a_long_name_is_cut_between_characters() {
        for one in ["x", "é", "名"] {
            let short = one.repeat(NAME);
            assert_eq!(name(&short), short);
            let long = one.repeat(NAME + 1);
            assert_eq!(name(&long), format!("{short}…"));
        }
        assert_eq!(name(""), "");
    }
}
