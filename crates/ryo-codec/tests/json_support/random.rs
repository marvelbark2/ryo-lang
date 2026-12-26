//! Random types, values of them, and JSON for them, all made from a list of
//! numbers: a shorter list with smaller numbers makes a simpler case, so
//! proptest finds a small one without knowing what is made.

use super::*;

/// Numbers to make something of. When there are no more, all are 0.
pub struct Dice<'d> {
    left: &'d [u16],
}

impl<'d> Dice<'d> {
    pub fn new(numbers: &'d [u16]) -> Dice<'d> {
        Dice { left: numbers }
    }

    fn next(&mut self) -> usize {
        let Some((first, rest)) = self.left.split_first() else {
            return 0;
        };
        self.left = rest;
        (*first).into()
    }

    /// One of the first `n` numbers.
    pub fn below(&mut self, n: usize) -> usize {
        self.next() % n
    }

    /// True once in `n` times, and never when the numbers are used up.
    pub fn once_in(&mut self, n: usize) -> bool {
        self.next() % n == n - 1
    }

    pub fn of<'t, X>(&mut self, all: &'t [X]) -> &'t X {
        &all[self.below(all.len())]
    }
}

/// Which types are made.
#[derive(Clone, Copy)]
pub struct Kinds {
    /// Those with limits, and secrets, whose values do not all come back.
    pub all: bool,
    /// Those whose grammar the model does not know: it knows the texts below,
    /// and others may come up only where a text is changed at random.
    pub forms: bool,
}

/// Forms of the types whose grammar the model does not know, right ones and
/// wrong ones. A random text is none of them: it has no digits, no capital
/// letters and no colon.
pub const TIMES: [&str; 3] = [
    "2024-05-31T08:30:00.000000Z",
    "1999-12-31T23:59:59.999999Z",
    "0001-01-01T00:00:00.000000Z",
];
pub const DURATIONS: [&str; 3] = ["PT0S", "PT1H30M", "-PT0.5S"];
pub const IDS: [&str; 2] = [
    "order_01hz8y3n5q7r9t1v3w5x7z9adz",
    "order_00000000000000000000000000",
];
pub const PATHS: [&str; 2] = ["/", "/docs/plan.txt"];
pub const URLS: [&str; 2] = ["https://example.org/", "http://localhost:8080/a?b=c"];
pub const DATES: [&str; 4] = ["0001-01-01", "2023-12-31", "2024-02-29", "9999-12-31"];
pub const WRONG: [&str; 9] = [
    "2024-02-30",
    "2024-5-1",
    "2024-05-31 08:30",
    "PT",
    "order_01",
    "docs/plan.txt",
    "ftp//x",
    "medium",
    "1e3",
];
/// Bytes and their base 64.
pub const BYTES: [(&[u8], &str); 4] = [
    (b"", ""),
    (b"\0", "AA=="),
    (b"\0\xff", "AP8="),
    (b"\xfb\xff\xbf", "+/+/"),
];
pub const NAMES: [&str; 7] = [
    "a",
    "b",
    "name",
    "long_enough_to_be_long",
    "type_",
    "é",
    "x\"\n",
];

/// Declarations, and a type that is made of them.
pub fn types(dice: &mut Dice<'_>, kinds: Kinds) -> (Vec<Decl>, T) {
    let mut decls: Vec<Decl> = Vec::new();
    for i in 0..dice.below(4) {
        let name = format!("D{i}");
        let decl = if dice.once_in(3) {
            let mut all = Vec::new();
            for case in 0..1 + dice.below(3) {
                all.push((format!("case{case}"), fields(dice, kinds, &decls)));
            }
            Decl {
                name,
                of: Of::Cases(all),
                requires: Vec::new(),
            }
        } else {
            record(name, fields(dice, kinds, &decls))
        };
        decls.push(decl);
    }
    let root = match decls.last() {
        Some(last) if !dice.once_in(4) => named(&last.name),
        _ => ty(dice, kinds, &decls, 3),
    };
    (decls, root)
}

