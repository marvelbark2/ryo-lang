//! Property tests of the manifest format: generated valid files parse to
//! what was generated and print back to their text; any text is either
//! accepted or rejected with a located error, never a panic.
//!
//! The generator follows README sections 2 to 7: signatures are built from
//! parameters of every form of section 5.1, types from every sort of
//! section 6, and what stands above an entry from blank, comment and doc
//! lines. It knows the parts of what it writes, and the parser must find the
//! same ones.

use proptest::prelude::*;
use proptest::sample::{select, subsequence};
use ryo_sig::{
    Definition, Effect, Effects, Entry, Implementation, Kind, Mark, Namespace, ParamForm, parse,
};

// ── Parts ───────────────────────────────────────────────────────────────────

/// `[a-z][a-z0-9_]*`
fn any_lower() -> impl Strategy<Value = String> {
    "[a-z][a-z0-9_]{0,7}"
}

/// A lower-case name other than the names §4.7 fixes, which README section 8
/// refuses as function and module names.
fn lower() -> impl Strategy<Value = String> {
    any_lower().prop_filter("a name §4.7 fixes", |s| {
        !["children", "req", "std"].contains(&s.as_str())
    })
}

fn upper() -> impl Strategy<Value = String> {
    "[A-Z][A-Za-z0-9]{0,7}"
}

/// `first`, then free text: no line break, no trailing white space.
fn rest(first: &'static str) -> impl Strategy<Value = String> {
    proptest::string::string_regex(&format!("{first}[ -~é…\t]{{0,40}}"))
        .expect("a valid pattern")
        .prop_map(|s| s.trim_end_matches([' ', '\t']).to_owned())
}

/// A string literal: any characters, `"` and `\` escaped.
fn literal() -> impl Strategy<Value = String> {
    "[ -~é…]{0,10}".prop_map(|s| {
        let escaped = s.replace('\\', "\\\\").replace('"', "\\\"");
        format!("\"{escaped}\"")
    })
}

/// What stands above an entry, a header or the end of the file: its text,
/// and the doc block that ends it.
#[derive(Debug, Clone)]
struct Above {
    text: String,
    doc: Option<String>,
}

fn above() -> impl Strategy<Value = Above> {
    let line = prop_oneof![
        1 => Just(String::new()),
        1 => rest("#"),
        2 => rest("///"),
    ];
    prop::collection::vec(line, 0..5).prop_map(|lines| {
        let mut text = String::new();
        let mut doc: Vec<&str> = Vec::new();
        for line in &lines {
            if line.starts_with("///") {
                doc.push(line);
            } else {
                // A comment never stands directly after a doc line.
                if line.starts_with('#') && !doc.is_empty() {
                    text.push('\n');
                }
                doc.clear();
            }
            text.push_str(line);
            text.push('\n');
        }
        let doc = (!doc.is_empty()).then(|| doc.join("\n"));
        Above { text, doc }
    })
}

// ── Signatures (README section 5.1) ─────────────────────────────────────────

/// The text of a type as a signature may hold it, spacing free inside. None
/// is a function type or a library-only form.
fn plain_type() -> impl Strategy<Value = String> {
    let leaf = prop_oneof![
        select(vec![
            "int",
            "str",
            "T",
            "bytes | str",
            "float(0..<1)",
            "int(1..3)",
            "jobs",
            "typed",
        ])
        .prop_map(str::to_owned),
        upper(),
    ];
    leaf.prop_recursive(3, 12, 2, |inner| {
        prop_oneof![
            inner.clone().prop_map(|t| format!("[{t}]")),
            inner.clone().prop_map(|t| format!("[ {t} ]")),
            inner.clone().prop_map(|t| format!("({t})?")),
            (inner.clone(), inner.clone()).prop_map(|(k, v)| format!("map<{k},{v}>")),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| format!("({a}, {b})")),
            (inner.clone(), inner.clone()).prop_map(|(a, b)| format!("{{ a: {a}, b: {b} }}")),
            (inner.clone(), inner.clone()).prop_map(|(a, r)| format!("[({a}, int) -> {r}]")),
            (inner.clone(), inner).prop_map(|(a, r)| format!("(({a}) -> {r})?")),
        ]
    })
}

