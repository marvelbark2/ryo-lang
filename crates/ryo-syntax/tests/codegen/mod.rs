//! The generator of `src/kinds/generated.rs` and `src/ast/generated.rs`
//! from `src/kinds/syntax.desc` (task T-FE-01).
//!
//! It is test code: `tests/generated.rs` runs it into memory and compares the
//! result with the checked-in files, so the checked-in files cannot go stale
//! without a failing test, and nothing is generated at build time. See the
//! notation at the head of `syntax.desc`.
//!
//! The generator also checks the description: names resolve, kind names are
//! unique, every `@after` names an anchor of its node, and no two fields of
//! one node can return the same child (a field whose possible kinds meet
//! another's must search a different region, or take a different `@nth`).

#![allow(dead_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

// ── The description ─────────────────────────────────────────────────────────

/// A token kind.
#[derive(Debug, Clone)]
pub struct Tok {
    pub name: String,
    pub text: Option<String>,
    pub class: TokClass,
    pub doc: String,
}

/// What sort of token a kind is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TokClass {
    Punct,
    Markup,
    Class,
    Word(String),
    Extra,
}

/// How a production appears in a tree.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Real {
    Node,
    Wrap,
    Choice,
    Inline,
    Token,
    Fragment,
}

impl Real {
    fn rust(self) -> &'static str {
        match self {
            Real::Node => "Node",
            Real::Wrap => "Wrap",
            Real::Choice => "Choice",
            Real::Inline => "Inline",
            Real::Token => "Token",
            Real::Fragment => "Fragment",
        }
    }
}

/// Where a field searches.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FieldRegion {
    Any,
    Start,
    After(Vec<String>),
}

/// An accessor of a node.
#[derive(Debug, Clone)]
pub struct Field {
    pub name: String,
    /// The alternatives of the field's type, as written.
    pub ty: Vec<String>,
    pub many: bool,
    pub region: FieldRegion,
    pub nth: usize,
}

/// The node-related part of a production or extra node.
#[derive(Debug, Clone, Default)]
pub struct NodeDef {
    pub doc: String,
    pub stand: Vec<String>,
    pub texts: Vec<String>,
    pub anchors: Vec<Vec<String>>,
    pub fields: Vec<Field>,
    pub manual: Vec<String>,
}

/// A production of the grammar.
#[derive(Debug, Clone)]
pub struct Prod {
    pub name: String,
    pub id: String,
    pub section: String,
    pub real: Real,
    /// The kind's name (for `token` productions, the token kind).
    pub kind: String,
    pub category: bool,
    pub exempt: bool,
    pub sha: String,
    pub def: NodeDef,
}

/// A node kind the grammar does not name.
#[derive(Debug, Clone)]
pub struct ExtraNode {
    pub kind: String,
    pub rust: String,
    pub doc: String,
    pub def: NodeDef,
}

/// The whole description.
#[derive(Debug, Clone, Default)]
pub struct Desc {
    pub tokens: Vec<Tok>,
    pub prods: Vec<Prod>,
    pub extras: Vec<ExtraNode>,
}

enum Last {
    None,
    Prod(usize),
    Extra(usize),
}

/// Parses the description; every error names its line.
pub fn parse(src: &str) -> Result<Desc, String> {
    let mut d = Desc::default();
    let mut last = Last::None;
    for (i, raw) in src.lines().enumerate() {
        let line_no = i + 1;
        let err = |m: &str| format!("syntax.desc:{line_no}: {m}");
        if raw.trim().is_empty() || raw.trim_start().starts_with('#') {
            continue;
        }
        if let Some(sub) = raw.strip_prefix("  ") {
            let def = match last {
                Last::Prod(p) => &mut d.prods[p].def,
                Last::Extra(e) => &mut d.extras[e].def,
                Last::None => return Err(err("indented line with no production above it")),
            };
            parse_sub(sub.trim(), def).map_err(|m| err(&m))?;
            continue;
        }
        let (main, doc) = match raw.split_once(" -- ") {
            Some((m, doc)) => (m, doc.trim().to_string()),
            None => (raw, String::new()),
        };
        let words: Vec<&str> = main.split_whitespace().collect();
        match words.as_slice() {
            ["token", name, rest @ ..] => {
                last = Last::None;
                let (text, class) = match rest {
                    ["class"] => (None, TokClass::Class),
                    [t] => (Some(unquote(t).map_err(|m| err(&m))?), TokClass::Punct),
                    [t, "markup"] => (Some(unquote(t).map_err(|m| err(&m))?), TokClass::Markup),
                    _ => return Err(err("bad token line")),
                };
                d.tokens.push(Tok {
                    name: name.to_string(),
                    text,
                    class,
                    doc,
                });
            }
            ["word", name, text, class] => {
                last = Last::None;
                if !["reserved", "header", "body"].contains(class) {
                    return Err(err("word class must be reserved, header or body"));
                }
                d.tokens.push(Tok {
                    name: name.to_string(),
                    text: Some(text.to_string()),
                    class: TokClass::Word(class.to_string()),
                    doc,
                });
            }
            ["extra", "token", name] => {
                last = Last::None;
                d.tokens.push(Tok {
                    name: name.to_string(),
                    text: None,
                    class: TokClass::Extra,
                    doc,
                });
            }
            ["extra", "node", name, rust] => {
                d.extras.push(ExtraNode {
                    kind: name.to_string(),
                    rust: rust.to_string(),
                    doc,
                    def: NodeDef::default(),
                });
                last = Last::Extra(d.extras.len() - 1);
            }
            ["prod", name, id, section, rest @ ..] => {
                let mut real = None;
                let mut kind = None;
                let mut category = false;
                let mut exempt = false;
                let mut sha = None;
                let mut iter = rest.iter();
                while let Some(w) = iter.next() {
                    match *w {
                        "node" => real = Some(Real::Node),
                        "wrap" => real = Some(Real::Wrap),
                        "choice" => real = Some(Real::Choice),
                        "inline" => real = Some(Real::Inline),
                        "token" => real = Some(Real::Token),
                        "fragment" => {
                            real = Some(Real::Fragment);
                            kind = Some(
                                iter.next()
                                    .ok_or_else(|| err("fragment needs a kind"))?
                                    .to_string(),
                            );
                        }
                        "category" => category = true,
                        "exempt" => exempt = true,
                        w if w.starts_with("sha=") => sha = Some(w[4..].to_string()),
                        w => return Err(err(&format!("unknown word `{w}` in prod line"))),
                    }
                }
                let real = real.ok_or_else(|| err("prod needs a realisation"))?;
                let kind = match real {
                    Real::Token => name.to_string(),
                    Real::Fragment => kind.unwrap_or_default(),
                    _ => upper_snake(name),
                };
                d.prods.push(Prod {
                    name: name.to_string(),
                    id: id.to_string(),
                    section: section.to_string(),
                    real,
                    kind,
                    category,
                    exempt,
                    sha: sha.ok_or_else(|| err("prod needs sha="))?,
                    def: NodeDef::default(),
                });
                last = Last::Prod(d.prods.len() - 1);
            }
            _ => return Err(err("unrecognised line")),
        }
    }
    Ok(d)
}

