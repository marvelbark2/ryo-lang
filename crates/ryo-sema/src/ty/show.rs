//! The printed form of types.

use super::id::SiteUse;
use super::kind::{Condition, Field, Number, ParamOwner, Presence, Ty, TyKind};
use super::sig::{EntryRef, LibraryPart};
use super::table::Types;
use rustc_hash::FxHashMap;
use std::fmt::{self, Write as _};

/// How many parts a type may have for its printed form to have each of them
/// in full, wherever it stands.
const SHORT: usize = 1000;

/// A type that prints itself; made by [`Types::show`].
#[derive(Debug, Clone, Copy)]
pub struct ShowType<'t> {
    types: &'t Types,
    ty: Ty,
}

/// What is left to print, last thing first.
enum Item<'t> {
    Text(&'static str),
    Str(&'t str),
    Ty(Ty),
    /// A type before `?`, which needs parentheses if it is a function type.
    Inner(Ty),
    List(&'t [Ty]),
    Field(&'t Field),
    Site(SiteUse),
    Range(&'t Condition),
}

impl Types {
    /// The printed form of a type as written. Two types print alike only if
    /// they are written alike, and what is printed depends on the program
    /// alone: no id and no order of interning shows in it.
    ///
    /// A default prints as the label of its site, an invariant as the label
    /// of its line, and a type that no source can write between angle
    /// brackets.
    ///
    /// Types share parts, and a record that holds two of a kind on each of 30
    /// levels would print a billion of them. So in a type with more than 1000
    /// parts one that is there again has a number: `#1=[int]` where it stands
    /// first, `#1` from then on. The text is as long as the type has different
    /// parts.
    #[must_use]
    pub const fn show(&self, ty: Ty) -> ShowType<'_> {
        ShowType { types: self, ty }
    }

    /// The parts that the printed form of a type gives a number when it comes
    /// to them; none for a short one.
    fn repeated(&self, root: Ty) -> FxHashMap<Ty, Option<usize>> {
        let mut met: FxHashMap<Ty, bool> = FxHashMap::default();
        let (mut parts, mut stack) = (0, vec![root]);
        while let Some(ty) = stack.pop() {
            parts += 1;
            if parts > SHORT {
                break;
            }
            self.each_part(ty, &mut |part| stack.push(part));
        }
        if parts <= SHORT {
            return FxHashMap::default();
        }
        stack = vec![root];
        while let Some(ty) = stack.pop() {
            let before = stack.len();
            match met.get_mut(&ty) {
                Some(again) => *again = true,
                None => {
                    self.each_part(ty, &mut |part| stack.push(part));
                    // What has no parts is a name or a word.
                    if stack.len() > before {
                        met.insert(ty, false);
                    }
                }
            }
        }
        let again = met.into_iter().filter(|&(_, again)| again);
        again.map(|(ty, _)| (ty, None)).collect()
    }

    /// The printed form of a library entry: `math.pow`, or `[coll]len#1` for
    /// the second `len` of the part `coll` of the prelude.
    #[must_use]
    pub fn show_entry(&self, entry: EntryRef) -> String {
        let mut text = match entry.part {
            LibraryPart::Module(path) => format!("{}.", self.text(path)),
            LibraryPart::Prelude(label) => format!("[{}]", self.text(label)),
        };
        text.push_str(self.text(entry.name));
        if entry.overload > 0 {
            let _ = write!(text, "#{}", entry.overload);
        }
        text
    }
}

fn push_list<'t>(stack: &mut Vec<Item<'t>>, list: &'t [Ty]) {
    for (n, &ty) in list.iter().enumerate().rev() {
        stack.push(Item::Ty(ty));
        if n > 0 {
            stack.push(Item::Text(", "));
        }
    }
}

impl fmt::Display for ShowType<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let types = self.types;
        let mut numbers = types.repeated(self.ty);
        let mut given = 0;
        let mut stack = vec![Item::Ty(self.ty)];
        while let Some(item) = stack.pop() {
            match item {
                Item::Text(text) => f.write_str(text)?,
                Item::Str(text) => f.write_str(text)?,
                Item::Inner(ty) => {
                    if matches!(types.kind(ty), TyKind::Function(..)) {
                        stack.extend([Item::Text(")"), Item::Ty(ty), Item::Text("(")]);
                    } else {
                        stack.push(Item::Ty(ty));
                    }
                }
                Item::List(list) => push_list(&mut stack, list),
                Item::Site(id) => {
                    let (site, args) = types.used_site(id);
                    f.write_str(types.label(site))?;
                    if !args.is_empty() {
                        stack.extend([Item::Text(">"), Item::List(args), Item::Text("<")]);
                    }
                }
                Item::Field(field) => {
                    f.write_str(types.text(field.name))?;
                    if let Presence::Default(default) = field.presence() {
                        stack.extend([Item::Site(default), Item::Text(" = ")]);
                    }
                    stack.push(Item::Ty(field.ty));
                    f.write_str(if field.is_optional() { "?: " } else { ": " })?;
                }
                Item::Range(condition) => range(condition, f)?,
                Item::Ty(ty) => match numbers.get_mut(&ty) {
                    Some(&mut Some(number)) => write!(f, "#{number}")?,
                    own => {
                        if let Some(number) = own {
                            given += 1;
                            *number = Some(given);
                            write!(f, "#{given}=")?;
                        }
                        one(types, ty, f, &mut stack)?;
                    }
                },
            }
        }
        Ok(())
    }
}

