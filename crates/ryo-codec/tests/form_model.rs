//! Random programs and random pairs against a model of §15.4 written apart
//! from the library: rule by rule over a list of pairs, without a thought for
//! speed, and sharing no code with it. Both give the value, the problems, the
//! ids and the calls, written out.

#![forbid(unsafe_code)]

mod form_support;

use form_support::random::{Choose, Dice, records, world};
use form_support::*;
use proptest::prelude::*;
use proptest::test_runner::Config;
use ryo_codec::form::{Given, Keys, Pairs, Place, node_of};
use ryo_plan::codec::{Boundary, Check, Limit, Number, Presence};
use ryo_plan::common::DefaultValue;

/// A submitted value.
#[derive(Clone, PartialEq, Debug)]
enum V {
    Text(String),
    File(u32),
}

/// A pair whose key was parted at its points.
type Pair<'a> = (Vec<&'a str>, &'a V);

/// What came of one value in the first step.
#[derive(Clone, Debug)]
enum M {
    /// It is there, written out.
    Shown(String),
    /// It has a problem.
    Bad,
    Default(DefaultValue),
    Record(usize, Vec<M>),
    List(Vec<M>),
    /// A record or a list with parts, and a problem of its own.
    BadList(Vec<M>),
}

struct Model<'a> {
    records: &'a [Decl],
    body: bool,
    /// Field and code, in order.
    problems: Vec<(String, &'static str)>,
    ids: Vec<(String, String, u32)>,
}

/// A type without `?` and refinements, whether it is nullable, and its checks.
fn open(ty: &T) -> (&T, bool, Vec<&Check>) {
    match ty {
        T::Null(t) => {
            let (t, _, checks) = open(t);
            (t, true, checks)
        }
        T::With(t, more) => {
            let (t, nullable, mut checks) = open(t);
            checks.extend(more);
            (t, nullable, checks)
        }
        t => (t, false, vec![]),
    }
}

/// Whether a type is a value that one pair can give.
fn single(ty: &T) -> bool {
    let of_parts = matches!(open(ty).0, T::Rec(_) | T::List(_));
    !of_parts
        && !matches!(
            open(ty).0,
            T::Json | T::Bytes | T::Html | T::Map(_) | T::Sum(_)
        )
}

fn is_index(s: &str) -> bool {
    s == "0" || !s.is_empty() && !s.starts_with('0') && s.chars().all(|c| c.is_ascii_digit())
}

impl<'a> Model<'a> {
    fn new(records: &'a [Decl], how: How) -> Model<'a> {
        Model {
            records,
            body: how.body,
            problems: vec![],
            ids: vec![],
        }
    }

    fn record(&self, name: &str) -> (usize, &'a Decl) {
        let i = self.records.iter().position(|r| r.name == name).unwrap();
        (i, &self.records[i])
    }

    /// Rule 1 and 6: whether a key leads to a value.
    fn known(&self, ty: &T, key: &[&str]) -> bool {
        match (open(ty).0, key) {
            (T::Rec(name), [first, rest @ ..]) => {
                let fields = &self.record(name).1.fields;
                let field = fields.iter().find(|f| f.name == *first);
                field.is_some_and(|f| self.known(&f.ty, rest))
            }
            (T::List(elem), []) => single(elem),
            (T::List(elem), [first, rest @ ..]) => {
                matches!(open(elem).0, T::Rec(_)) && is_index(first) && self.known(elem, rest)
            }
            (_, []) => single(ty),
            _ => false,
        }
    }

    fn problem(&mut self, path: &str, code: &'static str) -> M {
        self.problems.push((path.to_owned(), code));
        M::Bad
    }

    /// One value as the form of its type, rules 2 and 4. An empty one never
    /// gets here, but that of a `str`.
    fn form(&self, ty: &T, v: &V) -> Result<String, &'static str> {
        let text = match (ty, v) {
            (T::File, V::File(n)) => return Ok(format!("file {n}")),
            (T::File, V::Text(_)) | (_, V::File(_)) => return Err("type"),
            (_, V::Text(text)) => text,
        };
        let blank = |c: char| matches!(c, ' ' | '\t' | '\n' | '\x0C' | '\r');
        let text = if *ty == T::Str {
            text
        } else {
            text.trim_matches(blank)
        };
        match ty {
            T::Str | T::IdStr(_) => Ok(format!("{text:?}")),
            T::Secret => Ok(format!("secret {text:?}")),
            T::Bool => match text {
                "true" | "on" | "1" => Ok("true".into()),
                "false" | "off" | "0" => Ok("false".into()),
                _ => Err("type"),
            },
            T::Int | T::IdInt(_) => {
                let digits = text.strip_prefix('-').unwrap_or(text);
                if !is_index(digits) || text == "-0" {
                    return Err("type");
                }
                match text.parse::<i64>() {
                    Ok(n) => Ok(n.to_string()),
                    Err(_) => Err("range"),
                }
            }
            T::Choice(cases) => match cases.iter().position(|c| *c == text) {
                Some(i) => Ok(format!("case {i}")),
                None => Err("type"),
            },
            ty => panic!("the model has no {ty:?}"),
        }
    }