fn parse_sub(sub: &str, def: &mut NodeDef) -> Result<(), String> {
    let (head, rest) = sub.split_once(' ').unwrap_or((sub, ""));
    match head {
        "doc" => {
            if !def.doc.is_empty() {
                def.doc.push(' ');
            }
            def.doc.push_str(rest.trim());
        }
        "stand" => def
            .stand
            .extend(rest.split_whitespace().map(str::to_string)),
        "texts" => def
            .texts
            .extend(rest.split_whitespace().map(str::to_string)),
        "anchors" => {
            for set in rest.split_whitespace() {
                def.anchors
                    .push(set.split('|').map(str::to_string).collect());
            }
        }
        "manual" => def.manual.push(rest.trim().to_string()),
        "field" => {
            let (name, spec) = rest.split_once(':').ok_or("field needs `name: type`")?;
            let mut parts = spec.split_whitespace();
            let ty = parts.next().ok_or("field needs a type")?;
            let (ty, many) = match ty.strip_suffix('*') {
                Some(t) => (t, true),
                None => (ty, false),
            };
            let mut region = FieldRegion::Any;
            let mut nth = 0;
            for p in parts {
                if p == "@start" {
                    region = FieldRegion::Start;
                } else if let Some(set) =
                    p.strip_prefix("@after(").and_then(|s| s.strip_suffix(')'))
                {
                    region = FieldRegion::After(set.split('|').map(str::to_string).collect());
                } else if let Some(n) = p.strip_prefix("@nth(").and_then(|s| s.strip_suffix(')')) {
                    nth = n.parse().map_err(|_| "bad @nth")?;
                } else {
                    return Err(format!("unknown selector `{p}`"));
                }
            }
            def.fields.push(Field {
                name: name.trim().to_string(),
                ty: ty.split('|').map(str::to_string).collect(),
                many,
                region,
                nth,
            });
        }
        other => return Err(format!("unknown sub-line `{other}`")),
    }
    Ok(())
}

fn unquote(s: &str) -> Result<String, String> {
    s.strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .map(str::to_string)
        .ok_or_else(|| format!("expected a quoted text, found `{s}`"))
}

/// `fn_decl` → `FN_DECL`.
pub fn upper_snake(s: &str) -> String {
    s.to_ascii_uppercase()
}

/// `fn_decl` → `FnDecl`; `LOWER` → `Lower`; `IF_KW` → `IfKw`.
pub fn camel(s: &str) -> String {
    let mut out = String::new();
    for part in s.split('_').filter(|p| !p.is_empty()) {
        let mut cs = part.chars();
        if let Some(c) = cs.next() {
            out.push(c.to_ascii_uppercase());
            out.extend(cs.map(|c| c.to_ascii_lowercase()));
        }
    }
    out
}

// ── The resolved model ──────────────────────────────────────────────────────

/// A symbol of the description, resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sym {
    /// A token kind (index into `Model::tokens`).
    Token(usize),
    /// A production (index into `Desc::prods`).
    Prod(usize),
    /// An extra node (index into `Desc::extras`).
    Extra(usize),
}

/// What a field or variant holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ty {
    /// A node struct.
    Struct(String),
    /// A generated enumeration.
    Enum(String),
    /// A token wrapper.
    Wrapper(String),
    /// A bare token.
    Token,
}

/// One variant of a generated enumeration.
#[derive(Debug, Clone)]
pub struct Variant {
    pub name: String,
    pub ty: Ty,
    /// The kinds the variant is cast from (for a nested enum, all of its kinds).
    pub kinds: BTreeSet<String>,
    /// For a token or wrapper variant, the kinds checked directly.
    pub direct: Vec<String>,
}

/// The description with every name resolved and every derived fact computed.
#[derive(Debug)]
pub struct Model {
    pub desc: Desc,
    /// Every kind in order: tokens, node kinds, abstract kinds.
    pub kinds: Vec<KindInfo>,
    pub token_count: usize,
    pub node_count: usize,
    by_name: BTreeMap<String, Sym>,
    kind_index: BTreeMap<String, usize>,
}

/// A kind with what the generated tables say about it.
#[derive(Debug, Clone)]
pub struct KindInfo {
    pub name: String,
    pub doc: String,
    pub class: KindClass,
    /// For a production's kind: the index of the production.
    pub prod: Option<usize>,
}

/// Where a kind appears.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KindClass {
    Token(usize),
    Node,
    Abstract,
}