/// Prints what comes first of `ty` and stacks the rest.
fn one<'t>(
    types: &'t Types,
    ty: Ty,
    f: &mut fmt::Formatter<'_>,
    stack: &mut Vec<Item<'t>>,
) -> fmt::Result {
    match types.kind(ty) {
        TyKind::Scalar(scalar) => f.write_str(scalar.name()),
        TyKind::Void => f.write_str("void"),
        TyKind::Never => f.write_str("<never>"),
        TyKind::Null => f.write_str("<null>"),
        TyKind::Error => f.write_str("<error>"),
        TyKind::Placeholder => f.write_str("<placeholder>"),
        TyKind::Id(part) => {
            stack.extend([Item::Text(">"), Item::Ty(part)]);
            f.write_str("id<")
        }
        TyKind::List(part) => {
            stack.extend([Item::Text("]"), Item::Ty(part)]);
            f.write_str("[")
        }
        TyKind::Map(key, value) => {
            stack.extend([
                Item::Text(">"),
                Item::Ty(value),
                Item::Text(", "),
                Item::Ty(key),
            ]);
            f.write_str("map<")
        }
        TyKind::Stream(part) => {
            stack.extend([Item::Text(">"), Item::Ty(part)]);
            f.write_str("stream<")
        }
        TyKind::Query(part) => {
            stack.extend([Item::Text(">"), Item::Ty(part)]);
            f.write_str("query<")
        }
        TyKind::Nullable(part) => {
            stack.extend([Item::Text("?"), Item::Inner(part)]);
            Ok(())
        }
        TyKind::Record([]) => f.write_str("{}"),
        TyKind::Record(fields) => {
            stack.push(Item::Text(" }"));
            for (n, field) in fields.iter().enumerate().rev() {
                stack.push(Item::Field(field));
                if n > 0 {
                    stack.push(Item::Text(", "));
                }
            }
            f.write_str("{ ")
        }
        TyKind::Function(params, result) => {
            stack.extend([Item::Ty(result), Item::Text(") -> "), Item::List(params)]);
            f.write_str("(")
        }
        TyKind::Refined(base, conditions) => {
            stack.push(Item::Text(")"));
            for (n, &condition) in conditions.iter().enumerate().rev() {
                match types.condition(condition) {
                    Condition::Invariant(line) => {
                        stack.extend([Item::Site(*line), Item::Text("require ")]);
                    }
                    Condition::Pattern(pattern) => {
                        let text = types.text(*pattern);
                        stack.extend([Item::Text("\""), Item::Str(text), Item::Text("re\"")]);
                    }
                    range => stack.push(Item::Range(range)),
                }
                if n > 0 {
                    stack.push(Item::Text(", "));
                }
            }
            stack.extend([Item::Text("("), Item::Inner(base)]);
            Ok(())
        }
        TyKind::Declared(def, args) => {
            if !args.is_empty() {
                stack.extend([Item::Text(">"), Item::List(args), Item::Text("<")]);
            }
            f.write_str(types.path(def))
        }
        TyKind::Recursive(def, args) => {
            if !args.is_empty() {
                stack.extend([Item::Text(">"), Item::List(args), Item::Text("<")]);
            }
            write!(f, "<rec {}>", types.path(def))
        }
        TyKind::Param(param) => {
            match param.owner {
                ParamOwner::Def(def) => f.write_str(types.path(def))?,
                ParamOwner::Entry(entry) => f.write_str(&types.show_entry(entry))?,
            }
            write!(f, ".{}", types.text(param.name))
        }
    }
}

/// Prints a condition that is a range or a scale.
fn range(condition: &Condition, f: &mut fmt::Formatter<'_>) -> fmt::Result {
    const fn dots(inclusive: bool) -> &'static str {
        if inclusive { ".." } else { "..<" }
    }
    match *condition {
        Condition::Range {
            low,
            high,
            inclusive,
        } => {
            low.map_or(Ok(()), |low| write!(f, "{low}"))?;
            f.write_str(dots(inclusive))?;
            high.map_or(Ok(()), |high| write!(f, "{high}"))
        }
        Condition::Count {
            low,
            high,
            inclusive,
        } => {
            low.map_or(Ok(()), |low| write!(f, "{low}"))?;
            f.write_str(dots(inclusive))?;
            high.map_or(Ok(()), |high| write!(f, "{high}"))
        }
        Condition::Scale(digits) => write!(f, "scale: {digits}"),
        Condition::Pattern(_) | Condition::Invariant(_) => Ok(()),
    }
}

/// Prints a `decimal` held in units of 10⁻¹⁸, exactly and with a point.
pub(crate) fn decimal(units: i128, f: &mut dyn fmt::Write) -> fmt::Result {
    const ONE: u128 = 1_000_000_000_000_000_000;
    let size = units.unsigned_abs();
    let fraction = format!("{:018}", size % ONE);
    let fraction = fraction.trim_end_matches('0');
    let sign = if units < 0 { "-" } else { "" };
    write!(
        f,
        "{sign}{}.{}",
        size / ONE,
        if fraction.is_empty() { "0" } else { fraction }
    )
}

impl fmt::Display for Number {
    /// `1`, `1.5`, `1.5f` and `1500000us`: each kind of number in a form of
    /// its own.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Number::Int(value) => write!(f, "{value}"),
            Number::Decimal(units) => decimal(units, f),
            Number::Float(value) => write!(f, "{:?}f", value.get()),
            Number::Duration(micros) => write!(f, "{micros}us"),
        }
    }
}
