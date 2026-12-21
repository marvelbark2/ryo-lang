//! Property tests of the manifest format: generated valid files parse to
//! what was generated and print back to their text; any text is either
//! accepted or rejected with a located error, never a panic.

use proptest::prelude::*;
use ryo_std::manifest::{Effect, Effects, Entry, Implementation, Namespace, parse};

#[derive(Debug, Clone)]
enum Gen {
    Function {
        leading: String,
        owner: Option<String>,
        name: String,
        signature: String,
        effects: Vec<bool>,
        errors: Vec<String>,
        native: Option<String>,
    },
    Type {
        leading: String,
        name: String,
        params: Vec<String>,
        definition: Option<String>,
        native: Option<String>,
    },
}

#[derive(Debug, Clone)]
struct GenFile {
    leading: String,
    module: bool,
    name: String,
    entries: Vec<Gen>,
    trailing: String,
}

fn lower() -> impl Strategy<Value = String> {
    "[a-z][a-z0-9_]{0,7}"
}

fn upper() -> impl Strategy<Value = String> {
    "[A-Z][A-Za-z0-9]{0,7}"
}

/// Free text for a line's rest: no line break, no trailing white space.
fn rest(first: &'static str) -> impl Strategy<Value = String> {
    proptest::string::string_regex(&format!("{first}[ -~é…\t]{{0,40}}"))
        .expect("a valid pattern")
        .prop_map(|s| s.trim_end_matches([' ', '\t']).to_owned())
}

fn trivia() -> impl Strategy<Value = String> {
    prop::collection::vec(prop_oneof![Just(String::new()), rest("#")], 0..3)
        .prop_map(|lines| lines.into_iter().map(|l| l + "\n").collect())
}

fn entry() -> impl Strategy<Value = Gen> {
    let function = (
        trivia(),
        prop::option::of(upper()),
        lower(),
        rest("[(<]"),
        prop::collection::vec(any::<bool>(), 14),
        prop::collection::btree_set(upper(), 0..4),
        prop::option::of(lower()),
    )
        .prop_map(
            |(leading, owner, name, signature, effects, errors, native)| Gen::Function {
                leading,
                owner,
                name,
                signature,
                effects,
                errors: errors.into_iter().collect(),
                native,
            },
        );
    let ty = (
        trivia(),
        upper(),
        prop::collection::btree_set(upper(), 0..3),
        prop::option::of(rest("[!-~é]")),
        prop::option::of(lower()),
    )
        .prop_map(|(leading, name, params, definition, native)| Gen::Type {
            leading,
            name,
            params: params.into_iter().rev().collect(),
            definition,
            native,
        });
    prop_oneof![function, ty]
}

fn file() -> impl Strategy<Value = GenFile> {
    (
        trivia(),
        any::<bool>(),
        lower(),
        prop::collection::vec(entry(), 0..6),
        trivia(),
    )
        .prop_map(|(leading, module, name, entries, trailing)| GenFile {
            leading,
            module,
            name,
            entries,
            trailing,
        })
}

fn implementation(native: &Option<String>) -> String {
    native
        .as_ref()
        .map_or_else(|| "prelude".to_owned(), |s| format!("native {s}"))
}

fn render(f: &GenFile) -> String {
    let mut out = f.leading.clone();
    if f.module {
        out += &format!("module std.{}\n", f.name);
    } else {
        out += &format!("prelude {}\n", f.name);
    }
    for e in &f.entries {
        match e {
            Gen::Function {
                leading,
                owner,
                name,
                signature,
                effects,
                errors,
                native,
            } => {
                out += leading;
                let full = owner
                    .as_ref()
                    .map_or_else(|| name.clone(), |o| format!("{o}.{name}"));
                let effs: Vec<&str> = Effect::ALL
                    .iter()
                    .zip(effects)
                    .filter(|(_, on)| **on)
                    .map(|(e, _)| e.name())
                    .collect();
                let effs = if effs.is_empty() {
                    "none".to_owned()
                } else {
                    effs.join(", ")
                };
                let errs = if errors.is_empty() {
                    "none".to_owned()
                } else {
                    errors.join(", ")
                };
                out += &format!(
                    "fn {full}{signature}\n    effects {effs}\n    errors {errs}\n    {}\n",
                    implementation(native)
                );
            }
            Gen::Type {
                leading,
                name,
                params,
                definition,
                native,
            } => {
                out += leading;
                out += &format!("type {name}");
                if !params.is_empty() {
                    out += &format!("<{}>", params.join(", "));
                }
                if let Some(d) = definition {
                    out += &format!(" = {d}");
                }
                out += &format!("\n    {}\n", implementation(native));
            }
        }
    }
    out + &f.trailing
}