fn fields(dice: &mut Dice<'_>, kinds: Kinds, decls: &[Decl]) -> Vec<F> {
    // Names in any order, each once.
    let mut names = NAMES.to_vec();
    let mut all = Vec::new();
    for _ in 0..dice.below(NAMES.len()) {
        let name = names.remove(dice.below(names.len()));
        let ty = ty(dice, kinds, decls, 2);
        all.push(match dice.below(5) {
            0 | 1 => req(name, ty),
            2 | 3 => opt(name, ty),
            // A default of the one type that the world has a constant for.
            _ => constant(name, T::Int, 0),
        });
    }
    all
}

pub fn ty(dice: &mut Dice<'_>, kinds: Kinds, decls: &[Decl], depth: usize) -> T {
    let parts = if depth == 0 { 0 } else { 6 };
    let form = |ty| if kinds.forms { ty } else { T::Str };
    let ty = match dice.below(18 + parts) {
        0 => T::Int,
        1 => T::Str,
        2 => T::Bool,
        3 => T::Decimal,
        4 => T::Float,
        5 => form(T::Date),
        6 => form(T::Time),
        7 => form(T::Duration),
        8 => T::Bytes,
        9 | 10 => T::Json,
        11 => T::Size,
        12 => form(T::Id),
        13 => T::IdStr,
        14 => T::IdInt,
        15 => T::Path,
        16 => form(T::Url),
        17 if kinds.all => T::Secret,
        17 => T::Str,
        18 | 19 => list(ty(dice, kinds, decls, depth - 1)),
        20 | 21 => {
            let ids = [T::IdStr, T::IdInt, form(T::Id)];
            let keys = [&[T::Str, T::Int, form(T::Date), T::Size], &ids[..]].concat();
            let key = dice.of(&keys).clone();
            map(key, ty(dice, kinds, decls, depth - 1))
        }
        _ => match decls {
            [] => T::Int,
            decls => named(&dice.of(decls).name),
        },
    };
    let ty = if dice.once_in(3) {
        limited(dice, kinds, ty)
    } else {
        ty
    };
    if dice.once_in(4) { null(ty) } else { ty }
}

fn limited(dice: &mut Dice<'_>, kinds: Kinds, ty: T) -> T {
    match ty {
        T::Decimal => {
            let digits = *dice.of(&[0, 2, 17, 18]);
            T::Decimal.with([scale(digits)])
        }
        ty if !kinds.all => ty,
        T::Int => T::Int.with([within(-5, 20)]),
        T::Str | T::Bytes | T::List(_) | T::Map(..) => {
            let (low, high) = *dice.of(&[(1, None), (0, Some(2)), (2, Some(3))]);
            ty.with([count(low, high)])
        }
        ty => ty,
    }
}

/// A number that a scale of `digits` holds, in units of 10⁻¹⁸.
fn decimal(dice: &mut Dice<'_>, digits: u32) -> i128 {
    let unit = 10i128.pow(18 - digits);
    let n = match dice.below(4) {
        0 => dice.next() as i128,
        1 => -(dice.next() as i128),
        2 => i128::from(u64::MAX) * dice.next() as i128,
        _ => i128::MAX / unit,
    };
    n.checked_mul(unit).unwrap_or(0)
}

pub fn int(dice: &mut Dice<'_>) -> i64 {
    match dice.below(6) {
        0..3 => dice.next() as i64 % 30 - 6,
        3 => 9_007_199_254_740_991,
        4 => -9_007_199_254_740_991,
        _ => (dice.next() * dice.next()) as i64,
    }
}

pub fn a_text(dice: &mut Dice<'_>) -> String {
    let all = [
        'a', 'b', 'c', ' ', '"', '\\', '/', '\n', '\0', '\u{1f}', '\u{7f}', 'é', '🎈', '\u{ffff}',
    ];
    let n = match dice.below(8) {
        7 => 7 + dice.below(12),
        n => n,
    };
    (0..n).map(|_| *dice.of(&all)).collect()
}

