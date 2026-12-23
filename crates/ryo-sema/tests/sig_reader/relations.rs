//! Many pairs of small types, with type parameters in fields and in spreads.
//! What the reader says about a pair is compared with another way to find it
//! out, which would not do for a library: here no type holds itself, so each
//! is written out in full, with every renaming of the other's type
//! parameters, and the texts are compared. Neither the order of the two nor
//! what the library has besides them makes a difference.
//!
//! The pairs are the same in every run, and a type has some dozen parts.

use super::support::{library, native};
use ryo_sema::sig::{SignatureErrorKind as K, Signatures};
use std::fmt::Write;

/// The declarations that a [`Ty::Named`] names, each with two parameters.
const DECLARED: [&str; 8] = [
    "type Both<T, K> { ...T, ...K }",
    "type Led<T, K> { p: T, ...T, ...K }",
    "type Turn<T, K> { a: K, b?: T }",
    "type Deep<T, K> { m: Both<K, T>, n: Turn<T, K>?, z: (T) -> K }",
    "type Lone<T, K> = { m: Both<T, K>, q: K }",
    "type Maybe<T, K> = (Turn<K, T>)?",
    // `Turn` and `Deep` once more, with the parameters in another order.
    "type Flip<K, T> { b?: T, a: K }",
    "type Peed<K, T> { n: Flip<K, T>?, m: Both<T, K>, z: (T) -> K }",
];

/// An opaque type, and functions with a name of their own that name the
/// letters in another order.
const UNRELATED: &str = "\
type Hold<T>
    kind data
    native t_hold

fn e<C, B, A>(x: (C, B, A) -> Both<B, C>) -> int
    effects none
    errors none
    native t_e1

fn e(x: str) -> int
    effects none
    errors none
    native t_e2
";

const LETTERS: usize = 3;

/// The ways to put three letters for three others.
const RENAMINGS: [[usize; LETTERS]; 6] = [
    [0, 1, 2],
    [0, 2, 1],
    [1, 0, 2],
    [1, 2, 0],
    [2, 0, 1],
    [2, 1, 0],
];

#[derive(Debug, Clone)]
enum Ty {
    Letter(usize),
    Word(&'static str),
    List(Box<Ty>),
    Nullable(Box<Ty>),
    Function(Box<Ty>, Box<Ty>),
    /// One of [`DECLARED`] with its arguments.
    Named(usize, [Box<Ty>; 2]),
    Record(Vec<Field>),
}

#[derive(Debug, Clone)]
struct Field {
    label: &'static str,
    optional: bool,
    ty: Ty,
}

impl Ty {
    /// The text of the type, its letters being these.
    fn text(&self, letters: [char; LETTERS]) -> String {
        let text = |ty: &Ty| ty.text(letters);
        match self {
            Ty::Letter(letter) => letters[*letter].to_string(),
            Ty::Word(word) => (*word).to_owned(),
            Ty::List(element) => format!("[{}]", text(element)),
            Ty::Nullable(inner) => format!("({})?", text(inner)),
            Ty::Function(param, ret) => format!("({}) -> {}", text(param), text(ret)),
            Ty::Named(at, [one, other]) => {
                let name = DECLARED[*at].split(['<', ' ']).nth(1).unwrap();
                format!("{name}<{}, {}>", text(one), text(other))
            }
            Ty::Record(fields) => {
                let field = |f: &Field| {
                    let mark = if f.optional { "?" } else { "" };
                    format!("{}{mark}: {}", f.label, text(&f.ty))
                };
                let fields: Vec<_> = fields.iter().map(field).collect();
                format!("{{ {} }}", fields.join(", "))
            }
        }
    }

    /// The type written out: no declared name, fields and spreads in order.
    /// Two types are one if this text is the same.
    fn written_out(&self, renaming: [usize; LETTERS]) -> String {
        let out = |ty: &Ty| ty.written_out(renaming);
        match self {
            Ty::Letter(letter) => format!("#{}", renaming[*letter]),
            Ty::Word(word) => (*word).to_owned(),
            Ty::List(element) => format!("[{}]", out(element)),
            Ty::Function(param, ret) => format!("(({}) -> {})", out(param), out(ret)),
            Ty::Nullable(inner) => {
                let inner = out(inner);
                let mark = if inner.ends_with('?') { "" } else { "?" };
                format!("{inner}{mark}")
            }
            Ty::Named(at @ (6 | 7), [one, other]) => {
                out(&Ty::Named([2, 3][at - 6], [other.clone(), one.clone()]))
            }
            Ty::Named(5, [one, other]) => {
                let turned = Ty::Named(2, [other.clone(), one.clone()]);
                format!("{}?", out(&turned))
            }
            Ty::Named(..) | Ty::Record(_) => {
                let mut parts = self.parts(renaming);
                parts.sort();
                parts.dedup();
                format!("{{{}}}", parts.join(";"))
            }
        }
    }