fn function_type() -> impl Strategy<Value = String> {
    (prop::collection::vec(plain_type(), 0..3), plain_type())
        .prop_map(|(params, result)| format!("({}) -> {result}", params.join(", ")))
}

fn default() -> impl Strategy<Value = String> {
    prop_oneof![
        select(vec![
            "0",
            "null",
            "[:]",
            "[1,2]",
            "{ a: 1, b: [2] }",
            "at(1, \"x\")",
            "a = b"
        ])
        .prop_map(str::to_owned),
        literal(),
    ]
}

/// A parameter: its text and its form.
type GenParam = (String, ParamForm);

/// A parameter other than a rest, a receiver that is updated included if it
/// is the `first` one that may be.
fn param(first: bool) -> impl Strategy<Value = GenParam> {
    let ordinary = (
        any_lower(),
        prop_oneof![4 => plain_type(), 1 => function_type()],
        prop::option::of(default()),
        any::<bool>(),
    )
        .prop_map(move |(name, ty, default, updated)| {
            let default = default.map_or_else(String::new, |d| format!(" = {d}"));
            if first && updated {
                (
                    format!("var {name}: {ty}{default}"),
                    ParamForm::UpdatedReceiver,
                )
            } else {
                (format!("{name}: {ty}{default}"), ParamForm::Ordinary)
            }
        });
    // With anything after its type, a parameter of these forms is ordinary
    // text to this crate.
    let more = select(vec!["", "", "?", " = null"]);
    let special = (any_lower(), prop::option::of(upper()), more).prop_map(|(name, of, more)| {
        let (ty, form) = match of {
            Some(of) => (format!("type<{of}>"), ParamForm::TypeArgument),
            None => ("job".to_owned(), ParamForm::Job),
        };
        let form = if more.is_empty() {
            form
        } else {
            ParamForm::Ordinary
        };
        (format!("{name}: {ty}{more}"), form)
    });
    prop_oneof![3 => ordinary, 1 => special]
}

#[derive(Debug, Clone)]
struct GenSignature {
    type_params: &'static str,
    params: Vec<GenParam>,
    result: String,
}

impl GenSignature {
    fn text(&self) -> String {
        let params: Vec<&str> = self.params.iter().map(|(text, _)| text.as_str()).collect();
        format!(
            "{}({}) -> {}",
            self.type_params,
            params.join(", "),
            self.result
        )
    }
}

fn signature(module: bool) -> impl Strategy<Value = GenSignature> {
    let rest = select(vec![
        ("...job", ParamForm::JobRest),
        ("...context", ParamForm::ContextRest),
    ]);
    (
        select(vec![
            "",
            "",
            "<T>",
            "<T, K: number>",
            "<>",
            "< T,K >",
            "<T:ordered>",
        ]),
        prop::option::of(param(!module)),
        prop::collection::vec(param(false), 0..3),
        prop::option::of(rest),
        // A rest may stand before a final function-typed parameter.
        prop::option::of((any_lower(), function_type(), prop::option::of(default()))),
        prop_oneof![Just("void".to_owned()), plain_type(), function_type(),],
    )
        .prop_map(|(type_params, first, more, rest, last, result)| {
            let mut params: Vec<GenParam> = first.into_iter().collect();
            if !params.is_empty() {
                params.extend(more);
            }
            params.extend(rest.map(|(text, form)| (text.to_owned(), form)));
            params.extend(last.map(|(name, ty, default)| {
                let default = default.map_or_else(String::new, |d| format!(" = {d}"));
                (format!("{name}: {ty}{default}"), ParamForm::Ordinary)
            }));
            GenSignature {
                type_params,
                params,
                result,
            }
        })
}

// ── Entries ─────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
struct GenFunction {
    owner: Option<String>,
    name: String,
    signature: GenSignature,
    effects: Vec<Effect>,
    errors: Vec<String>,
    marks: Vec<Mark>,
    native: Option<String>,
}

#[derive(Debug, Clone)]
struct GenType {
    name: String,
    /// The whole entry line.
    line: String,
    params: Vec<String>,
    definition: Definition,
    /// The symbol of a native type, `None` for a `builtin` one. A definition
    /// has no implementation.
    native: Option<String>,
}

#[derive(Debug, Clone)]
enum Gen {
    Function(Above, GenFunction),
    Type(Above, GenType),
}

