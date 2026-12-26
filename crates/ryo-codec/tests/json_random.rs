//! Random types, values and texts: a value comes back from its JSON, and what
//! reading finds is what a model finds.
//!
//! The model here is written apart from the decoder and shares nothing with
//! it. It makes a tree of the whole input first, by recursion, and goes over
//! the declaration field by field, looking at all members for each. It takes
//! quadratic time, copies everything, and is easy to compare with the rules.
#![forbid(unsafe_code)]

mod json_support;

use std::cell::RefCell;
use std::collections::BTreeMap;

use json_support::random::{self, DATES, Dice, IDS, J, Kinds, TIMES, URLS, rank};
use json_support::*;
use proptest::prelude::*;
use proptest::test_runner::{Config, TestRunner};
use ryo_codec::json::NotJson;
use ryo_plan::codec::Boundary::{self, Body, Client, Message, Response, Row, Topic, Work};
use ryo_plan::codec::{Check, Limit, Number, Presence};

/// A text as a tree, by the grammar of RFC 8259, one function for each rule.
struct Parser<'t> {
    left: std::iter::Peekable<std::str::Chars<'t>>,
    depth: u32,
}

type Parsed<X> = Result<X, NotJson>;

fn parse(bytes: &[u8]) -> Parsed<J> {
    let text = String::from_utf8(bytes.to_vec()).map_err(|_| NotJson::Malformed)?;
    let mut p = Parser {
        left: text.chars().peekable(),
        depth: 0,
    };
    let value = p.value()?;
    match p.left.next() {
        None => Ok(value),
        Some(_) => Err(NotJson::Malformed),
    }
}

impl Parser<'_> {
    fn blanks(&mut self) {
        while self.left.next_if(|c| " \t\n\r".contains(*c)).is_some() {}
    }

    fn one(&mut self) -> Parsed<char> {
        self.left.next().ok_or(NotJson::Malformed)
    }

    fn word(&mut self, word: &str, value: J) -> Parsed<J> {
        for c in word.chars() {
            if self.one()? != c {
                return Err(NotJson::Malformed);
            }
        }
        Ok(value)
    }

    /// A value with the blanks around it.
    fn value(&mut self) -> Parsed<J> {
        self.blanks();
        let value = match self.left.peek() {
            Some('n') => self.word("null", J::Null)?,
            Some('t') => self.word("true", J::Bool(true))?,
            Some('f') => self.word("false", J::Bool(false))?,
            Some('"') => J::Text(self.string()?),
            Some('[') => J::Array(self.all(']', Parser::value)?),
            Some('{') => J::Object(self.all('}', |p| {
                p.blanks();
                let name = p.string()?;
                p.blanks();
                match p.one()? {
                    ':' => Ok((name, p.value()?)),
                    _ => Err(NotJson::Malformed),
                }
            })?),
            _ => J::Number(self.number()?),
        };
        self.blanks();
        Ok(value)
    }

    fn all<X>(&mut self, end: char, one: impl Fn(&mut Self) -> Parsed<X>) -> Parsed<Vec<X>> {
        self.one()?;
        self.depth += 1;
        if self.depth > 64 {
            return Err(NotJson::TooDeep);
        }
        let mut all = Vec::new();
        self.blanks();
        if self.left.next_if_eq(&end).is_none() {
            loop {
                all.push(one(self)?);
                match self.one()? {
                    ',' => {}
                    c if c == end => break,
                    _ => return Err(NotJson::Malformed),
                }
            }
        }
        self.depth -= 1;
        Ok(all)
    }

    fn string(&mut self) -> Parsed<String> {
        if self.one()? != '"' {
            return Err(NotJson::Malformed);
        }
        // As UTF-16, so that halves find each other by themselves.
        let mut units: Vec<u16> = Vec::new();
        loop {
            let c = match self.one()? {
                '"' => return String::from_utf16(&units).map_err(|_| NotJson::Malformed),
                '\\' => match self.one()? {
                    c @ ('"' | '\\' | '/') => c,
                    'b' => '\u{8}',
                    'f' => '\u{c}',
                    'n' => '\n',
                    'r' => '\r',
                    't' => '\t',
                    'u' => {
                        let mut unit = 0;
                        for _ in 0..4 {
                            let digit = self.one()?.to_digit(16).ok_or(NotJson::Malformed)?;
                            unit = unit * 16 + digit as u16;
                        }
                        units.push(unit);
                        continue;
                    }
                    _ => return Err(NotJson::Malformed),
                },
                c if c < ' ' => return Err(NotJson::Malformed),
                c => c,
            };
            units.extend(c.encode_utf16(&mut [0; 2]).iter());
        }
    }

    fn digits(&mut self, out: &mut String) -> Parsed<()> {
        let before = out.len();
        while let Some(c) = self.left.next_if(char::is_ascii_digit) {
            out.push(c);
        }
        if out.len() == before {
            return Err(NotJson::Malformed);
        }
        Ok(())
    }

    fn number(&mut self) -> Parsed<String> {
        let mut out = String::new();
        out.extend(self.left.next_if_eq(&'-'));
        match self.left.next_if_eq(&'0') {
            Some(zero) => out.push(zero),
            None => self.digits(&mut out)?,
        }
        if let Some(point) = self.left.next_if_eq(&'.') {
            out.push(point);
            self.digits(&mut out)?;
        }
        if let Some(e) = self.left.next_if(|c| *c == 'e' || *c == 'E') {
            out.push(e);
            out.extend(self.left.next_if(|c| *c == '+' || *c == '-'));
            self.digits(&mut out)?;
        }
        Ok(out)
    }
}