impl Model {
    pub fn new(desc: Desc) -> Result<Model, String> {
        let mut by_name = BTreeMap::new();
        let mut kinds = Vec::new();
        for (i, t) in desc.tokens.iter().enumerate() {
            if by_name.insert(t.name.clone(), Sym::Token(i)).is_some() {
                return Err(format!("duplicate name `{}`", t.name));
            }
            let doc = token_doc(t);
            kinds.push(KindInfo {
                name: t.name.clone(),
                doc,
                class: KindClass::Token(i),
                prod: None,
            });
        }
        let token_count = kinds.len();
        for (i, p) in desc.prods.iter().enumerate() {
            if p.real == Real::Token {
                if !matches!(by_name.get(&p.name), Some(Sym::Token(_))) {
                    return Err(format!(
                        "token production `{}` has no token kind of its name",
                        p.name
                    ));
                }
                continue;
            }
            if by_name.insert(p.name.clone(), Sym::Prod(i)).is_some() {
                return Err(format!("duplicate name `{}`", p.name));
            }
        }
        for (i, e) in desc.extras.iter().enumerate() {
            if by_name.insert(e.kind.clone(), Sym::Extra(i)).is_some() {
                return Err(format!("duplicate name `{}`", e.kind));
            }
        }
        // Node kinds: productions that can be nodes, then extra nodes.
        for (i, p) in desc.prods.iter().enumerate() {
            if matches!(p.real, Real::Node | Real::Wrap) {
                kinds.push(KindInfo {
                    name: p.kind.clone(),
                    doc: prod_doc(p),
                    class: KindClass::Node,
                    prod: Some(i),
                });
            }
        }
        for e in &desc.extras {
            kinds.push(KindInfo {
                name: e.kind.clone(),
                doc: e.doc.clone(),
                class: KindClass::Node,
                prod: None,
            });
        }
        let node_count = kinds.len() - token_count;
        for (i, p) in desc.prods.iter().enumerate() {
            if matches!(p.real, Real::Choice | Real::Inline | Real::Fragment) {
                kinds.push(KindInfo {
                    name: p.kind.clone(),
                    doc: prod_doc(p),
                    class: KindClass::Abstract,
                    prod: Some(i),
                });
            }
        }
        let mut kind_index = BTreeMap::new();
        for (i, k) in kinds.iter().enumerate() {
            if kind_index.insert(k.name.clone(), i).is_some() {
                return Err(format!("duplicate kind name `{}`", k.name));
            }
        }
        // Token productions name their token kind.
        for (i, p) in desc.prods.iter().enumerate() {
            if p.real == Real::Token {
                let ki = kind_index[&p.name];
                kinds[ki].prod = Some(i);
            }
        }
        let m = Model {
            desc,
            kinds,
            token_count,
            node_count,
            by_name,
            kind_index,
        };
        m.check()?;
        Ok(m)
    }

    pub fn sym(&self, name: &str) -> Result<Sym, String> {
        self.by_name
            .get(name)
            .copied()
            .ok_or_else(|| format!("unknown name `{name}`"))
    }

    fn token(&self, i: usize) -> &Tok {
        &self.desc.tokens[i]
    }

    fn prod(&self, i: usize) -> &Prod {
        &self.desc.prods[i]
    }

    /// The node definition behind a symbol, with its kind and struct name.
    fn node_def(&self, s: Sym) -> Option<(&NodeDef, String, String)> {
        match s {
            Sym::Prod(i) => {
                let p = self.prod(i);
                Some((&p.def, p.kind.clone(), self.struct_name(i)?))
            }
            Sym::Extra(i) => {
                let e = &self.desc.extras[i];
                Some((&e.def, e.kind.clone(), e.rust.clone()))
            }
            Sym::Token(_) => None,
        }
    }

    /// The node struct of a production, if it can be a node.
    pub fn struct_name(&self, i: usize) -> Option<String> {
        let p = self.prod(i);
        match p.real {
            Real::Node => Some(camel(&p.name)),
            Real::Wrap => Some(format!("{}Node", camel(&p.name))),
            _ => None,
        }
    }

    /// The token kinds a production stands for, if it is a choice of tokens.
    pub fn token_choice(&self, i: usize) -> Option<Vec<String>> {
        let p = self.prod(i);
        if p.real != Real::Choice {
            return None;
        }
        let mut out = Vec::new();
        for s in &p.def.stand {
            match self.sym(s).ok()? {
                Sym::Token(t) => out.push(self.token(t).name.clone()),
                Sym::Prod(q) => out.extend(self.token_choice(q)?),
                Sym::Extra(_) => return None,
            }
        }
        Some(out)
    }

    /// Whether a production gets a token wrapper type.
    pub fn is_wrapper(&self, i: usize) -> bool {
        !self.prod(i).exempt && self.token_choice(i).is_some()
    }

    /// The type that stands for a symbol where it is a field's type or a variant.
    pub fn sym_ty(&self, s: Sym) -> Ty {
        match s {
            Sym::Token(_) => Ty::Token,
            Sym::Extra(e) => Ty::Struct(self.desc.extras[e].rust.clone()),
            Sym::Prod(i) => {
                let p = self.prod(i);
                if self.is_wrapper(i) {
                    Ty::Wrapper(camel(&p.name))
                } else {
                    match p.real {
                        Real::Node => Ty::Struct(camel(&p.name)),
                        Real::Wrap | Real::Choice => Ty::Enum(camel(&p.name)),
                        _ => Ty::Token,
                    }
                }
            }
        }
    }

    /// The variants of the enumeration of a choice or wrap production.
    pub fn variants(&self, i: usize) -> Result<Vec<Variant>, String> {
        let p = self.prod(i);
        let mut out = Vec::new();
        if p.real == Real::Wrap {
            out.push(Variant {
                name: "Node".into(),
                ty: Ty::Struct(self.struct_name(i).unwrap_or_default()),
                kinds: [p.kind.clone()].into(),
                direct: vec![p.kind.clone()],
            });
        }
        for s in &p.def.stand {
            self.push_variants(self.sym(s)?, &mut out)?;
        }
        let mut names = BTreeSet::new();
        let mut seen: BTreeMap<String, String> = BTreeMap::new();
        for v in &out {
            if !names.insert(v.name.clone()) {
                return Err(format!("`{}`: two variants named `{}`", p.name, v.name));
            }
            for k in &v.kinds {
                if let Some(prev) = seen.insert(k.clone(), v.name.clone()) {
                    return Err(format!(
                        "`{}`: kind {k} reaches both `{prev}` and `{}`",
                        p.name, v.name
                    ));
                }
            }
        }
        Ok(out)
    }