    /// Rule 9: the codes of the checks that a value fails.
    fn failed(&self, ty: &T, shown: &str, checks: &[&Check]) -> Vec<&'static str> {
        let mut out = Vec::new();
        for check in checks {
            match check {
                Check::Limit(Limit::Range {
                    low: Some(Number::Int(low)),
                    high: Some(Number::Int(high)),
                    ..
                }) => {
                    let n: i64 = shown.parse().unwrap();
                    if n < *low || n > *high {
                        out.push("range");
                    }
                }
                Check::Limit(Limit::Count { low, high }) => {
                    let quoted = shown.strip_prefix("secret ").unwrap_or(shown);
                    assert!(matches!(ty, T::Str | T::Secret | T::IdStr(_)));
                    // The values of these tests have no escapes when they are
                    // written out, but for a line end.
                    let quoted = quoted.replace("\\n", "n").replace("\\t", "t");
                    let n = quoted.chars().count() as u64 - 2;
                    if n < *low || high.is_some_and(|h| n > h) {
                        out.push("length");
                    }
                }
                check => panic!("the model has no {check:?}"),
            }
        }
        out
    }

    /// A value that is there and not empty, or an empty `str`.
    fn read(&mut self, ty: &T, v: &V, path: &str) -> Result<String, Vec<&'static str>> {
        let (inner, _, checks) = open(ty);
        let shown = self.form(inner, v).map_err(|code| vec![code])?;
        let failed = self.failed(inner, &shown, &checks);
        if !failed.is_empty() {
            return Err(failed);
        }
        if let T::IdInt(t) | T::IdStr(t) = inner {
            self.ids.push((path.to_owned(), shown.clone(), table(t).0));
        }
        Ok(shown)
    }

    /// Rule 3: whether a value is empty as one of its type.
    fn empty(ty: &T, v: &V) -> bool {
        match v {
            V::File(_) => false,
            V::Text(s) if *open(ty).0 == T::Str => s.is_empty(),
            V::Text(s) => s
                .chars()
                .all(|c| matches!(c, ' ' | '\t' | '\n' | '\x0C' | '\r')),
        }
    }

    /// What stands for a value that is absent.
    fn absent(&mut self, ty: &T, presence: Presence, path: &str) -> M {
        let (inner, nullable, _) = open(ty);
        let is_bool = *inner == T::Bool && !nullable && presence != Presence::Optional;
        if is_bool && (self.body || presence == Presence::Required) {
            return M::Shown("false".into());
        }
        match presence {
            Presence::Default(d) => M::Default(d),
            Presence::Optional => M::Shown("absent".into()),
            Presence::Required if nullable => M::Shown("null".into()),
            Presence::Required => match inner {
                T::Rec(name) => self.fields(name, &[], path),
                _ => self.problem(path, "required"),
            },
        }
    }

    /// The value of a type at a path, from the pairs whose keys lead into it.
    /// Each has the rest of its key.
    fn value(&mut self, ty: &T, presence: Presence, pairs: &[Pair<'_>], path: &str) -> M {
        let (inner, nullable, checks) = open(ty);
        if pairs.is_empty() {
            return self.absent(ty, presence, path);
        }
        let may_be_absent = nullable || presence != Presence::Required;
        match inner {
            T::Rec(name) => self.fields(name, pairs, path),
            T::List(elem) if single(elem) => {
                // Rule 3, for each value of the field.
                let there = |p: &&Pair<'_>| !may_be_absent || !Self::empty(elem, p.1);
                let pairs: Vec<&Pair<'_>> = pairs.iter().filter(there).collect();
                if pairs.is_empty() {
                    return self.absent(ty, presence, path);
                }
                let mut items = Vec::new();
                let mut codes = Vec::new();
                for (_, v) in &pairs {
                    if Self::empty(elem, v) && open(elem).1 {
                        items.push(M::Shown("null".into()));
                    } else if Self::empty(elem, v) && *open(elem).0 != T::Str {
                        codes.push("required");
                    } else {
                        match self.read(elem, v, path) {
                            Ok(shown) => items.push(M::Shown(shown)),
                            Err(failed) => codes.extend(failed),
                        }
                    }
                }
                codes.extend(Self::counted(pairs.len(), &checks));
                // By the order of the table.
                let bad = !codes.is_empty();
                for code in ["required", "type", "range", "length"] {
                    for _ in codes.iter().filter(|c| **c == code) {
                        self.problem(path, code);
                    }
                }
                if bad { M::Bad } else { M::List(items) }
            }
            T::List(elem) => {
                let mut indices: Vec<&str> = Vec::new();
                for (key, _) in pairs {
                    if !indices.contains(&key[0]) {
                        indices.push(key[0]);
                    }
                }
                // As numbers with as many digits as there are, written with
                // zeros in front.
                let width = indices.iter().map(|i| i.len()).max().unwrap();
                indices.sort_by_key(|i| format!("{i:0>width$}"));
                let failed = Self::counted(indices.len(), &checks);
                for code in &failed {
                    self.problem(path, code);
                }
                let mut items = Vec::new();
                for i in indices {
                    let of_it: Vec<Pair<'_>> = pairs
                        .iter()
                        .filter(|p| p.0[0] == i)
                        .map(|p| (p.0[1..].to_vec(), p.1))
                        .collect();
                    let path = format!("{path}.{i}");
                    items.push(self.value(elem, Presence::Required, &of_it, &path));
                }
                if failed.is_empty() {
                    M::List(items)
                } else {
                    M::BadList(items)
                }
            }
            // Rule 5: the last one counts.
            _ => {
                let v = pairs.last().unwrap().1;
                if Self::empty(ty, v) {
                    if may_be_absent {
                        return self.absent(ty, presence, path);
                    }
                    if *inner != T::Str {
                        return self.problem(path, "required");
                    }
                }
                match self.read(ty, v, path) {
                    Ok(shown) => M::Shown(shown),
                    Err(codes) => {
                        for code in codes {
                            self.problem(path, code);
                        }
                        M::Bad
                    }
                }
            }
        }
    }

    fn counted(n: usize, checks: &[&Check]) -> Vec<&'static str> {
        let fails = |c: &&&Check| match c {
            Check::Limit(Limit::Count { low, high }) => {
                (n as u64) < *low || high.is_some_and(|h| n as u64 > h)
            }
            c => panic!("the model has no {c:?} of a list"),
        };
        checks.iter().filter(fails).map(|_| "length").collect()
    }

    fn fields(&mut self, name: &str, pairs: &[Pair<'_>], path: &str) -> M {
        let (i, record) = self.record(name);
        let mut parts = Vec::new();
        for f in &record.fields {
            let of_it: Vec<Pair<'_>> = pairs
                .iter()
                .filter(|p| p.0[0] == f.name)
                .map(|p| (p.0[1..].to_vec(), p.1))
                .collect();
            let path = match path {
                "" => f.name.clone(),
                path => format!("{path}.{}", f.name),
            };
            parts.push(self.value(&f.ty, f.presence, &of_it, &path));
        }
        M::Record(i, parts)
    }
}