/// What the rules say about a tree and a type.
struct Model<'w> {
    decls: &'w [Decl],
    boundary: Boundary,
    /// Path and code, in the order in which they are told, but for those of the
    /// whole input, which come last.
    problems: Vec<(Vec<String>, &'static str)>,
    /// Path and key of each `id`, in no order.
    ids: Vec<(Vec<String>, String)>,
}

/// The codes in the order in which one place tells them.
const CODES: [&str; 6] = ["required", "type", "range", "length", "pattern", "unknown"];

/// The value, or the codes of what is wrong with it.
type Read = Result<V, Vec<&'static str>>;

impl Model<'_> {
    fn checks(&self) -> bool {
        self.boundary != Row
    }

    fn strict(&self) -> bool {
        matches!(self.boundary, Body | Message)
    }

    fn tell(&mut self, path: &[String], mut codes: Vec<&'static str>) {
        codes.sort_by_key(|c| CODES.iter().position(|x| x == c));
        self.problems
            .extend(codes.into_iter().map(|c| (path.to_vec(), c)));
    }

    /// Reads a value with parts or without, and tells what is wrong. `more` is
    /// what is known to be wrong at this place already.
    fn read(&mut self, ty: &T, j: &J, path: &[String], more: Vec<&'static str>) -> Option<V> {
        let (inner, nullable, checks) = ty.parts();
        let checks = if self.checks() { checks } else { Vec::new() };
        if nullable && *j == J::Null {
            let sound = more.is_empty();
            self.tell(path, more);
            return sound.then_some(V::Null);
        }
        let sound = more.is_empty();
        let and = |codes: &[&'static str]| [&more[..], codes].concat();
        let value = match (inner, j) {
            (T::List(t), J::Array(all)) => {
                let long = length(&checks, all.len());
                self.tell(path, and(long));
                let mut values = Vec::new();
                for (i, one) in all.iter().enumerate() {
                    values.push(self.read(t, one, &join(path, &i.to_string()), vec![]));
                }
                long.is_empty()
                    .then(|| whole(values))
                    .flatten()
                    .map(V::List)
            }
            (T::Map(k, t), J::Object(all)) => {
                let firsts = firsts(all);
                let long = length(&checks, firsts.len());
                self.tell(path, and(long));
                let mut entries = Vec::new();
                for (name, one, times) in firsts {
                    let path = join(path, name);
                    let mut wrong = if times > 1 { vec!["type"] } else { vec![] };
                    // A key is a string, also of a type whose value is a number.
                    let key = match k.parts().0 {
                        T::Int => int_text(name).map(V::Int),
                        _ => self.leaf(k, &random::string(name), &path),
                    };
                    if let Err(codes) = &key {
                        wrong.extend(codes);
                    }
                    let sound = wrong.is_empty();
                    let value = self.read(t, one, &path, wrong);
                    let entry = value.zip(key.ok()).filter(|_| sound);
                    entries.push(entry.map(|(v, k)| (k, v)));
                }
                let entries = long.is_empty().then(|| whole(entries)).flatten();
                entries.map(|mut all| {
                    all.sort_by_key(|(key, _)| rank(k, key));
                    V::Map(all)
                })
            }
            (T::Named(name), J::Object(all)) => {
                let of = &self.decls.iter().find(|d| d.name == *name).unwrap().of;
                match of {
                    Of::Record(fields) => {
                        self.tell(path, more);
                        self.fields(fields, all, path, false).map(V::Fields)
                    }
                    Of::Cases(cases) => {
                        self.tell(path, more);
                        self.case(cases, all, path)
                    }
                    Of::Error(..) => panic!("not read"),
                }
            }
            (T::Json, j) => {
                self.tell(path, more);
                let before = self.problems.len();
                self.repeated(j, path);
                (self.problems.len() == before).then(|| js(j.in_order()))
            }
            _ => match self.leaf(ty, j, path) {
                Ok(v) => {
                    self.tell(path, more);
                    Some(v)
                }
                Err(codes) => {
                    self.tell(path, and(&codes));
                    None
                }
            },
        };
        value.filter(|_| sound)
    }

    fn case(
        &mut self,
        cases: &[(String, Vec<F>)],
        all: &[(String, J)],
        path: &[String],
    ) -> Option<V> {
        let mut tags = all.iter().filter(|m| m.0 == "type").map(|m| &m.1);
        let at = join(path, "type");
        let Some(tag) = tags.next() else {
            self.tell(&at, vec!["required"]);
            return None;
        };
        let twice = tags.next().is_some();
        if twice {
            self.tell(&at, vec!["type"]);
        }
        // What is wrong with the first is told beside that, as for a field.
        let named = |c: &(String, Vec<F>)| *tag == J::Text(c.0.clone());
        let Some(i) = cases.iter().position(named) else {
            self.tell(&at, vec!["type"]);
            return None;
        };
        let values = self.fields(&cases[i].1, all, path, true)?;
        (!twice).then_some(V::Case(i, values))
    }

    /// The fields of a record or a case, and after them what is unknown.
    fn fields(
        &mut self,
        fields: &[F],
        all: &[(String, J)],
        path: &[String],
        case: bool,
    ) -> Option<Vec<V>> {
        let mut values = Vec::new();
        for f in fields {
            let path = join(path, &f.name);
            let given: Vec<_> = all.iter().filter(|m| m.0 == f.name).collect();
            values.push(match given[..] {
                [] => match f.presence {
                    Presence::Default(_) => Some(V::Int(DEFAULT)),
                    Presence::Optional => Some(V::Absent),
                    Presence::Required if f.ty.parts().1 => Some(V::Null),
                    Presence::Required => {
                        self.tell(&path, vec!["required"]);
                        None
                    }
                },
                [one] => self.read(&f.ty, &one.1, &path, vec![]),
                [first, ..] => self.read(&f.ty, &first.1, &path, vec!["type"]),
            });
        }
        let mut sound = true;
        if self.strict() {
            for (name, _, _) in firsts(all) {
                let known = fields.iter().any(|f| f.name == name) || (case && name == "type");
                if !known {
                    self.tell(&join(path, name), vec!["unknown"]);
                    sound = false;
                }
            }
        }
        whole(values).filter(|_| sound)
    }

    /// Tells every name that an object in a `json` has twice.
    fn repeated(&mut self, j: &J, path: &[String]) {
        match j {
            J::Array(all) => {
                for (i, one) in all.iter().enumerate() {
                    self.repeated(one, &join(path, &i.to_string()));
                }
            }
            J::Object(all) => {
                for (name, first, times) in firsts(all) {
                    let path = join(path, name);
                    if times > 1 {
                        self.tell(&path, vec!["type"]);
                    }
                    self.repeated(first, &path);
                }
            }
            _ => {}
        }
    }

    /// A value without parts.
    fn leaf(&mut self, ty: &T, j: &J, path: &[String]) -> Read {
        let (inner, _, checks) = ty.parts();
        let checks = if self.checks() { checks } else { Vec::new() };
        let kind = Err(vec!["type"]);
        let one_of = |all: &[&str], s: &String| match all.contains(&&**s) {
            true => Ok(text(s)),
            false => Err(vec!["type"]),
        };
        let read = match (inner, j) {
            (T::Bool, J::Bool(b)) => Ok(V::Bool(*b)),
            (T::Int, J::Number(n)) => int(n, &checks).map(V::Int),
            (T::Float, J::Number(n)) => match n.parse::<f64>().unwrap() {
                x if x.is_finite() => Ok(float(x)),
                _ => Err(vec!["range"]),
            },
            (T::Decimal, J::Number(n) | J::Text(n)) => decimal(n, &checks),
            (T::Str | T::Secret, J::Text(s)) => match length(&checks, s.chars().count()) {
                [] => Ok(text(s)),
                long => Err(long.to_vec()),
            },
            (T::Bytes, J::Text(s)) => match base64(s) {
                None => kind,
                Some(bytes) => match length(&checks, bytes.len()) {
                    [] => Ok(V::Bytes(bytes)),
                    long => Err(long.to_vec()),
                },
            },
            (T::Date, J::Text(s)) => one_of(&DATES, s),
            (T::Time, J::Text(s)) => one_of(&TIMES, s),
            (T::Duration, J::Text(s)) => one_of(&random::DURATIONS, s),
            (T::Size, J::Text(s)) => one_of(&SIZES, s),
            (T::Path, J::Text(s)) => match is_path(s) {
                true => Ok(text(s)),
                false => kind,
            },
            (T::Url, J::Text(s)) => one_of(&URLS, s),
            (T::Id, J::Text(s)) => one_of(&IDS, s),
            (T::IdStr, J::Text(s)) => Ok(text(s)),
            (T::IdInt, J::Text(s)) => int_text(s).map(|n| text(n.to_string())),
            _ => kind,
        };
        if let (T::Id | T::IdStr | T::IdInt, Ok(V::Text(key))) = (inner, &read) {
            let key = if *inner == T::Id { GENERATED } else { key };
            self.ids.push((path.to_vec(), key.to_owned()));
        }
        read
    }
}