    fn push_variants(&self, s: Sym, out: &mut Vec<Variant>) -> Result<(), String> {
        match s {
            Sym::Token(t) => {
                let name = self.token(t).name.clone();
                out.push(Variant {
                    name: camel(name.strip_suffix("_KW").unwrap_or(&name)),
                    ty: Ty::Token,
                    kinds: [name.clone()].into(),
                    direct: vec![name],
                });
            }
            Sym::Extra(e) => {
                let x = &self.desc.extras[e];
                out.push(Variant {
                    name: x.rust.clone(),
                    ty: Ty::Struct(x.rust.clone()),
                    kinds: [x.kind.clone()].into(),
                    direct: vec![x.kind.clone()],
                });
            }
            Sym::Prod(i) => {
                let p = self.prod(i);
                if self.is_wrapper(i) {
                    let kinds = self.token_choice(i).unwrap_or_default();
                    out.push(Variant {
                        name: camel(&p.name),
                        ty: Ty::Wrapper(camel(&p.name)),
                        kinds: kinds.iter().cloned().collect(),
                        direct: kinds,
                    });
                } else if p.real == Real::Node {
                    out.push(Variant {
                        name: camel(&p.name),
                        ty: Ty::Struct(camel(&p.name)),
                        kinds: [p.kind.clone()].into(),
                        direct: vec![p.kind.clone()],
                    });
                } else if p.category && matches!(p.real, Real::Choice | Real::Wrap) {
                    let kinds = self.castable(Sym::Prod(i))?;
                    out.push(Variant {
                        name: camel(&p.name),
                        ty: Ty::Enum(camel(&p.name)),
                        kinds,
                        direct: vec![],
                    });
                } else if matches!(p.real, Real::Choice | Real::Wrap) {
                    if p.real == Real::Wrap {
                        out.push(Variant {
                            name: camel(&p.name),
                            ty: Ty::Struct(self.struct_name(i).unwrap_or_default()),
                            kinds: [p.kind.clone()].into(),
                            direct: vec![p.kind.clone()],
                        });
                    }
                    for s in &p.def.stand {
                        self.push_variants(self.sym(s)?, out)?;
                    }
                } else {
                    return Err(format!("`{}` cannot stand in an enumeration", p.name));
                }
            }
        }
        Ok(())
    }

    /// Every kind an element of this symbol's type can have.
    pub fn castable(&self, s: Sym) -> Result<BTreeSet<String>, String> {
        Ok(match s {
            Sym::Token(t) => [self.token(t).name.clone()].into(),
            Sym::Extra(e) => [self.desc.extras[e].kind.clone()].into(),
            Sym::Prod(i) => {
                let p = self.prod(i);
                if let Some(ks) = self.token_choice(i) {
                    ks.into_iter().collect()
                } else {
                    match p.real {
                        Real::Node => [p.kind.clone()].into(),
                        Real::Wrap | Real::Choice => {
                            let mut set = BTreeSet::new();
                            for v in self.variants(i)? {
                                set.extend(v.kinds);
                            }
                            set
                        }
                        _ => return Err(format!("`{}` cannot be a field's type", p.name)),
                    }
                }
            }
        })
    }

    /// The token kinds of a set written `A|B`, expanding token choices.
    pub fn token_set(&self, set: &[String]) -> Result<Vec<String>, String> {
        let mut out = Vec::new();
        for n in set {
            match self.sym(n)? {
                Sym::Token(t) => out.push(self.token(t).name.clone()),
                Sym::Prod(i) => out.extend(
                    self.token_choice(i)
                        .ok_or_else(|| format!("`{n}` is not a set of tokens"))?,
                ),
                Sym::Extra(_) => return Err(format!("`{n}` is not a token")),
            }
        }
        out.sort();
        out.dedup();
        Ok(out)
    }

    /// The type a field returns, and the kinds it can match.
    pub fn field_ty(&self, f: &Field) -> Result<(Ty, BTreeSet<String>), String> {
        if f.ty.len() == 1 {
            let s = self.sym(&f.ty[0])?;
            let ty = self.sym_ty(s);
            if ty != Ty::Token || matches!(s, Sym::Token(_)) {
                return Ok((ty, self.castable(s)?));
            }
        }
        let kinds = self.token_set(&f.ty)?;
        Ok((Ty::Token, kinds.into_iter().collect()))
    }

    /// The region index of a field: `None` for the whole node.
    pub fn region_index(&self, def: &NodeDef, f: &Field) -> Result<Option<usize>, String> {
        match &f.region {
            FieldRegion::Any => Ok(None),
            FieldRegion::Start => Ok(Some(0)),
            FieldRegion::After(set) => {
                let want = self.token_set(set)?;
                for (i, a) in def.anchors.iter().enumerate() {
                    if self.token_set(a)? == want {
                        return Ok(Some(i + 1));
                    }
                }
                Err(format!(
                    "field `{}`: `{}` is not an anchor of its node",
                    f.name,
                    set.join("|")
                ))
            }
        }
    }

    fn check(&self) -> Result<(), String> {
        if self.token_count > 256 {
            return Err(format!(
                "{} token kinds: the tree stores a token kind in 8 bits",
                self.token_count
            ));
        }
        if self.node_count > 256 {
            return Err(format!(
                "{} node kinds: the tree stores a node kind in 8 bits",
                self.node_count
            ));
        }
        for (i, p) in self.desc.prods.iter().enumerate() {
            let ctx = |m: String| format!("`{}`: {m}", p.name);
            match p.real {
                Real::Choice | Real::Wrap => {
                    if p.def.stand.is_empty() {
                        return Err(ctx("a choice or wrap needs `stand`".into()));
                    }
                    if p.real == Real::Choice && !p.def.fields.is_empty() {
                        return Err(ctx("a choice is never a node and has no fields".into()));
                    }
                    if self.token_choice(i).is_none() {
                        self.variants(i).map_err(ctx)?;
                    }
                }
                Real::Node => {
                    if !p.def.stand.is_empty() {
                        return Err(ctx("a node has no `stand`".into()));
                    }
                }
                _ => {
                    if !p.def.fields.is_empty() || !p.def.stand.is_empty() {
                        return Err(ctx(
                            "only nodes, wraps and choices have fields or `stand`".into()
                        ));
                    }
                }
            }
            if !p.def.texts.is_empty() && p.def.stand != ["LOWER"] {
                return Err(ctx(
                    "`texts` applies to a choice that stands for LOWER".into()
                ));
            }
            if matches!(p.real, Real::Node | Real::Wrap) {
                self.check_fields(&p.def).map_err(ctx)?;
            }
        }
        for e in &self.desc.extras {
            self.check_fields(&e.def)
                .map_err(|m| format!("`{}`: {m}", e.kind))?;
        }
        Ok(())
    }