fn function(module: bool) -> impl Strategy<Value = GenFunction> {
    let name = if module {
        lower().prop_map(|name| (None, name)).boxed()
    } else {
        prop_oneof![
            2 => lower().prop_map(|name| (None, name)),
            1 => upper().prop_map(|name| (None, name)),
            1 => (upper(), lower()).prop_map(|(owner, name)| (Some(owner), name)),
        ]
        .boxed()
    };
    (
        name,
        signature(module),
        subsequence(Effect::ALL.to_vec(), 0..=Effect::ALL.len()),
        prop::collection::btree_set(upper(), 0..4),
        subsequence(
            vec![Mark::Member, Mark::Toplevel, Mark::Test, Mark::Waits],
            0..=4,
        ),
        lower(),
        any::<bool>(),
    )
        .prop_map(
            move |((owner, name), signature, effects, errors, mut marks, symbol, native)| {
                // README section 7.4: that a member has a lower-case name and no
                // owner, what its parameters are, and that only a native waits.
                let read = match &signature.params[..] {
                    [] => module,
                    [(text, form)] => {
                        !module && *form == ParamForm::Ordinary && !text.contains(" = ")
                    }
                    _ => false,
                };
                if owner.is_some() || name.starts_with(|c: char| c.is_ascii_uppercase()) || !read {
                    marks.retain(|m| *m != Mark::Member);
                }
                let native = native || marks.contains(&Mark::Waits);
                GenFunction {
                    owner,
                    name,
                    signature,
                    effects,
                    errors: errors.into_iter().collect(),
                    marks,
                    native: native.then_some(symbol),
                }
            },
        )
}

/// Text whose `(`, `[`, `{` and strings balance, as a definition holds it.
/// `<` and `>` are free in it.
fn balanced() -> impl Strategy<Value = String> {
    let piece = prop_oneof![
        "[a-zA-Z0-9 ,:;=<>|.?!#/é…-]{0,8}",
        literal(),
        Just("\t".to_owned()),
    ];
    piece.prop_recursive(3, 16, 3, |inner| {
        (
            select(vec![("(", ")"), ("[", "]"), ("{", "}"), ("", "")]),
            prop::collection::vec(inner, 0..3),
        )
            .prop_map(|((open, close), inside)| format!("{open}{}{close}", inside.concat()))
    })
}

fn ty() -> impl Strategy<Value = GenType> {
    #[derive(Debug, Clone)]
    enum Sort {
        Opaque(Kind, Option<String>),
        Alias(String),
        Record(String),
        Enum(String),
        Error(Option<String>, u16),
    }
    let kind = select(vec![
        Kind::Data { encodable: true },
        Kind::Data { encodable: false },
        Kind::Handle,
        Kind::Function,
    ]);
    let sort = prop_oneof![
        (kind, prop::option::of(lower())).prop_map(|(kind, native)| Sort::Opaque(kind, native)),
        balanced().prop_map(|text| {
            let text = text.trim_matches([' ', '\t']);
            Sort::Alias(if text.is_empty() { "int" } else { text }.to_owned())
        }),
        balanced().prop_map(Sort::Record),
        balanced().prop_map(Sort::Enum),
        (prop::option::of(balanced()), 400u16..600)
            .prop_map(|(list, status)| Sort::Error(list, status)),
    ];
    (upper(), prop::collection::btree_set(upper(), 0..3), sort).prop_map(|(name, params, sort)| {
        let mut params: Vec<String> = params.into_iter().rev().collect();
        if let Sort::Error(..) = sort {
            params.clear();
        }
        let list = if params.is_empty() {
            String::new()
        } else {
            format!("<{}>", params.join(", "))
        };
        let head = format!("{name}{list}");
        let (line, definition, native) = match sort {
            Sort::Opaque(kind, native) => {
                (format!("type {head}"), Definition::Opaque(kind), native)
            }
            Sort::Alias(text) => (format!("type {head} = {text}"), Definition::Alias, None),
            Sort::Record(text) => (format!("type {head} {{{text}}}"), Definition::Record, None),
            Sort::Enum(text) => (format!("enum {head} {{{text}}}"), Definition::Enum, None),
            Sort::Error(list, status) => {
                let list = list.map_or_else(String::new, |text| format!("({text})"));
                (
                    format!("error {head}{list} -> {status}"),
                    Definition::Error,
                    None,
                )
            }
        };
        GenType {
            name,
            line,
            params,
            definition,
            native,
        }
    })
}