/// Stands for any generated key.
const GENERATED: &str = "GENERATED";

/// The bytes, if the text is as the encoder writes it.
fn base64(text: &str) -> Option<Vec<u8>> {
    let all = "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let digits = text.trim_end_matches('=');
    let mut bits = String::new();
    for c in digits.chars() {
        bits += &format!("{:06b}", all.find(c)?);
    }
    let (bytes, rest) = bits.split_at(bits.len() / 8 * 8);
    // What is left over is 0, and there is just as much as there has to be.
    let padded = digits.len().next_multiple_of(4) == text.len() && rest.len() < 6;
    if rest.contains('1') || !padded {
        return None;
    }
    let one = |b: &[u8]| u8::from_str_radix(str::from_utf8(b).unwrap(), 2).unwrap();
    Some(bytes.as_bytes().chunks(8).map(one).collect())
}

fn is_path(text: &str) -> bool {
    let good = |c: char| c > ' ' && c <= '~' && c != '\\' && c != '#';
    text.starts_with('/') && !text.starts_with("//") && text.chars().all(good)
}

/// The value of an absent field that has a default.
const DEFAULT: i64 = 7;

fn join(path: &[String], step: &str) -> Vec<String> {
    [path, &[step.to_owned()]].concat()
}

/// All, if there are all.
fn whole<X>(all: Vec<Option<X>>) -> Option<Vec<X>> {
    all.into_iter().collect()
}