/// The second step: every record, inner before outer.
struct Finish<'a> {
    records: &'a [Decl],
    invariants: &'a [Vec<bool>],
    /// Whether there is a problem.
    wrong: bool,
    calls: Vec<u32>,
    /// The messages of the invariants that failed.
    failed: Vec<String>,
}

impl Finish<'_> {
    /// Whether there is a problem in a value.
    fn broken(m: &M) -> bool {
        match m {
            M::Bad | M::BadList(_) => true,
            M::Shown(_) | M::Default(_) => false,
            M::Record(_, parts) | M::List(parts) => parts.iter().any(Self::broken),
        }
    }

    fn default(&mut self, d: DefaultValue) -> String {
        match d {
            DefaultValue::Constant(c) => ["70", "\"seventy\"", "true", "null"][c.0 as usize].into(),
            DefaultValue::Computed(f) => {
                self.calls.push(f.0);
                ["80", "\"eighty\"", "true"][f.0 as usize].into()
            }
        }
    }

    /// The value written out, and `None` for one that is broken or is not
    /// finished. `wanted`: whether a sound record around it has an invariant.
    fn finish(&mut self, m: &M, wanted: bool) -> Option<String> {
        match m {
            M::Bad => None,
            M::Shown(s) => Some(s.clone()),
            M::Default(_) => panic!("a default belongs to a record"),
            M::List(parts) | M::BadList(parts) => {
                let mut wanted = wanted;
                let mut shown = Some(Vec::new());
                for part in parts {
                    let failed = self.failed.len();
                    let one = self.finish(part, wanted);
                    // Whatever surrounds a record that failed is broken too.
                    wanted &= failed == self.failed.len();
                    shown = shown.zip(one).map(|(mut all, one)| {
                        all.push(one);
                        all
                    });
                }
                shown.map(|s| format!("[{}]", s.join(", ")))
            }
            M::Record(i, parts) => {
                let record = &self.records[*i];
                let sound = !Self::broken(m);
                let mut wanted = sound && (wanted || !record.requires.is_empty());
                let mut inner = Vec::new();
                for part in parts {
                    let failed = self.failed.len();
                    inner.push(match part {
                        M::Default(_) => None,
                        part => self.finish(part, wanted),
                    });
                    wanted &= failed == self.failed.len();
                }
                let whole = parts.iter().zip(&inner);
                let whole = whole.fold(true, |all, (part, shown)| {
                    all && (shown.is_some() || matches!(part, M::Default(_)))
                });
                if !sound || !whole || self.wrong && !wanted {
                    return None;
                }
                let mut fields = Vec::new();
                for ((part, shown), f) in parts.iter().zip(inner).zip(&record.fields) {
                    let shown = match part {
                        M::Default(d) => self.default(*d),
                        _ => shown.unwrap(),
                    };
                    fields.push(format!("{}: {shown}", f.name));
                }
                let mut holds = true;
                for (function, message) in &record.requires {
                    let before = self.calls.iter().filter(|c| *c == function).count();
                    self.calls.push(*function);
                    let answers = &self.invariants[*i];
                    if !answers[before.min(answers.len() - 1)] {
                        self.failed.push(message.clone());
                        self.wrong = true;
                        holds = false;
                    }
                }
                holds.then(|| format!("{{{}}}", fields.join(", ")))
            }
        }
    }
}

