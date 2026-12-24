//! Random types, made from bytes: proptest shrinks the bytes, and fewer or
//! smaller bytes make simpler types. For the tests that compare the library
//! with something written apart from it.

use super::*;

/// Numbers out of bytes. When there are none left, all of them are 0.
pub struct Dice<'b>(pub &'b [u8]);

impl Dice<'_> {
    pub fn byte(&mut self) -> u8 {
        let Some((first, rest)) = self.0.split_first() else {
            return 0;
        };
        self.0 = rest;
        *first
    }

    /// A number below `n`, which is at most 256.
    pub fn below(&mut self, n: usize) -> usize {
        usize::from(self.byte()) % n
    }

    pub fn pick<'t, X>(&mut self, of: &'t [X]) -> &'t X {
        &of[self.below(of.len())]
    }

    /// True once in `n` times.
    pub fn once_in(&mut self, n: usize) -> bool {
        self.below(n) == n - 1
    }

    pub fn wide(&mut self) -> u64 {
        u64::from_le_bytes(std::array::from_fn(|_| self.byte()))
    }
}

/// Which types there are to choose from.
#[derive(Clone, Copy)]
pub struct Choose {
    pub leaves: fn(&mut Dice<'_>) -> T,
    /// Whether values have checks, defaults and invariants.
    pub rules: bool,
}

/// The constants that random records use for defaults: an `int`, a `str`, a
/// `bool` and `null`.
pub const CONSTANTS: [Answer; 4] = [
    Answer::Scalar(Scalar::Int(70)),
    Answer::Str("seventy"),
    Answer::Scalar(Scalar::Bool(true)),
    Answer::Null,
];

/// What the functions number 0 to 2 compute for an `int`, a `str` and a
/// `bool`. The invariants of the records are the functions after them.
pub const COMPUTED: [Answer; 3] = [
    Answer::Scalar(Scalar::Int(80)),
    Answer::Str("eighty"),
    Answer::Scalar(Scalar::Bool(true)),
];

/// Between one and four records named `R0` and so on. Each can contain those
/// before it, and itself or a later one where that is no need.
pub fn records(d: &mut Dice<'_>, choose: Choose) -> Vec<Decl> {
    let n = 1 + d.below(4);
    let mut out = Vec::new();
    for i in 0..n {
        let names = ["a", "b", "c", "d", "0", "a b"];
        let len = if d.once_in(8) { 0 } else { 1 + d.below(5) };
        let mut fields = Vec::new();
        for name in &names[..len] {
            fields.push(field(d, choose, name, i, n));
        }
        let mut r = decl(format!("R{i}"), fields);
        if choose.rules && d.once_in(2) {
            r = r.require(3 + i as u32, &format!("of R{i}"));
        }
        // One that contains itself cannot stand inline.
        let own = |f: &F| later(&f.ty, i);
        if d.once_in(4) && !r.fields.iter().any(own) {
            r = r.inline();
        }
        out.push(r);
    }
    out
}

/// Whether a type names the record number `i` or a later one.
fn later(ty: &T, i: usize) -> bool {
    match ty {
        T::Rec(name) => name[1..].parse::<usize>().unwrap() >= i,
        T::List(t) | T::Null(t) | T::With(t, _) => later(t, i),
        _ => false,
    }
}

fn field(d: &mut Dice<'_>, choose: Choose, name: &str, i: usize, n: usize) -> F {
    let need = d.below(6);
    let any = need >= 3;
    let mut ty = match d.below(8) {
        // A record: one that is needed has to be one before this.
        0 | 1 if any || i > 0 => T::rec(format!("R{}", d.below(if any { n } else { i }))),
        2 | 3 => {
            let mut elem = match d.below(2) {
                0 => T::rec(format!("R{}", d.below(n))),
                _ => leaf(d, choose),
            };
            if d.once_in(4) {
                elem = elem.null();
            }
            let list = elem.list();
            match choose.rules && d.once_in(3) {
                true => list.with([count(d.below(2) as u64, Some(1 + d.below(2) as u64))]),
                false => list,
            }
        }
        _ => leaf(d, choose),
    };
    if need == 3 || need == 5 {
        ty = ty.null();
    }
    if need == 4 || need == 5 {
        return opt(name, ty);
    }
    if choose.rules && d.once_in(4) {
        let of = |ty: &T| match ty {
            T::Int => Some(0),
            T::Str => Some(1),
            T::Bool => Some(2),
            _ => None,
        };
        let inner = match &ty {
            T::Null(t) => &**t,
            t => t,
        };
        if let Some(which) = of(inner) {
            return match d.below(2) {
                0 => constant(name, ty, which),
                _ => computed(name, ty, which),
            };
        }
        if matches!(ty, T::Null(_)) {
            return constant(name, ty, 3);
        }
    }
    req(name, ty)
}

fn leaf(d: &mut Dice<'_>, choose: Choose) -> T {
    let ty = (choose.leaves)(d);
    if !choose.rules || !d.once_in(3) {
        return ty;
    }
    match ty {
        T::Int | T::IdInt(_) => ty.with([within(0, 5)]),
        T::Str | T::Secret | T::IdStr(_) => ty.with([count(1, Some(2)), count(0, Some(1))]),
        ty => ty,
    }
}

/// The world of random records, with the invariants scripted. Every second
/// answer has to be waited for, which changes nothing.
pub fn world(records: &[Decl], roots: &[T], invariants: &[Vec<bool>]) -> World {
    let mut functions = vec![(None, T::Int), (None, T::Str), (None, T::Bool)];
    functions.extend(records.iter().map(|r| (Some(T::rec(&*r.name)), T::Bool)));
    let mut world = World::new(records.to_vec(), roots, functions).constants(CONSTANTS);
    for (i, answer) in (0..).zip(COMPUTED) {
        world = world.answers(i, [answer.clone(), Answer::After(1, Box::new(answer))]);
    }
    for (i, answers) in (3..).zip(invariants).take(records.len()) {
        let answer = |(n, b): (u32, &bool)| {
            let answer = if *b { yes() } else { no() };
            match (n + i) % 2 {
                0 => answer,
                _ => Answer::After(n, Box::new(answer)),
            }
        };
        let answers: Vec<Answer> = (0..).zip(answers).map(answer).collect();
        world = world.answers(i, answers);
    }
    world
}