/// Each name with its first value, and how often it came.
fn firsts(all: &[(String, J)]) -> Vec<(&str, &J, usize)> {
    let mut found: Vec<(&str, &J, usize)> = Vec::new();
    for (name, value) in all {
        match found.iter_mut().find(|f| f.0 == name) {
            Some(first) => first.2 += 1,
            None => found.push((name, value, 1)),
        }
    }
    found
}

fn length(checks: &[Check], n: usize) -> &'static [&'static str] {
    let within = |c: &Check| match c {
        Check::Limit(Limit::Count { low, high }) => {
            n as u64 >= *low && high.is_none_or(|high| n as u64 <= high)
        }
        _ => true,
    };
    if checks.iter().all(within) {
        &[]
    } else {
        &["length"]
    }
}

/// The digits before and after the point, if it is a number without an
/// exponent.
fn plain(n: &str) -> Option<(bool, &str, Option<&str>)> {
    let (negative, rest) = match n.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, n),
    };
    let (whole, fraction) = match rest.split_once('.') {
        Some((whole, fraction)) => (whole, Some(fraction)),
        None => (rest, None),
    };
    let digits = |s: &str| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit());
    let good = digits(whole) && (whole == "0" || !whole.starts_with('0'));
    (good && fraction.is_none_or(digits)).then_some((negative, whole, fraction))
}