// ── Files ───────────────────────────────────────────────────────────────────

#[derive(Debug, Clone)]
struct GenFile {
    leading: Above,
    module: bool,
    name: String,
    entries: Vec<Gen>,
    trailing: Above,
}

fn file() -> impl Strategy<Value = GenFile> {
    any::<bool>().prop_flat_map(|module| {
        let function = (above(), function(module)).prop_map(|(a, f)| Gen::Function(a, f));
        let entry = if module {
            // A module holds functions only (README section 4).
            function.boxed()
        } else {
            prop_oneof![function, (above(), ty()).prop_map(|(a, t)| Gen::Type(a, t))].boxed()
        };
        (
            above(),
            lower(),
            prop::collection::vec(entry, 0..6),
            above(),
        )
            .prop_map(move |(leading, name, entries, trailing)| GenFile {
                leading,
                module,
                name,
                entries,
                trailing,
            })
    })
}

/// A list as an `effects` or `errors` line writes it.
fn list(items: &[&str]) -> String {
    if items.is_empty() {
        "none".to_owned()
    } else {
        items.join(", ")
    }
}

fn mark_name(mark: Mark) -> &'static str {
    match mark {
        Mark::Member => "member",
        Mark::Toplevel => "toplevel",
        Mark::Test => "test",
        Mark::Waits => "waits",
    }
}

fn kind_text(kind: Kind) -> &'static str {
    match kind {
        Kind::Data { encodable: true } => "data",
        Kind::Data { encodable: false } => "data noencode",
        Kind::Handle => "handle",
        Kind::Function => "function",
    }
}

impl GenFunction {
    fn full_name(&self) -> String {
        match &self.owner {
            Some(owner) => format!("{owner}.{}", self.name),
            None => self.name.clone(),
        }
    }

    fn line(&self) -> String {
        format!("fn {}{}", self.full_name(), self.signature.text())
    }

    fn implementation(&self) -> Implementation<'_> {
        match &self.native {
            Some(symbol) => Implementation::Native { symbol },
            None => Implementation::Prelude,
        }
    }

    fn render(&self) -> String {
        let effects: Vec<&str> = self.effects.iter().map(|e| e.name()).collect();
        let errors: Vec<&str> = self.errors.iter().map(String::as_str).collect();
        let marks: Vec<&str> = self.marks.iter().map(|m| mark_name(*m)).collect();
        let marks = if marks.is_empty() {
            String::new()
        } else {
            format!("    marks {}\n", marks.join(" "))
        };
        let implementation = match &self.native {
            Some(symbol) => format!("native {symbol}"),
            None => "prelude".to_owned(),
        };
        format!(
            "{}\n    effects {}\n    errors {}\n{marks}    {implementation}\n",
            self.line(),
            list(&effects),
            list(&errors),
        )
    }
}

impl GenType {
    fn implementation(&self) -> Option<Implementation<'_>> {
        match (self.definition, &self.native) {
            (Definition::Opaque(_), Some(symbol)) => Some(Implementation::Native { symbol }),
            (Definition::Opaque(_), None) => Some(Implementation::Builtin),
            _ => None,
        }
    }

    fn render(&self) -> String {
        let details = match (self.definition, &self.native) {
            (Definition::Opaque(kind), Some(symbol)) => {
                format!("    kind {}\n    native {symbol}\n", kind_text(kind))
            }
            (Definition::Opaque(kind), None) => {
                format!("    kind {}\n    builtin\n", kind_text(kind))
            }
            _ => String::new(),
        };
        format!("{}\n{details}", self.line)
    }
}

fn render(f: &GenFile) -> String {
    let mut out = f.leading.text.clone();
    if f.module {
        out += &format!("module std.{}\n", f.name);
    } else {
        out += &format!("prelude {}\n", f.name);
    }
    for e in &f.entries {
        match e {
            Gen::Function(above, function) => {
                out += &above.text;
                out += &function.render();
            }
            Gen::Type(above, ty) => {
                out += &above.text;
                out += &ty.render();
            }
        }
    }
    out + &f.trailing.text
}