fn float_value(dice: &mut Dice<'_>) -> f64 {
    let x = match dice.below(5) {
        0 => dice.next() as f64,
        1 => -0.1 * dice.next() as f64,
        2 => f64::from_bits(u64::from_le_bytes([(); 8].map(|()| dice.below(256) as u8))),
        3 => f64::MAX,
        _ => f64::MIN_POSITIVE,
    };
    // These have no JSON, or come back as another zero.
    if x.is_finite() && x != 0.0 { x } else { 0.0 }
}

/// A value of the type, which holds to no limits but those of the scale.
pub fn value(dice: &mut Dice<'_>, decls: &[Decl], ty: &T) -> V {
    let (inner, nullable, checks) = ty.parts();
    if nullable && dice.once_in(4) {
        return V::Null;
    }
    match inner {
        T::Bool => V::Bool(dice.once_in(2)),
        T::Int => V::Int(int(dice)),
        T::Decimal => {
            let scale = checks.iter().find_map(|c| match c {
                Check::Limit(Limit::Scale(n)) => Some(u32::from(*n)),
                _ => None,
            });
            V::Decimal(decimal(dice, scale.unwrap_or(18)))
        }
        T::Float => float(float_value(dice)),
        T::Str | T::Secret | T::IdStr => text(a_text(dice)),
        T::Date => text(*dice.of(&DATES)),
        T::Time => text(*dice.of(&TIMES)),
        T::Duration => text(*dice.of(&DURATIONS)),
        T::Id => text(*dice.of(&IDS)),
        T::IdInt => text(int(dice).to_string()),
        T::Path => text(*dice.of(&PATHS)),
        T::Url => text(*dice.of(&URLS)),
        T::Size => text(*dice.of(&SIZES)),
        T::Bytes => V::Bytes(dice.of(&BYTES).0.to_vec()),
        T::Json => {
            // One that is `null` itself comes back as the `null` of the type.
            match any(dice, 3, true) {
                J::Null if nullable => js("[]"),
                json => js(json.in_order()),
            }
        }
        T::List(t) => {
            let n = dice.below(4);
            V::List((0..n).map(|_| value(dice, decls, t)).collect())
        }
        T::Map(k, t) => {
            let mut entries = BTreeMap::new();
            for _ in 0..dice.below(4) {
                let key = value(dice, decls, k);
                entries.insert(rank(k, &key), (key, value(dice, decls, t)));
            }
            V::Map(entries.into_values().collect())
        }
        T::Named(name) => {
            let of = &decls.iter().find(|d| d.name == *name).unwrap().of;
            let mut all = |fields: &[F]| -> Vec<V> {
                let one = |f: &F| match f.presence {
                    Presence::Optional if dice.once_in(3) => V::Absent,
                    _ => value(dice, decls, &f.ty),
                };
                fields.iter().map(one).collect()
            };
            match of {
                Of::Record(fields) => V::Fields(all(fields)),
                Of::Cases(cases) => {
                    let i = cases.len() - 1;
                    V::Case(i, all(&cases[i].1))
                }
                Of::Error(..) => panic!("an error is not read"),
            }
        }
        ty => panic!("{ty:?}"),
    }
}

/// The place of a key in the order of its type.
pub fn rank(ty: &T, key: &V) -> (i64, String) {
    match (ty, key) {
        (T::Size, V::Text(s)) => {
            let i = SIZES.iter().position(|c| c == s).unwrap();
            (i as i64, String::new())
        }
        (T::IdInt, V::Text(s)) => (s.parse().unwrap(), String::new()),
        (_, V::Int(n)) => (*n, String::new()),
        (_, V::Text(s)) => (0, s.clone()),
        key => panic!("{key:?} is no key"),
    }
}

/// JSON as it is written: numbers as text, members in any order and as often as
/// they come.
#[derive(Clone, PartialEq, Debug)]
pub enum J {
    Null,
    Bool(bool),
    Number(String),
    Text(String),
    Array(Vec<J>),
    Object(Vec<(String, J)>),
}

pub fn string(s: &str) -> J {
    J::Text(s.into())
}