fn int(n: &str, checks: &[Check]) -> Result<i64, Vec<&'static str>> {
    let Some((_, _, None)) = plain(n) else {
        return Err(vec!["type"]);
    };
    let n = n.parse::<i128>().map_err(|_| vec!["range"])?;
    let within = |c: &Check| match c {
        Check::Limit(Limit::Range {
            low: Some(Number::Int(low)),
            high: Some(Number::Int(high)),
            ..
        }) => n >= i128::from(*low) && n <= i128::from(*high),
        _ => true,
    };
    let read = i64::try_from(n).map_err(|_| vec!["range"])?;
    checks
        .iter()
        .all(within)
        .then_some(read)
        .ok_or(vec!["range"])
}

/// An `int` in its text form, which has one zero.
fn int_text(n: &str) -> Result<i64, Vec<&'static str>> {
    if n == "-0" {
        Err(vec!["type"])
    } else {
        int(n, &[])
    }
}

fn decimal(n: &str, checks: &[Check]) -> Read {
    let Some((negative, whole, fraction)) = plain(n) else {
        return Err(vec!["type"]);
    };
    let fraction = fraction.unwrap_or("");
    let most = checks.iter().find_map(|c| match c {
        Check::Limit(Limit::Scale(n)) => Some(usize::from(*n)),
        _ => None,
    });
    if fraction.len() > most.unwrap_or(18) {
        return Err(vec!["range"]);
    }
    let sign = if negative { "-" } else { "" };
    let units = format!("{sign}{whole}{fraction:0<18}").parse::<i128>();
    units.map(V::Decimal).map_err(|_| vec!["range"])
}

/// A world with these declarations, whose one constant is [`DEFAULT`].
fn world(decls: &[Decl], root: &T) -> World {
    World::with(decls, [root.clone()], [(T::Int, V::Int(DEFAULT))], [], &[])
}

/// Reads a text with both and compares all that came of it.
fn agree(world: &World, decls: &[Decl], ty: &T, json: &[u8]) -> Result<Seen, TestCaseError> {
    let mut seen = Seen::default();
    let tree = parse(json);
    for boundary in [Body, Message, Client, Work, Topic, Row] {
        let mut got = read(world, ty, boundary, json);
        let place = format!(
            "{ty:?} of {decls:?}\nat {boundary:?} from {}",
            String::from_utf8_lossy(json)
        );
        prop_assert_eq!(&got.failed, &None, "{}", &place);
        let tree = match &tree {
            Ok(tree) => tree,
            Err(reason) => {
                prop_assert_eq!(got.refused, Some(*reason), "{}", &place);
                seen.refused += 1;
                continue;
            }
        };
        prop_assert_eq!(got.refused, None, "{}", &place);
        let mut model = Model {
            decls,
            boundary,
            problems: Vec::new(),
            ids: Vec::new(),
        };
        let value = model.read(ty, tree, &[], vec![]);
        prop_assert_eq!(value.is_some(), model.problems.is_empty(), "{}", &place);
        let told: Vec<_> = got.problems.iter().map(|p| (p.0.clone(), p.1)).collect();
        let (whole, mut parts): (Vec<_>, Vec<_>) =
            model.problems.iter().partition(|p| p.0.is_empty());
        parts.extend(whole);
        let expected: Vec<_> = parts.iter().map(|p| (p.0.join("."), p.1)).collect();
        prop_assert_eq!(told, expected, "{}", &place);
        prop_assert_eq!(&got.value, &value, "{}", &place);
        // A generated key is a number there and a text here.
        let mut ids: Vec<_> = got.ids.drain(..).map(|i| (i.0, i.1)).collect();
        for (_, key) in &mut ids {
            if key.starts_with("Uuid") {
                *key = GENERATED.into();
            }
        }
        let mut expected: Vec<_> = model
            .ids
            .iter()
            .map(|i| (i.0.join("."), i.1.clone()))
            .collect();
        ids.sort();
        expected.sort();
        prop_assert_eq!(ids, expected, "{}", &place);
        seen.values += usize::from(value.is_some());
        for (_, code) in &model.problems {
            *seen.codes.entry(code).or_default() += 1;
        }
    }
    Ok(seen)
}