/// How the root is read.
#[derive(Clone, Copy, PartialEq, Debug)]
struct How {
    body: bool,
    /// Under this name, and whether it has a default.
    named: Option<(&'static str, bool)>,
}

/// What the rules give for these pairs, without messages other than those of
/// invariants.
fn model(
    records: &[Decl],
    invariants: &[Vec<bool>],
    root: &T,
    how: How,
    pairs: &[(String, V)],
) -> Got {
    let mut model = Model::new(records, how);
    let mut known: Vec<Pair<'_>> = Vec::new();
    for (key, v) in pairs {
        let mut key: Vec<&str> = key.split('.').collect();
        if let Some((name, _)) = how.named {
            if key[0] != name {
                continue;
            }
            key.remove(0);
        }
        if model.known(root, &key) {
            known.push((key, v));
        }
    }
    let m = match how.named {
        // The record of a whole input is always there.
        None => {
            let T::Rec(name) = open(root).0 else {
                panic!("the root is a record")
            };
            model.fields(name, &known, "")
        }
        Some((name, default)) => {
            let presence = match default {
                true => Presence::Default(DefaultValue::Constant(ryo_plan::id::ConstId(0))),
                false => Presence::Required,
            };
            model.value(root, presence, &known, name)
        }
    };
    if let M::Default(_) = m {
        return Got {
            absent: true,
            ..Got::default()
        };
    }
    let mut finish = Finish {
        records,
        invariants,
        wrong: !model.problems.is_empty(),
        calls: vec![],
        failed: vec![],
    };
    let shown = finish.finish(&m, false);
    let own = model
        .problems
        .into_iter()
        .map(|(f, c)| (f, c, String::new()));
    let failed = finish
        .failed
        .into_iter()
        .map(|m| (String::new(), "require", m));
    let problems: Vec<_> = own.chain(failed).collect();
    Got {
        value: shown.filter(|_| problems.is_empty()),
        problems,
        ids: model.ids,
        refused: None,
        absent: false,
        calls: finish.calls,
    }
}

const LEAVES: Choose = Choose {
    leaves: |d| match d.below(16) {
        0..=2 => T::Int,
        3..=5 => T::Str,
        6..=8 => T::Bool,
        9 => T::Secret,
        10 => T::Choice(vec!["1", "x"]),
        11 => T::IdInt("Tag"),
        12 => T::IdStr("Country"),
        13 => T::File,
        14 => T::Json,
        _ => T::Map(Box::new(T::Str)),
    },
    rules: true,
};

/// A key that leads somewhere, more often than not, and the type there.
fn key<'t>(
    d: &mut Dice<'_>,
    records: &'t [Decl],
    root: &'t T,
    named: Option<&'t str>,
) -> (Vec<&'t str>, &'t T) {
    let mut parts: Vec<&str> = named.into_iter().collect();
    let mut ty = root;
    loop {
        if d.once_in(24) {
            parts.push(d.pick(&["a", "zz", "", "00", "01", "0", "+1", "a b", "it"]));
        }
        ty = match open(ty).0 {
            T::Rec(name) => {
                let record = records.iter().find(|r| r.name == *name).unwrap();
                // Sometimes all fields of a record at once: see `pairs`.
                if record.fields.is_empty() || d.once_in(if parts.is_empty() { 4 } else { 2 }) {
                    break;
                }
                let field = d.pick(&record.fields);
                parts.push(&field.name);
                &field.ty
            }
            T::List(elem) if !single(elem) => {
                parts.push(d.pick(&["0", "1", "2", "10", "9", "99999999999999999999", "100"]));
                elem
            }
            _ => break,
        };
        if parts.len() > 12 {
            break;
        }
    }
    if d.once_in(24) {
        parts.pop();
    }
    (parts, ty)
}