impl J {
    /// The form of the specification, by a sort on every level. For objects
    /// without repeated names.
    pub fn in_order(&self) -> String {
        match self {
            J::Null => "null".into(),
            J::Bool(b) => b.to_string(),
            J::Number(n) => n.clone(),
            J::Text(s) => quoted(s),
            J::Array(all) => {
                let all: Vec<_> = all.iter().map(J::in_order).collect();
                format!("[{}]", all.join(","))
            }
            J::Object(all) => {
                let sorted: BTreeMap<_, _> = all.iter().map(|(k, v)| (k, v)).collect();
                assert_eq!(sorted.len(), all.len());
                let one = |(k, v): (&String, &&J)| format!("{}:{}", quoted(k), v.in_order());
                let all: Vec<_> = sorted.iter().map(|(k, v)| one((k, v))).collect();
                format!("{{{}}}", all.join(","))
            }
        }
    }

    /// Any spelling of it.
    pub fn spelled(&self, dice: &mut Dice<'_>, out: &mut String) {
        blank(dice, out);
        match self {
            J::Null | J::Bool(_) | J::Number(_) => *out += &self.in_order(),
            J::Text(s) => spelled(s, dice, out),
            J::Array(all) => {
                out.push('[');
                for (i, one) in all.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    one.spelled(dice, out);
                }
                blank(dice, out);
                out.push(']');
            }
            J::Object(all) => {
                out.push('{');
                for (i, (name, one)) in all.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    blank(dice, out);
                    spelled(name, dice, out);
                    blank(dice, out);
                    out.push(':');
                    one.spelled(dice, out);
                }
                blank(dice, out);
                out.push('}');
            }
        }
        blank(dice, out);
    }
}

/// A string as the encoder has it, written once more for the tests.
pub fn quoted(s: &str) -> String {
    let one = |c: char| match c {
        '"' => "\\\"".to_owned(),
        '\\' => "\\\\".to_owned(),
        '\u{8}' => "\\b".to_owned(),
        '\u{c}' => "\\f".to_owned(),
        '\n' => "\\n".to_owned(),
        '\r' => "\\r".to_owned(),
        '\t' => "\\t".to_owned(),
        c if c < ' ' => format!("\\u{:04x}", u32::from(c)),
        c => c.to_string(),
    };
    format!("\"{}\"", s.chars().map(one).collect::<String>())
}

fn blank(dice: &mut Dice<'_>, out: &mut String) {
    if dice.once_in(8) {
        *out += *dice.of(&[" ", "\n", "\t", "\r", " \r\n "]);
    }
}

/// A string with escapes where none are needed.
fn spelled(s: &str, dice: &mut Dice<'_>, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        if c == '/' && dice.once_in(2) {
            *out += "\\/";
        } else if dice.once_in(6) {
            for unit in c.encode_utf16(&mut [0; 2]) {
                *out += &match dice.once_in(2) {
                    true => format!("\\u{unit:04X}"),
                    false => format!("\\u{unit:04x}"),
                };
            }
        } else {
            let q = quoted(&c.to_string());
            *out += &q[1..q.len() - 1];
        }
    }
    out.push('"');
}

/// The text of a number.
fn a_number(dice: &mut Dice<'_>) -> String {
    let all = [
        "0",
        "7",
        "-0",
        "12",
        "-3",
        "1.0",
        "2.50",
        "0.125",
        "1e2",
        "2E+1",
        "5e-1",
        "0.000000000000000001",
        "0.0000000000000000010",
        "1.000000000000000000",
        "9223372036854775807",
        "9223372036854775808",
        "-9223372036854775808",
        "170141183460469231731.687303715884105727",
        "170141183460469231731.687303715884105728",
        "-170141183460469231731.687303715884105728",
        "1000000000000000000000",
        "1e308",
        "1e309",
        "-1e400",
        "1e-400",
        "0e999",
    ];
    if dice.once_in(4) {
        return int(dice).to_string();
    }
    (*dice.of(&all)).into()
}