// The case count is proptest's default, or `PROPTEST_CASES` (CI's long job
// raises it).
proptest! {
    #[test]
    fn generated_files_parse_to_their_parts_and_print_back(g in file()) {
        let text = render(&g);
        let m = parse("g.sig", &text).map_err(|e| TestCaseError::fail(format!("{e}\n{text}")))?;
        prop_assert_eq!(m.to_string(), text.clone());
        prop_assert_eq!(m.leading(), g.leading.as_str());
        prop_assert_eq!(m.trailing(), g.trailing.as_str());
        let expected_namespace = if g.module {
            Namespace::Module { path: &text[m.namespace_range().to_usize()] }
        } else {
            Namespace::Prelude { label: g.name.as_str() }
        };
        prop_assert_eq!(m.namespace(), expected_namespace);
        prop_assert_eq!(m.entries().len(), g.entries.len());
        for (e, ge) in m.entries().iter().zip(&g.entries) {
            match (e, ge) {
                (Entry::Function(f), Gen::Function { leading, owner, name, signature, effects, errors, native }) => {
                    prop_assert_eq!(f.leading(), leading.as_str());
                    prop_assert_eq!(f.owner(), owner.as_deref());
                    prop_assert_eq!(f.name(), name.as_str());
                    prop_assert_eq!(f.signature(), signature.as_str());
                    let want: Effects = Effect::ALL.iter().zip(effects).filter(|(_, on)| **on).map(|(e, _)| *e).collect();
                    prop_assert_eq!(f.effects(), want);
                    prop_assert_eq!(f.errors().iter().collect::<Vec<_>>(), errors.iter().map(String::as_str).collect::<Vec<_>>());
                    let want_impl = native.as_deref().map_or(Implementation::Prelude, |symbol| Implementation::Native { symbol });
                    prop_assert_eq!(f.implementation(), want_impl);
                    prop_assert_eq!(&text[f.signature_range().to_usize()], f.signature());
                }
                (Entry::Type(t), Gen::Type { leading, name, params, definition, native }) => {
                    prop_assert_eq!(t.leading(), leading.as_str());
                    prop_assert_eq!(t.name(), name.as_str());
                    prop_assert_eq!(t.params().iter().collect::<Vec<_>>(), params.iter().map(String::as_str).collect::<Vec<_>>());
                    prop_assert_eq!(t.definition(), definition.as_deref());
                    let want_impl = native.as_deref().map_or(Implementation::Prelude, |symbol| Implementation::Native { symbol });
                    prop_assert_eq!(t.implementation(), want_impl);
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
        Just("fn f(x) -> int".to_owned()),
        Just("fn T.f<A>(x)".to_owned()),
        Just("type T<A, B> = { a: A }".to_owned()),
        Just("    effects none".to_owned()),
        Just("    effects time, env".to_owned()),
        Just("    errors A, B".to_owned()),
        Just("    native s".to_owned()),
        Just("    prelude".to_owned()),
        Just("# c".to_owned()),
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

    #[test]
    fn any_text_never_panics(text in "\\PC{0,200}") {
        check_any(&text)?;
    }
}

/// Parses `text`: on success it must print back (modulo `\r\n`); on failure
/// the error's range must lie within the text and its position match it.
fn check_any(text: &str) -> Result<(), TestCaseError> {
    match parse("n.sig", text) {
        Ok(m) => {
            let again = parse("n.sig", text).unwrap();
            prop_assert_eq!(&m, &again);
            prop_assert_eq!(m.to_string(), text.replace("\r\n", "\n"));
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