fn value(d: &mut Dice<'_>, ty: &T, values: Values) -> V {
    let elem = match open(ty).0 {
        T::List(elem) => elem,
        _ => ty,
    };
    let fits: &[&str] = match open(elem).0 {
        T::Int | T::IdInt(_) => &["1", "2", " 4 "],
        T::Bool => &["on", "0", "true", "off", "1", "false"],
        T::Choice(cases) => cases,
        T::File if values.files => return V::File(d.below(3) as u32),
        T::Str | T::Secret | T::IdStr(_) => &["x", "y", "é", "z"],
        _ => &[""],
    };
    if values.tidy || !d.once_in(4) {
        return V::Text((*d.pick(fits)).to_owned());
    }
    if values.files && d.once_in(6) {
        return V::File(d.below(3) as u32);
    }
    let texts = [
        "1",
        "",
        "x",
        "0",
        " ",
        "on",
        "true",
        "false",
        "-3",
        " 1 ",
        "abc",
        "\n",
        "01",
        "-0",
        "7",
        "99999999999999999999",
        "é",
        "off",
    ];
    V::Text((*d.pick(&texts)).to_owned())
}

/// What kind of values there are in a case.
#[derive(Clone, Copy)]
struct Values {
    files: bool,
    /// Whether all of them fit their types.
    tidy: bool,
}

/// Adds a pair, or one for each field of a record that has a value of its
/// own.
fn pairs(d: &mut Dice<'_>, case: &Case, values: Values, out: &mut Vec<(String, V)>) {
    let named = case.how.named.map(|n| n.0);
    let (parts, ty) = key(d, &case.records, &case.root, named);
    let key = parts.join(".");
    let T::Rec(name) = open(ty).0 else {
        out.push((key, value(d, ty, values)));
        return;
    };
    let record = case.records.iter().find(|r| r.name == *name).unwrap();
    for f in record
        .fields
        .iter()
        .filter(|f| !matches!(open(&f.ty).0, T::Rec(_)))
    {
        let key = match &*key {
            "" => f.name.clone(),
            key => format!("{key}.{}", f.name),
        };
        out.push((key, value(d, &f.ty, values)));
    }
    if record.fields.is_empty() {
        out.push((key, value(d, ty, values)));
    }
}

struct Case {
    records: Vec<Decl>,
    invariants: Vec<Vec<bool>>,
    root: T,
    how: How,
    pairs: Vec<(String, V)>,
}

fn case(types: &[u8], given: &[u8]) -> Case {
    let d = &mut Dice(types);
    let how = How {
        body: d.below(2) == 0,
        named: *d.pick(&[None, None, None, Some(("it", false)), Some(("it", true))]),
    };
    let records = records(d, LEAVES);
    let last = T::rec(format!("R{}", records.len() - 1));
    let root = match how.named {
        None => last,
        // The last field of a record is as good a type as any.
        Some(_) => match records.last().unwrap().fields.last() {
            Some(f) if d.below(2) == 0 => f.ty.clone(),
            _ => last,
        },
    };
    let mut invariants = Vec::new();
    for _ in &records {
        invariants.push((0..4).map(|_| !d.once_in(3)).collect());
    }
    let mut case = Case {
        records,
        invariants,
        root,
        how,
        pairs: vec![],
    };
    let d = &mut Dice(given);
    let mut all = Vec::new();
    let values = Values {
        files: d.once_in(2),
        tidy: d.once_in(2),
    };
    while !d.0.is_empty() {
        pairs(d, &case, values, &mut all);
    }
    case.pairs = all;
    case
}