    /// The parts of a record type, or the spread of anything else.
    fn parts(&self, renaming: [usize; LETTERS]) -> Vec<String> {
        let field = |label: &str, ty: &Ty| format!("{label}: {}", ty.written_out(renaming));
        match self {
            Ty::Record(fields) => {
                let label = |f: &Field| format!("{}{}", f.label, if f.optional { "?" } else { "" });
                fields.iter().map(|f| field(&label(f), &f.ty)).collect()
            }
            Ty::Named(at @ (6 | 7), [one, other]) => {
                Ty::Named([2, 3][at - 6], [other.clone(), one.clone()]).parts(renaming)
            }
            Ty::Named(at, args) => {
                let [t, k] = args;
                let named = |at, one: &Ty, other: &Ty| {
                    Ty::Named(at, [Box::new(one.clone()), Box::new(other.clone())])
                };
                let spread = || [t.parts(renaming), k.parts(renaming)].concat();
                match at {
                    0 => spread(),
                    1 => [vec![field("p", t)], spread()].concat(),
                    2 => vec![field("a", k), field("b?", t)],
                    3 => vec![
                        field("m", &named(0, k, t)),
                        field("n", &Ty::Nullable(Box::new(named(2, t, k)))),
                        field("z", &Ty::Function(t.clone(), k.clone())),
                    ],
                    4 => vec![field("m", &named(0, t, k)), field("q", k)],
                    _ => unreachable!("no record type"),
                }
            }
            _ => vec![format!("...{}", self.written_out(renaming))],
        }
    }
}

fn turned([one, other]: [Box<Ty>; 2]) -> [Box<Ty>; 2] {
    [other, one]
}

/// Numbers that look random (xorshift), the same in every run.
struct Numbers(u64);

impl Numbers {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 33) as usize % n
    }

    fn letter(&mut self) -> Box<Ty> {
        Box::new(Ty::Letter(self.below(LETTERS)))
    }

    fn letters(&mut self) -> [Box<Ty>; 3] {
        [(); 3].map(|()| self.letter())
    }

    fn ty(&mut self, depth: usize) -> Ty {
        let kind = self.below(if depth == 0 { 4 } else { 14 });
        let mut inner = || Box::new(self.ty(depth - 1));
        match kind {
            0 => Ty::Word("int"),
            1..4 => *self.letter(),
            4 => Ty::List(inner()),
            5 => Ty::Nullable(inner()),
            6 => Ty::Function(inner(), inner()),
            7 => Ty::Named(2, [inner(), inner()]),
            8..11 => {
                let mut fields = Vec::new();
                for label in ["c", "d", "e"] {
                    if self.below(3) > 0 {
                        let optional = self.below(4) == 0;
                        let ty = self.ty(depth - 1);
                        fields.push(Field {
                            label,
                            optional,
                            ty,
                        });
                    }
                }
                Ty::Record(fields)
            }
            // What these spread is a type parameter, or one record type.
            11 => {
                let [one, other, spread] = self.letters();
                Ty::Named(0, [Box::new(Ty::Named(2, [one, other])), spread])
            }
            _ => {
                let at = [0, 0, 1, 3, 4, 5][self.below(6)];
                let [one, other, _] = self.letters();
                Ty::Named(at, [one, other])
            }
        }
    }

    /// `ty` with its fields in another order, and here and there another
    /// letter or word, one time in `rare`.
    fn changed(&mut self, ty: &Ty, rare: usize) -> Ty {
        let another = self.below(rare) == 0;
        let mut boxed = |ty: &Ty| Box::new(self.changed(ty, rare));
        match ty {
            Ty::Letter(_) if another => *self.letter(),
            Ty::Word(_) if another => Ty::Word("str"),
            Ty::Letter(_) | Ty::Word(_) => ty.clone(),
            Ty::List(element) => Ty::List(boxed(element)),
            Ty::Nullable(inner) => Ty::Nullable(boxed(inner)),
            Ty::Function(param, ret) => Ty::Function(boxed(param), boxed(ret)),
            // The two are spread alike, so they may change places.
            Ty::Named(0, [one, other]) => Ty::Named(0, [boxed(other), boxed(one)]),
            // The declaration, or the one that is the same as it.
            Ty::Named(at, [one, other]) => {
                let args = [boxed(one), boxed(other)];
                match (at, self.below(2)) {
                    (2, 0) => Ty::Named(6, turned(args)),
                    (3, 0) => Ty::Named(7, turned(args)),
                    _ => Ty::Named(*at, args),
                }
            }
            Ty::Record(fields) => {
                let changed = |f: &Field| Field {
                    ty: self.changed(&f.ty, rare),
                    ..f.clone()
                };
                Ty::Record(fields.iter().rev().map(changed).collect())
            }
        }
    }
}