    fn check_fields(&self, def: &NodeDef) -> Result<(), String> {
        for a in &def.anchors {
            self.token_set(a)?;
        }
        let mut names = BTreeSet::new();
        let mut facts = Vec::new();
        for f in &def.fields {
            if !names.insert(f.name.clone()) {
                return Err(format!("two fields named `{}`", f.name));
            }
            if is_rust_keyword(&f.name) {
                return Err(format!("field `{}` is a Rust keyword", f.name));
            }
            let (_, kinds) = self.field_ty(f)?;
            let region = self.region_index(def, f)?;
            facts.push((f, kinds, region));
        }
        for m in &def.manual {
            if !names.insert(m.clone()) {
                return Err(format!("manual accessor `{m}` repeats a field"));
            }
        }
        for (a, (fa, ka, ra)) in facts.iter().enumerate() {
            for (fb, kb, rb) in facts.iter().skip(a + 1) {
                if ka.is_disjoint(kb) {
                    continue;
                }
                let regions_apart = matches!((ra, rb), (Some(x), Some(y)) if x != y);
                let nth_apart = ra == rb && !fa.many && !fb.many && fa.nth != fb.nth;
                if !regions_apart && !nth_apart {
                    return Err(format!(
                        "fields `{}` and `{}` can return the same child (both match {})",
                        fa.name,
                        fb.name,
                        ka.intersection(kb).cloned().collect::<Vec<_>>().join(", ")
                    ));
                }
            }
        }
        Ok(())
    }

    /// The productions of §3 that have no accessor type and are not exempt.
    pub fn missing_accessors(&self, ast_src: &str) -> Vec<String> {
        let mut missing = Vec::new();
        for (i, p) in self.desc.prods.iter().enumerate() {
            if !p.section.starts_with("3.") || p.exempt {
                continue;
            }
            let mut names = Vec::new();
            if let Some(s) = self.struct_name(i) {
                names.push(s);
            }
            if matches!(p.real, Real::Choice | Real::Wrap) {
                names.push(camel(&p.name));
            }
            let found = names.iter().any(|n| {
                ast_src.contains(&format!("pub struct {n}(pub(crate) "))
                    || ast_src.contains(&format!("pub enum {n} {{"))
            });
            if !found {
                missing.push(p.name.clone());
            }
        }
        missing
    }
}

fn is_rust_keyword(s: &str) -> bool {
    [
        "as", "break", "const", "continue", "crate", "else", "enum", "extern", "false", "fn",
        "for", "if", "impl", "in", "let", "loop", "match", "mod", "move", "mut", "pub", "ref",
        "return", "self", "static", "struct", "super", "trait", "true", "type", "unsafe", "use",
        "where", "while", "async", "await", "dyn", "abstract", "become", "box", "do", "final",
        "macro", "override", "priv", "typeof", "unsized", "virtual", "yield", "try", "gen",
    ]
    .contains(&s)
}

fn token_doc(t: &Tok) -> String {
    let mut doc = match (&t.class, &t.text) {
        (TokClass::Word(c), Some(text)) => format!("`{text}`, a {c} word (§2.5)."),
        (TokClass::Punct, Some(text)) => format!("`{text}` (§2.8)."),
        (TokClass::Markup, Some(text)) => format!("`{text}` in markup (§2.10)."),
        _ => String::new(),
    };
    if !t.doc.is_empty() {
        if !doc.is_empty() {
            doc.push(' ');
        }
        let mut d = t.doc.clone();
        if let Some(first) = d.get(..1) {
            let up = first.to_ascii_uppercase();
            d.replace_range(..1, &up);
        }
        doc.push_str(&d);
        if !doc.ends_with('.') {
            doc.push('.');
        }
    }
    if doc.is_empty() {
        doc = format!("The token `{}`.", t.name);
    }
    doc
}

fn prod_doc(p: &Prod) -> String {
    let how = match p.real {
        Real::Node => "Always a node.",
        Real::Wrap => "A node, unless its one child would stand in its place.",
        Real::Choice => "Never a node: one of its alternatives stands in its place.",
        Real::Inline => "Never a node: its elements are children of the node that holds it.",
        Real::Token => "A token kind.",
        Real::Fragment => "Part of a token's text; never a token or node by itself.",
    };
    let mut doc = format!("Production `{}` (§{}). {how}", p.id, p.section);
    if !p.def.doc.is_empty() {
        doc.push(' ');
        doc.push_str(&p.def.doc);
    }
    doc
}

/// Escapes text for a doc comment: backticks are kept, nothing else needs it.
fn doc_lines(out: &mut String, indent: &str, text: &str) {
    for line in wrap(text, 76 - indent.len()) {
        let _ = writeln!(out, "{indent}/// {line}");
    }
}