/// What came up in a run.
#[derive(Default, Debug)]
struct Seen {
    refused: usize,
    values: usize,
    codes: BTreeMap<&'static str, usize>,
}

impl Seen {
    fn add(&mut self, other: Seen) {
        self.refused += other.refused;
        self.values += other.values;
        for (code, n) in other.codes {
            *self.codes.entry(code).or_default() += n;
        }
    }
}

/// Runs `test` on random numbers.
fn run(cases: u32, size: usize, test: impl Fn(&[u16]) -> Result<(), TestCaseError>) {
    let mut runner = TestRunner::new(Config {
        cases: if cfg!(miri) { 6 } else { cases },
        failure_persistence: None,
        ..Config::default()
    });
    let numbers = proptest::collection::vec(any::<u16>(), 0..size);
    if let Err(e) = runner.run(&numbers, |n| test(&n)) {
        panic!("{e}");
    }
}

#[test]
fn a_value_comes_back_from_its_json() {
    run(3000, 200, |numbers| {
        let dice = &mut Dice::new(numbers);
        let (decls, root) = random::types(
            dice,
            Kinds {
                all: false,
                forms: true,
            },
        );
        let world = world(&decls, &root);
        let value = random::value(dice, &decls, &root);
        for (to, from) in [
            (Response, Client),
            (Client, Body),
            (Topic, Topic),
            (Work, Work),
            (Row, Row),
        ] {
            let json = write(&world, &root, to, &value).unwrap();
            let got = read(&world, &root, from, &json);
            prop_assert_eq!(got.codes(), [], "{}", &json);
            prop_assert_eq!(&got.value, &Some(value.clone()), "{:?} by {}", &root, &json);
            // And it is JSON that others can read.
            prop_assert!(parse(json.as_bytes()).is_ok(), "{}", &json);
        }
        Ok(())
    });
}

#[test]
fn json_is_read_as_the_model_reads_it() {
    let seen = RefCell::new(Seen::default());
    run(4000, 300, |numbers| {
        let dice = &mut Dice::new(numbers);
        let (decls, root) = random::types(
            dice,
            Kinds {
                all: true,
                forms: true,
            },
        );
        let world = world(&decls, &root);
        let json = random::json(dice, &decls, &root);
        let mut text = String::new();
        json.spelled(dice, &mut text);
        seen.borrow_mut()
            .add(agree(&world, &decls, &root, text.as_bytes())?);
        Ok(())
    });
    if !cfg!(miri) {
        // The cases are worth something only if all of it comes up.
        let seen = seen.into_inner();
        assert!(seen.values > 1000, "{seen:?}");
        for code in ["required", "type", "range", "length", "unknown"] {
            assert!(seen.codes.get(code) > Some(&100), "{code}: {seen:?}");
        }
    }
}