/// What the reader finds: whether two overloads that begin with the types
/// clash, and whether a choice of the two in one signature does.
fn found(one: &str, other: &str, unrelated: bool) -> [bool; 2] {
    let mut text = "prelude t\n".to_owned();
    if unrelated {
        write!(text, "\n{UNRELATED}").unwrap();
    } else {
        let hold = UNRELATED.split("\n\n").next().unwrap();
        write!(text, "\n{hold}\n").unwrap();
    }
    for declaration in DECLARED {
        write!(text, "\n{declaration}\n").unwrap();
    }
    let params = "<A, B, C>(x: ";
    let choice = format!("fn g{params}(A, B, C) -> int, y: Hold<{one}> | Hold<{other}>) -> int");
    let functions = [
        format!("fn f{params}{one}, z: (A, B, C) -> int) -> int"),
        format!("fn f{params}{other}, z: (A, B, C) -> int) -> str"),
        choice,
    ];
    for (i, function) in functions.iter().enumerate() {
        write!(text, "\n{function}\n{}", native(&format!("t_{i}"))).unwrap();
    }
    let library = library(&[("t.sig", &text)]);
    let read = Signatures::new(&library);
    let overloads = match read.check_overloads().as_ref().map_err(|e| e.kind()) {
        Ok(()) => false,
        Err(K::SameFirstParameter { .. }) => true,
        Err(other) => panic!("{other}\n{text}"),
    };
    let choice = read.signatures().find(|(id, _)| id.name == "g").unwrap().1;
    let members = match choice.map_err(|e| e.kind()) {
        Ok(_) => false,
        Err(K::RepeatedMember) => true,
        Err(other) => panic!("{other}\n{text}"),
    };
    [overloads, members]
}

#[test]
fn small_types_compare_as_they_do_written_out() {
    let mut numbers = Numbers(0x5EED_0F51_6E47_0075);
    // How many pairs are one type, by a renaming and as they are.
    let mut same = [0; 2];
    const PAIRS: usize = 500;
    for pair in 0..PAIRS {
        let one = numbers.ty(3);
        let other = match pair % 5 {
            0 => numbers.ty(3),
            1 | 2 => numbers.changed(&one, 6),
            _ => numbers.changed(&one, 1_000),
        };
        let as_it_is = one.written_out(RENAMINGS[0]);
        let expected = [
            RENAMINGS.iter().any(|r| other.written_out(*r) == as_it_is),
            other.written_out(RENAMINGS[0]) == as_it_is,
        ];
        for (count, one_type) in same.iter_mut().zip(expected) {
            *count += usize::from(one_type);
        }
        // The letters of the second overload, by any renaming.
        let letters = RENAMINGS[numbers.below(6)].map(|at| ['A', 'B', 'C'][at]);
        let one = one.text(['A', 'B', 'C']);
        let renamed = other.text(letters);
        let other = other.text(['A', 'B', 'C']);
        let told = format!("{one}\n{other}\n{renamed}");
        assert_eq!(found(&one, &other, false), expected, "{told}");
        assert_eq!(found(&other, &one, true), expected, "turned: {told}");
        assert_eq!(found(&one, &renamed, true)[0], expected[0], "{told}");
        assert_eq!(found(&renamed, &one, false)[0], expected[0], "{told}");
    }
    // Neither answer is rare.
    for same in same {
        assert!((PAIRS / 5..PAIRS * 4 / 5).contains(&same), "{same}");
    }
}