/// Compares the two for one case, and tells what kind of case it was.
fn compare(types: &[u8], given: &[u8]) -> Result<Got, TestCaseError> {
    let case = case(types, given);
    let expected = model(
        &case.records,
        &case.invariants,
        &case.root,
        case.how,
        &case.pairs,
    );
    let world = world(
        &case.records,
        std::slice::from_ref(&case.root),
        &case.invariants,
    );
    let place = Place {
        input: 0,
        boundary: match case.how.body {
            true => Boundary::Form,
            false => Boundary::Query,
        },
        keys: match case.how.named {
            None => Keys::Fields,
            Some((name, default)) => Keys::Named { name, default },
        },
    };
    let mut pairs = Pairs::new();
    for (key, v) in &case.pairs {
        let v: Given<'_> = match v {
            V::Text(s) => s.as_str().into(),
            V::File(n) => Given::File(*n),
        };
        pairs.push(key.as_str(), v).unwrap();
    }
    // What a key leads to is asked apart from the reading.
    let program = world.program(world.root(0)).unwrap();
    let rules = Model::new(&case.records, case.how);
    for (key, _) in &case.pairs {
        let mut parts: Vec<&str> = key.split('.').collect();
        let name = case.how.named.map(|(name, _)| name);
        let own = name.is_none_or(|name| parts.remove(0) == name);
        let known = own && rules.known(&case.root, &parts);
        let node = node_of(&program, name, key);
        prop_assert_eq!(node.is_some(), known, "{}", key);
    }
    let mut got = read_pairs(&world, world.root(0), place, &pairs);
    // The model has no messages but those of the invariants.
    for p in &mut got.problems {
        if p.1 != "require" {
            p.2.clear();
        }
    }
    prop_assert_eq!(
        &got,
        &expected,
        "\n{:#?}\nas {:?} {:?} with {:?}",
        &case.records,
        &case.root,
        case.how,
        &case.pairs
    );
    if case.pairs.iter().all(|p| matches!(p.1, V::Text(_))) {
        // The same from the text of a query string.
        let query = pairs.to_query();
        let again = Pairs::strict(query.as_bytes()).unwrap();
        prop_assert_eq!(&again, &pairs);
    }
    Ok(got)
}

fn config() -> Config {
    Config {
        cases: 32_000,
        failure_persistence: None,
        max_shrink_iters: 20_000,
        ..Config::default()
    }
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn what_is_read_is_what_the_rules_say_15_4(
        types in proptest::collection::vec(any::<u8>(), 0..90),
        pairs in proptest::collection::vec(any::<u8>(), 0..200),
    ) {
        compare(&types, &pairs)?;
    }
}

/// The random cases are worth something only if they come to all ends.
#[test]
fn the_random_cases_reach_every_outcome() {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;
    let mut runner = TestRunner::deterministic();
    let bytes = |n| proptest::collection::vec(any::<u8>(), 0..n);
    let (mut good, mut absent, mut calls, mut ids, mut elements) = (0, 0, 0, 0, 0);
    let mut codes = std::collections::BTreeMap::new();
    for _ in 0..4000 {
        let types = bytes(90).new_tree(&mut runner).unwrap().current();
        let pairs = bytes(200).new_tree(&mut runner).unwrap().current();
        let got = compare(&types, &pairs).unwrap();
        good += u32::from(got.value.is_some());
        absent += u32::from(got.absent);
        calls += u32::from(!got.calls.is_empty());
        ids += u32::from(!got.ids.is_empty());
        elements += u32::from(got.value.is_some_and(|v| v.contains("}, {")));
        for p in got.problems {
            *codes.entry(p.1).or_insert(0) += 1;
        }
    }
    let seen = [good, absent, calls, ids, elements];
    let expected = ["length", "range", "require", "required", "type"];
    assert!(codes.keys().eq(&expected), "{codes:?}");
    assert!(codes.values().all(|n| *n > 25), "{codes:?}");
    assert!(seen.iter().all(|n| *n > 25), "{seen:?}");
}