#[test]
fn damaged_json_is_read_as_the_model_reads_it() {
    let seen = RefCell::new(Seen::default());
    run(4000, 300, |numbers| {
        let dice = &mut Dice::new(numbers);
        let (decls, root) = random::types(
            dice,
            Kinds {
                all: true,
                forms: false,
            },
        );
        let world = world(&decls, &root);
        let mut text = String::new();
        random::json(dice, &decls, &root).spelled(dice, &mut text);
        let mut bytes = text.into_bytes();
        for _ in 0..1 + dice.below(3) {
            let at = dice.below(bytes.len() + 1);
            // A piece of JSON's own, or of UTF-8.
            let pieces: [&[u8]; 24] = [
                b"\"", b"\\", b",", b":", b"[", b"]", b"{", b"}", b"0", b".", b"-", b"e", b"+",
                b" ", b"\n", b"null", b"\\u", b"\\ud83c", b"\\udf88", b"\x1f", b"\xff", b"\xc3",
                b"\xa9", b"/",
            ];
            match dice.below(3) {
                0 => drop(bytes.splice(at..at, dice.of(&pieces).iter().copied())),
                1 if at < bytes.len() => drop(bytes.remove(at)),
                _ => bytes.truncate(at),
            }
        }
        seen.borrow_mut().add(agree(&world, &decls, &root, &bytes)?);
        Ok(())
    });
    if !cfg!(miri) {
        let seen = seen.into_inner();
        assert!(seen.refused > 1000 && seen.values > 100, "{seen:?}");
    }
}

#[test]
fn random_bytes_are_read_as_the_model_reads_them() {
    let any_bytes = RefCell::new(0);
    run(4000, 200, |numbers| {
        let dice = &mut Dice::new(numbers);
        let (decls, root) = random::types(
            dice,
            Kinds {
                all: true,
                forms: false,
            },
        );
        let world = world(&decls, &root);
        // Mostly what JSON is made of.
        let common = b"[]{}\"\",,::0123.eE+-tfn\\u truefalsenull";
        let one = |dice: &mut Dice<'_>| match dice.once_in(12) {
            true => dice.below(256) as u8,
            false => *dice.of(common),
        };
        let bytes: Vec<u8> = (0..dice.below(40)).map(|_| one(dice)).collect();
        let seen = agree(&world, &decls, &root, &bytes)?;
        *any_bytes.borrow_mut() += seen.refused;
        Ok(())
    });
    assert!(cfg!(miri) || any_bytes.into_inner() > 1000);
}

#[test]
fn nesting_is_counted_as_the_model_counts_it() {
    run(300, 120, |numbers| {
        let dice = &mut Dice::new(numbers);
        // Around the limit, with objects and arrays mixed.
        let depth = 60 + dice.below(8);
        let (mut open, mut close) = (String::new(), String::new());
        for _ in 0..depth {
            match dice.once_in(2) {
                true => {
                    open += r#"{"a":[],"b":"#;
                    close.insert_str(0, r#","c":{}}"#);
                }
                false => {
                    open += "[0,";
                    close.insert_str(0, ",[]]");
                }
            }
        }
        let json = format!("{open}1{close}");
        for root in [T::Json, T::Int, list(T::Json), map(T::Str, T::Json)] {
            let world = world(&[], &root);
            agree(&world, &[], &root, json.as_bytes())?;
        }
        Ok(())
    });
}

#[test]
fn a_string_is_a_decimal_as_its_text_form_says() {
    // The digits are counted by the decoder and the value is read elsewhere;
    // together they take what the text form of a `decimal` takes.
    use ryo_rt::text::form::{self, Read, ReadError};
    let world = world(&[], &T::Decimal);
    let ok = RefCell::new(0);
    run(4000, 24, |numbers| {
        let dice = &mut Dice::new(numbers);
        let n = dice.below(23);
        let text: String = (0..n).map(|_| *dice.of(b"01290-.e+ ") as char).collect();
        let desc = &world.descs[ryo_rt::desc::DescId::DECIMAL];
        let got = read(&world, &T::Decimal, Row, format!("\"{text}\""));
        let expected = match form::read(desc, &text) {
            Ok(Read::Scalar(ryo_rt::layout::Scalar::Decimal(d))) => {
                *ok.borrow_mut() += 1;
                Ok(V::Decimal(d.0))
            }
            Err(ReadError::Type) => Err("type"),
            Err(ReadError::Range) => Err("range"),
            other => panic!("{other:?}"),
        };
        let code = got.problems.first().map(|p| p.1);
        prop_assert_eq!(
            got.value.ok_or(code.unwrap_or("nothing")),
            expected,
            "{}",
            text
        );
        Ok(())
    });
    assert!(cfg!(miri) || ok.into_inner() > 100);
}