/// Any JSON. `once` says that no object has a name twice.
pub fn any(dice: &mut Dice<'_>, depth: usize, once: bool) -> J {
    match dice.below(if depth == 0 { 5 } else { 9 }) {
        0 => J::Null,
        1 => J::Bool(dice.once_in(2)),
        2 => J::Number(a_number(dice)),
        3 => J::Text(a_text(dice)),
        4 => string(dice.of(&WRONG)),
        5 | 6 => {
            let n = dice.below(4);
            J::Array((0..n).map(|_| any(dice, depth - 1, once)).collect())
        }
        _ => {
            let mut all: Vec<(String, J)> = Vec::new();
            for _ in 0..dice.below(5) {
                let name = match dice.once_in(3) {
                    true => a_text(dice),
                    false => (*dice.of(&NAMES)).to_owned(),
                };
                if !once || all.iter().all(|m| m.0 != name) {
                    all.push((name, any(dice, depth - 1, once)));
                }
            }
            J::Object(all)
        }
    }
}

/// JSON that may well be of the type, but is not always.
pub fn json(dice: &mut Dice<'_>, decls: &[Decl], ty: &T) -> J {
    if dice.once_in(16) {
        return any(dice, 2, false);
    }
    let (inner, nullable, _) = ty.parts();
    if dice.once_in(if nullable { 4 } else { 24 }) {
        return J::Null;
    }
    match inner {
        T::Bool => J::Bool(dice.once_in(2)),
        T::Int | T::Float => J::Number(a_number(dice)),
        T::Decimal => {
            let number = a_number(dice);
            match dice.once_in(2) {
                true => J::Text(number),
                false => J::Number(number),
            }
        }
        T::Str | T::Secret | T::IdStr => J::Text(a_text(dice)),
        T::Date => string(dice.of(&DATES)),
        T::Time => string(dice.of(&TIMES)),
        T::Duration => string(dice.of(&DURATIONS)),
        T::Id => string(dice.of(&IDS)),
        T::IdInt => J::Text(a_number(dice)),
        T::Path => string(dice.of(&PATHS)),
        T::Url => string(dice.of(&URLS)),
        T::Size => string(dice.of(&SIZES)),
        T::Bytes => string(dice.of(&BYTES).1),
        T::Json => any(dice, 3, false),
        T::List(t) => {
            let n = dice.below(4);
            J::Array((0..n).map(|_| json(dice, decls, t)).collect())
        }
        T::Map(k, t) => {
            let mut all = Vec::new();
            for _ in 0..dice.below(4) {
                let key = match json(dice, decls, k) {
                    J::Text(s) | J::Number(s) => s,
                    _ => a_text(dice),
                };
                all.push((key, json(dice, decls, t)));
            }
            J::Object(all)
        }
        T::Named(name) => {
            let of = &decls.iter().find(|d| d.name == *name).unwrap().of;
            let mut all = Vec::new();
            let fields = match of {
                Of::Record(fields) => fields,
                Of::Cases(cases) => {
                    let (case, fields) = dice.of(cases);
                    let tag = match dice.below(24) {
                        21 => any(dice, 1, false),
                        22 => string("medium"),
                        _ => string(case),
                    };
                    if !dice.once_in(24) {
                        all.push(("type".to_owned(), tag));
                    }
                    fields
                }
                Of::Error(..) => panic!("an error is not read"),
            };
            for f in fields {
                if !dice.once_in(8) {
                    all.push((f.name.clone(), json(dice, decls, &f.ty)));
                }
            }
            for _ in 0..dice.below(12).saturating_sub(9) {
                // One that comes again, or that nobody knows.
                let name = match all.is_empty() || dice.once_in(2) {
                    true => format!("u{}", dice.below(2)),
                    false => all[dice.below(all.len())].0.clone(),
                };
                all.push((name, any(dice, 2, false)));
            }
            if dice.once_in(2) {
                let n = all.len().max(1);
                for i in 0..all.len() {
                    all.swap(i, dice.below(n));
                }
            }
            J::Object(all)
        }
        ty => panic!("{ty:?}"),
    }
}