// The case count is proptest's default, or `PROPTEST_CASES` (CI's long job
// raises it).
proptest! {
    #[test]
    fn generated_files_parse_to_their_parts_and_print_back(g in file()) {
        let text = render(&g);
        let m = parse("g.sig", &text).map_err(|e| TestCaseError::fail(format!("{e}\n{text}")))?;
        prop_assert_eq!(m.to_string(), text.clone());
        prop_assert_eq!(m.leading(), g.leading.text.as_str());
        prop_assert_eq!(m.trailing(), g.trailing.text.as_str());
        let expected_namespace = if g.module {
            Namespace::Module { path: &text[m.namespace_range().to_usize()] }
        } else {
            Namespace::Prelude { label: g.name.as_str() }
        };
        prop_assert_eq!(m.namespace(), expected_namespace);
        prop_assert_eq!(m.entries().len(), g.entries.len());
        for (e, ge) in m.entries().iter().zip(&g.entries) {
            match (e, ge) {
                (Entry::Function(f), Gen::Function(above, want)) => {
                    prop_assert_eq!(f.leading(), above.text.as_str());
                    prop_assert_eq!(f.doc(), above.doc.as_deref());
                    prop_assert_eq!(e.doc(), above.doc.as_deref());
                    prop_assert_eq!(f.declaration(), want.line());
                    prop_assert_eq!(f.owner(), want.owner.as_deref());
                    prop_assert_eq!(f.name(), want.name.as_str());
                    prop_assert_eq!(f.signature(), want.signature.text());
                    prop_assert_eq!(&text[f.signature_range().to_usize()], f.signature());
                    let params: Vec<GenParam> = f
                        .params()
                        .iter()
                        .map(|p| (text[p.range.to_usize()].to_owned(), p.form))
                        .collect();
                    prop_assert_eq!(&params, &want.signature.params);
                    prop_assert_eq!(&text[f.result_range().to_usize()], want.signature.result.as_str());
                    prop_assert_eq!(
                        f.updates_receiver(),
                        params.iter().any(|(_, form)| *form == ParamForm::UpdatedReceiver)
                    );
                    prop_assert_eq!(f.effects(), want.effects.iter().copied().collect::<Effects>());
                    prop_assert_eq!(f.errors().iter().collect::<Vec<_>>(), want.errors.iter().map(String::as_str).collect::<Vec<_>>());
                    prop_assert_eq!(f.marks().iter().collect::<Vec<_>>(), want.marks.clone());
                    prop_assert_eq!(f.implementation(), want.implementation());
                }
                (Entry::Type(t), Gen::Type(above, want)) => {
                    prop_assert_eq!(t.leading(), above.text.as_str());
                    prop_assert_eq!(t.doc(), above.doc.as_deref());
                    prop_assert_eq!(e.doc(), above.doc.as_deref());
                    prop_assert_eq!(t.declaration(), want.line.as_str());
                    prop_assert_eq!(t.name(), want.name.as_str());
                    prop_assert_eq!(t.params().iter().collect::<Vec<_>>(), want.params.iter().map(String::as_str).collect::<Vec<_>>());
                    prop_assert_eq!(t.definition(), want.definition);
                    prop_assert_eq!(t.implementation(), want.implementation());
                }
                _ => prop_assert!(false, "entry kinds differ"),
            }
        }
    }

    #[test]
    fn crlf_files_parse_like_lf_files(g in file()) {
        let text = render(&g);
        let crlf = text.replace('\n', "\r\n");
        let a = parse("g.sig", &text).unwrap();
        let b = parse("g.sig", &crlf).unwrap();
        prop_assert_eq!(a.to_string(), b.to_string());
        let docs = |m: &ryo_sig::Module<'_>| -> Vec<Option<String>> {
            m.entries().iter().map(|e| e.doc().map(|d| d.replace("\r\n", "\n"))).collect()
        };
        prop_assert_eq!(docs(&a), docs(&b));
    }

    #[test]
    fn edits_of_valid_files_never_panic(g in file(), at in any::<prop::sample::Index>(), insert in "[ -~\t\r\n#é]{0,3}", delete in 0usize..4) {
        let text = render(&g);
        let mut cut = at.index(text.len() + 1);
        while !text.is_char_boundary(cut) {
            cut -= 1;
        }
        let mut end = (cut + delete).min(text.len());
        while !text.is_char_boundary(end) {
            end += 1;
        }
        let edited = format!("{}{}{}", &text[..cut], insert, &text[end..]);
        check_any(&edited)?;
    }

    #[test]
    fn manifest_shaped_noise_never_panics(lines in prop::collection::vec(prop_oneof![
        Just("module std.x".to_owned()),
        Just("prelude p".to_owned()),
        Just("fn f(x: int) -> int".to_owned()),
        Just("fn f(x) -> int".to_owned()),
        Just("fn T.f<A>(var x: [A], y: int = 1) -> void".to_owned()),
        Just("fn F(j: job, ...job, f: () -> int) -> int".to_owned()),
        Just("type T<A, B> = { a: A }".to_owned()),
        Just("type T { a: int }".to_owned()),
        Just("type T<A>".to_owned()),
        Just("enum E { a, b }".to_owned()),
        Just("error X(a: int) -> 404".to_owned()),
        Just("    effects none".to_owned()),
        Just("    effects time, env".to_owned()),
        Just("    errors A, B".to_owned()),
        Just("    marks member waits".to_owned()),
        Just("    kind data noencode".to_owned()),
        Just("    native s".to_owned()),
        Just("    prelude".to_owned()),
        Just("    builtin".to_owned()),
        Just("# c".to_owned()),
        Just("/// d".to_owned()),
        Just(String::new()),
        "[ -~é]{0,12}",
    ], 0..16), crlf in any::<bool>(), final_break in any::<bool>()) {
        let sep = if crlf { "\r\n" } else { "\n" };
        let mut text = lines.join(sep);
        if final_break {
            text.push_str(sep);
        }
        check_any(&text)?;
    }

    /// Text made of the characters the split looks at: every accepted
    /// signature is its parameters joined by `, `, and its result.
    #[test]
    fn signature_shaped_noise_never_panics(inside in "[abT:,=<>(){}\\[\\]\" .\\\\-]{0,24}", result in "[a<>()\\[\\]\" -]{0,6}") {
        for line in [
            format!("fn f({inside}) -> {result}"),
            format!("fn f(a: {inside}) -> {result}"),
            format!("fn f{inside}"),
            format!("type T = {inside}"),
            format!("error E({inside}) -> 404{result}"),
        ] {
            check_any(&format!("prelude p\n{}\n    effects none\n    errors none\n    prelude\n", line.trim_end()))?;
            check_any(&format!("prelude p\n{}\n", line.trim_end()))?;
        }
    }

    #[test]
    fn any_text_never_panics(text in "\\PC{0,200}") {
        check_any(&text)?;
    }
}