fn wrap(text: &str, width: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut cur = String::new();
    for w in text.split_whitespace() {
        if !cur.is_empty() && cur.len() + 1 + w.len() > width {
            lines.push(std::mem::take(&mut cur));
        }
        if !cur.is_empty() {
            cur.push(' ');
        }
        cur.push_str(w);
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    lines
}

const HEADER: &str = "// Generated by `crates/ryo-syntax/tests/codegen` from `src/kinds/syntax.desc`.\n\
// Do not edit: change the description and run\n\
// `UPDATE_GENERATED=1 cargo test -p ryo-syntax --test generated`.\n\n";

// ── kinds/generated.rs ──────────────────────────────────────────────────────

pub fn gen_kinds(m: &Model) -> String {
    let mut o = String::from(HEADER);
    o.push_str("//! The kinds of tokens and nodes, generated from `syntax.desc`.\n\n");
    o.push_str("use super::{KindClass, Production, Realisation, TokenClass, WordClass};\n\n");
    o.push_str("/// The kind of a token or node: one for each token of §2 and §3.1, one for\n");
    o.push_str("/// each production of the grammar (`G-*` in `spec/rules.json`), and the few\n");
    o.push_str("/// kinds the grammar does not name. See the module documentation.\n");
    o.push_str("#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]\n");
    o.push_str("#[repr(u16)]\n#[allow(non_camel_case_types)]\npub enum SyntaxKind {\n");
    for (i, k) in m.kinds.iter().enumerate() {
        doc_lines(&mut o, "    ", &k.doc);
        let _ = writeln!(o, "    {} = {i},", k.name);
    }
    o.push_str("}\n\n");
    let n = m.kinds.len();
    let _ = writeln!(
        o,
        "/// The number of token kinds; token kinds are numbered first."
    );
    let _ = writeln!(o, "pub(crate) const TOKEN_COUNT: u16 = {};", m.token_count);
    let _ = writeln!(
        o,
        "/// The number of kinds that can be nodes; they follow the token kinds."
    );
    let _ = writeln!(o, "pub(crate) const NODE_COUNT: u16 = {};", m.node_count);
    let _ = writeln!(o, "/// The number of kinds.");
    let _ = writeln!(o, "pub(crate) const KIND_COUNT: u16 = {n};\n");
    let _ = writeln!(o, "/// Every kind, indexed by its number.");
    let _ = writeln!(o, "pub(crate) const ALL: [SyntaxKind; {n}] = [");
    for k in &m.kinds {
        let _ = writeln!(o, "    SyntaxKind::{},", k.name);
    }
    o.push_str("];\n\n");
    let _ = writeln!(o, "/// The name of every kind, indexed by its number.");
    let _ = writeln!(o, "pub(crate) const NAMES: [&str; {n}] = [");
    for k in &m.kinds {
        let _ = writeln!(o, "    {:?},", k.name);
    }
    o.push_str("];\n\n");
    let _ = writeln!(o, "/// Where every kind appears, indexed by its number.");
    let _ = writeln!(o, "pub(crate) const CLASSES: [KindClass; {n}] = [");
    for k in &m.kinds {
        let c = match &k.class {
            KindClass::Token(t) => {
                let t = &m.desc.tokens[*t];
                match &t.class {
                    TokClass::Punct => "KindClass::Token(TokenClass::Punct)".to_string(),
                    TokClass::Markup => "KindClass::Token(TokenClass::Markup)".to_string(),
                    TokClass::Class => "KindClass::Token(TokenClass::Class)".to_string(),
                    TokClass::Extra => "KindClass::Token(TokenClass::Extra)".to_string(),
                    TokClass::Word(w) => format!(
                        "KindClass::Token(TokenClass::Word(WordClass::{}))",
                        camel(w)
                    ),
                }
            }
            KindClass::Node => "KindClass::Node".to_string(),
            KindClass::Abstract => "KindClass::Abstract".to_string(),
        };
        let _ = writeln!(o, "    {c},");
    }
    o.push_str("];\n\n");
    let _ = writeln!(
        o,
        "/// The fixed text of every token kind that has one, indexed by its number."
    );
    let _ = writeln!(
        o,
        "pub(crate) const FIXED_TEXT: [Option<&str>; {}] = [",
        m.token_count
    );
    for t in &m.desc.tokens {
        match &t.text {
            Some(s) => {
                let _ = writeln!(o, "    Some({s:?}),");
            }
            None => o.push_str("    None,\n"),
        }
    }
    o.push_str("];\n\n");
    let _ = writeln!(
        o,
        "/// For every kind, the index of its production in [`PRODUCTIONS`], or `u8::MAX`."
    );
    let _ = writeln!(o, "pub(crate) const PRODUCTION_OF: [u8; {n}] = [");
    for k in &m.kinds {
        let _ = writeln!(o, "    {},", k.prod.unwrap_or(255));
    }
    o.push_str("];\n\n");
    let np = m.desc.prods.len();
    o.push_str("/// Every production of the grammar of §2 and §3, in the order of the\n");
    o.push_str("/// specification, with its kind and how it appears in a tree.\n");
    let _ = writeln!(o, "pub static PRODUCTIONS: [Production; {np}] = [");
    for p in &m.desc.prods {
        let _ = writeln!(
            o,
            "    Production {{ name: {:?}, id: {:?}, section: {:?}, kind: SyntaxKind::{}, realisation: Realisation::{}, text_sha256: {:?} }},",
            p.name,
            p.id,
            p.section,
            p.kind,
            p.real.rust(),
            p.sha
        );
    }
    o.push_str("];\n\n");
    // The T! macro.
    o.push_str("/// The kind of a token with fixed text, written as that text: `T![fn]`,\n");
    o.push_str("/// `T![=>]`, `T![table]`. Brackets are written as character literals\n");
    o.push_str("/// (`T!['{']`) and `.{` as `T![\".{\"]`. Markup delimiters have no form here.\n");
    o.push_str("#[macro_export]\nmacro_rules! T {\n");
    for t in &m.desc.tokens {
        let Some(text) = &t.text else { continue };
        if t.class == TokClass::Markup {
            continue;
        }
        let pat = if text.len() == 1 && "(){}[]".contains(text.as_str()) {
            format!("'{text}'")
        } else if text.contains(['(', ')', '{', '}', '[', ']']) {
            format!("{text:?}")
        } else {
            text.clone()
        };
        let _ = writeln!(o, "    [{pat}] => {{ $crate::SyntaxKind::{} }};", t.name);
    }
    o.push_str("}\n");
    o
}

// ── ast/generated.rs ────────────────────────────────────────────────────────

pub fn gen_ast(m: &Model) -> Result<String, String> {
    let mut o = String::from(HEADER);
    o.push_str("//! Typed accessors, generated from `syntax.desc`.\n\n");
    o.push_str("use super::support::{self, Region};\n");
    o.push_str("use super::{AstChildren, AstElement, AstNode, TokenChildren};\n");
    o.push_str("use crate::kinds::{SyntaxKind, TokenSet};\n");
    o.push_str("use crate::tree::{SyntaxElement, SyntaxNode, SyntaxToken};\n\n");

    // Node structs: productions (node, wrap) in order, then extras.
    for (i, p) in m.desc.prods.iter().enumerate() {
        if let Some(name) = m.struct_name(i) {
            let mut doc = prod_doc(p);
            if p.real == Real::Wrap {
                if is_referenced(m, i)? {
                    let _ = write!(
                        doc,
                        " This is the node form; [`{}`] is every element that can stand for the production.",
                        camel(&p.name)
                    );
                } else {
                    doc.push_str(
                        " This is the node form; the elements that stand in its place are variants of the \
                         enumerations that include it.",
                    );
                }
            }
            gen_struct(m, &mut o, &name, &p.kind, &doc, &p.def)?;
        }
    }
    for e in &m.desc.extras {
        let doc = format!("{} A kind the grammar does not name.", capital(&e.doc));
        gen_struct(m, &mut o, &e.rust, &e.kind, &doc, &e.def)?;
    }
    // Enumerations: every choice that is not a token choice, every wrap.
    for (i, p) in m.desc.prods.iter().enumerate() {
        if p.exempt || !matches!(p.real, Real::Choice | Real::Wrap) || m.token_choice(i).is_some() {
            continue;
        }
        if p.real == Real::Wrap && !is_referenced(m, i)? {
            continue;
        }
        gen_enum(m, &mut o, i)?;
    }
    // Token wrappers.
    for (i, p) in m.desc.prods.iter().enumerate() {
        if !m.is_wrapper(i) {
            continue;
        }
        let kinds = m.token_choice(i).unwrap_or_default();
        doc_lines(&mut o, "", &prod_doc(p));
        o.push_str("#[derive(Clone, Debug, PartialEq, Eq, Hash)]\n");
        let name = camel(&p.name);
        let _ = writeln!(o, "pub struct {name}(pub(crate) SyntaxToken);\n");
        let set = kinds.join(", ");
        if p.def.texts.is_empty() {
            let _ = writeln!(o, "super::ast_token!({name}, [{set}]);\n");
        } else {
            let texts = p
                .def
                .texts
                .iter()
                .map(|t| format!("{t:?}"))
                .collect::<Vec<_>>()
                .join(", ");
            let _ = writeln!(o, "super::ast_token!({name}, [{set}], texts [{texts}]);\n");
        }
    }
    Ok(o)
}

fn capital(s: &str) -> String {
    let mut c = s.chars();
    match c.next() {
        Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
        None => String::new(),
    }
}

fn kind_list(kinds: &[String]) -> String {
    kinds
        .iter()
        .map(|k| format!("SyntaxKind::{k}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Whether a wrap production's enumeration is a field's type or a nested variant.
fn is_referenced(m: &Model, i: usize) -> Result<bool, String> {
    let name = &m.desc.prods[i].name;
    let defs = m
        .desc
        .prods
        .iter()
        .map(|p| &p.def)
        .chain(m.desc.extras.iter().map(|e| &e.def));
    for d in defs {
        if d.fields.iter().any(|f| f.ty.len() == 1 && &f.ty[0] == name) {
            return Ok(true);
        }
    }
    for (j, p) in m.desc.prods.iter().enumerate() {
        if matches!(p.real, Real::Choice | Real::Wrap)
            && m.token_choice(j).is_none()
            && j != i
            && m.variants(j)?.iter().any(|v| v.ty == Ty::Enum(camel(name)))
        {
            return Ok(true);
        }
    }
    Ok(false)
}

fn ty_rust(ty: &Ty) -> String {
    match ty {
        Ty::Struct(s) | Ty::Enum(s) | Ty::Wrapper(s) => s.clone(),
        Ty::Token => "SyntaxToken".to_string(),
    }
}

fn gen_struct(
    m: &Model,
    o: &mut String,
    name: &str,
    kind: &str,
    doc: &str,
    def: &NodeDef,
) -> Result<(), String> {
    doc_lines(o, "", doc);
    o.push_str("#[derive(Clone, Debug, PartialEq, Eq, Hash)]\n");
    let _ = writeln!(o, "pub struct {name}(pub(crate) SyntaxNode);\n");
    let _ = writeln!(o, "super::ast_node!({name}, {kind});\n");
    if def.fields.is_empty() && def.manual.is_empty() {
        return Ok(());
    }
    let anchors = if def.anchors.is_empty() {
        "&[]".to_string()
    } else {
        let sets: Result<Vec<String>, String> = def
            .anchors
            .iter()
            .map(|a| Ok(format!("TokenSet::new(&[{}])", kind_list(&m.token_set(a)?))))
            .collect();
        format!("&[{}]", sets?.join(", "))
    };
    let _ = writeln!(o, "impl {name} {{");
    if !def.anchors.is_empty() {
        o.push_str("    /// The tokens that divide this node's children into the regions its accessors search.\n");
        let _ = writeln!(o, "    const ANCHORS: &'static [TokenSet] = {anchors};\n");
    }
    let anchors_ref = if def.anchors.is_empty() {
        "&[]"
    } else {
        "Self::ANCHORS"
    };
    for f in &def.fields {
        let (ty, kinds) = m.field_ty(f)?;
        let region = match m.region_index(def, f)? {
            None => "Region::Any".to_string(),
            Some(r) => format!("Region::Index({r})"),
        };
        let where_ = match &f.region {
            FieldRegion::Any => String::new(),
            FieldRegion::Start => {
                let first = def
                    .anchors
                    .first()
                    .map(|a| a.join("` or `"))
                    .unwrap_or_default();
                format!(" before the first `{first}`")
            }
            FieldRegion::After(set) => format!(" after the first `{}`", set.join("` or `")),
        };
        let what = match &ty {
            Ty::Token => format!(
                "token of kind {}",
                kinds
                    .iter()
                    .map(|k| format!("`{k}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            other => format!("[`{}`]", ty_rust(other)),
        };
        let nth = if f.nth == 0 {
            "first".to_string()
        } else {
            format!("{}-th (from 0)", f.nth)
        };
        if f.many {
            let _ = writeln!(o, "    /// Every child {what}{where_}.");
        } else {
            let _ = writeln!(o, "    /// The {nth} child {what}{where_}, if any.");
        }
        match (&ty, f.many) {
            (Ty::Token, false) => {
                let _ = writeln!(o, "    pub fn {}(&self) -> Option<SyntaxToken> {{", f.name);
                let _ = writeln!(
                    o,
                    "        support::token(&self.0, {anchors_ref}, TokenSet::new(&[{}]), {region}, {})",
                    kind_list(&kinds.iter().cloned().collect::<Vec<_>>()),
                    f.nth
                );
            }
            (Ty::Token, true) => {
                let _ = writeln!(o, "    pub fn {}(&self) -> TokenChildren {{", f.name);
                let _ = writeln!(
                    o,
                    "        support::tokens(&self.0, {anchors_ref}, TokenSet::new(&[{}]), {region})",
                    kind_list(&kinds.iter().cloned().collect::<Vec<_>>())
                );
            }
            (t, false) => {
                let _ = writeln!(
                    o,
                    "    pub fn {}(&self) -> Option<{}> {{",
                    f.name,
                    ty_rust(t)
                );
                let _ = writeln!(
                    o,
                    "        support::element(&self.0, {anchors_ref}, {region}, {})",
                    f.nth
                );
            }
            (t, true) => {
                let _ = writeln!(
                    o,
                    "    pub fn {}(&self) -> AstChildren<{}> {{",
                    f.name,
                    ty_rust(t)
                );
                let _ = writeln!(
                    o,
                    "        support::elements(&self.0, {anchors_ref}, {region})"
                );
            }
        }
        o.push_str("    }\n\n");
    }
    if !def.manual.is_empty() {
        let list = def
            .manual
            .iter()
            .map(|m| format!("`{m}`"))
            .collect::<Vec<_>>()
            .join(", ");
        let _ = writeln!(o, "    // Written by hand in `ast/mod.rs`: {list}.");
    }
    while o.ends_with("\n\n") {
        o.pop();
    }
    o.push_str("}\n\n");
    Ok(())
}

fn gen_enum(m: &Model, o: &mut String, i: usize) -> Result<(), String> {
    let p = &m.desc.prods[i];
    let name = camel(&p.name);
    let variants = m.variants(i)?;
    let mut doc = prod_doc(p);
    doc.push_str(" Every element that can stand for the production.");
    doc_lines(o, "", &doc);
    o.push_str("#[derive(Clone, Debug, PartialEq, Eq, Hash)]\n");
    let _ = writeln!(o, "pub enum {name} {{");
    for v in &variants {
        let d = match &v.ty {
            Ty::Token => format!("A `{}` token.", v.direct.join("`, `")),
            Ty::Struct(s) => format!("A [`{s}`]."),
            Ty::Enum(s) => format!("A [`{s}`]."),
            Ty::Wrapper(s) => format!("A [`{s}`] token."),
        };
        let _ = writeln!(o, "    /// {d}");
        let _ = writeln!(o, "    {}({}),", v.name, ty_rust(&v.ty));
    }
    o.push_str("}\n\n");
    let all_nodes = variants.iter().all(|v| {
        v.kinds
            .iter()
            .all(|k| m.kinds[m.kind_index[k]].class == KindClass::Node)
    });
    // AstElement.
    let _ = writeln!(o, "impl AstElement for {name} {{");
    o.push_str("    fn can_cast_kind(kind: SyntaxKind) -> bool {\n");
    let direct: Vec<String> = variants
        .iter()
        .flat_map(|v| v.direct.iter().cloned())
        .collect();
    let nested: Vec<&Variant> = variants.iter().filter(|v| v.direct.is_empty()).collect();
    let mut terms = Vec::new();
    if !direct.is_empty() {
        terms.push(format!(
            "matches!(kind, {})",
            direct
                .iter()
                .map(|k| format!("SyntaxKind::{k}"))
                .collect::<Vec<_>>()
                .join(" | ")
        ));
    }
    for v in &nested {
        terms.push(format!("{}::can_cast_kind(kind)", ty_rust(&v.ty)));
    }
    let _ = writeln!(o, "        {}", terms.join(" || "));
    o.push_str("    }\n\n");
    o.push_str("    fn cast_element(element: SyntaxElement) -> Option<Self> {\n");
    o.push_str("        match element.kind() {\n");
    for v in &variants {
        if v.direct.is_empty() {
            continue;
        }
        let pats = v
            .direct
            .iter()
            .map(|k| format!("SyntaxKind::{k}"))
            .collect::<Vec<_>>()
            .join(" | ");
        let body = match &v.ty {
            Ty::Token => format!("element.into_token().map({name}::{})", v.name),
            other => format!(
                "{}::cast_element(element).map({name}::{})",
                ty_rust(other),
                v.name
            ),
        };
        let _ = writeln!(o, "            {pats} => {body},");
    }
    if nested.is_empty() {
        o.push_str("            _ => None,\n");
    } else {
        o.push_str("            kind => {\n");
        for v in &nested {
            let t = ty_rust(&v.ty);
            let _ = writeln!(o, "                if {t}::can_cast_kind(kind) {{");
            let _ = writeln!(
                o,
                "                    return {t}::cast_element(element).map({name}::{});",
                v.name
            );
            o.push_str("                }\n");
        }
        o.push_str("                None\n            }\n");
    }
    o.push_str("        }\n    }\n\n");
    o.push_str("    fn syntax_element(&self) -> SyntaxElement {\n        match self {\n");
    for v in &variants {
        let body = match &v.ty {
            Ty::Token => "SyntaxElement::Token(it.clone())".to_string(),
            _ => "it.syntax_element()".to_string(),
        };
        let _ = writeln!(o, "            {name}::{}(it) => {body},", v.name);
    }
    o.push_str("        }\n    }\n}\n\n");
    if all_nodes {
        let _ = writeln!(o, "impl AstNode for {name} {{");
        o.push_str("    fn can_cast(kind: SyntaxKind) -> bool {\n        <Self as AstElement>::can_cast_kind(kind)\n    }\n\n");
        o.push_str("    fn cast(node: SyntaxNode) -> Option<Self> {\n        <Self as AstElement>::cast_element(SyntaxElement::Node(node))\n    }\n\n");
        o.push_str("    fn syntax(&self) -> &SyntaxNode {\n        match self {\n");
        for v in &variants {
            let _ = writeln!(o, "            {name}::{}(it) => it.syntax(),", v.name);
        }
        o.push_str("        }\n    }\n}\n\n");
    }
    let _ = writeln!(o, "impl std::fmt::Display for {name} {{");
    o.push_str("    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {\n        match self {\n");
    for v in &variants {
        let _ = writeln!(
            o,
            "            {name}::{}(it) => std::fmt::Display::fmt(it, f),",
            v.name
        );
    }
    o.push_str("        }\n    }\n}\n\n");
    for v in &variants {
        if v.ty == Ty::Token {
            continue;
        }
        let t = ty_rust(&v.ty);
        let _ = writeln!(o, "impl From<{t}> for {name} {{");
        let _ = writeln!(
            o,
            "    fn from(it: {t}) -> {name} {{\n        {name}::{}(it)\n    }}\n}}\n",
            v.name
        );
    }
    Ok(())
}