/// Parses `text`: on success it must print back (modulo `\r\n`), and each
/// signature must be the text of its parts; on failure the error's range
/// must lie within the text and its position match it.
fn check_any(text: &str) -> Result<(), TestCaseError> {
    match parse("n.sig", text) {
        Ok(m) => {
            let again = parse("n.sig", text).unwrap();
            prop_assert_eq!(&m, &again);
            prop_assert_eq!(m.to_string(), text.replace("\r\n", "\n"));
            for f in m.functions() {
                let params: Vec<&str> = f
                    .params()
                    .iter()
                    .map(|p| &text[p.range.to_usize()])
                    .collect();
                let tail = format!(
                    "({}) -> {}",
                    params.join(", "),
                    &text[f.result_range().to_usize()]
                );
                prop_assert!(f.signature().ends_with(&tail), "{}\n{tail}", f.signature());
                let head = &f.signature()[..f.signature().len() - tail.len()];
                prop_assert!(
                    head.is_empty() || (head.starts_with('<') && head.ends_with('>')),
                    "{}",
                    f.signature()
                );
            }
        }
        Err(e) => {
            let r = e.range();
            prop_assert!(r.start() <= r.end());
            prop_assert!(r.end() as usize <= text.len());
            prop_assert!(e.line() >= 1 && e.column() >= 1);
            let before = &text[..r.start() as usize];
            let line = before.matches('\n').count() as u32 + 1;
            prop_assert_eq!(e.line(), line);
            prop_assert!(!e.to_string().contains('\n'));
        }
    }
    Ok(())
}
