//! The embedded library: every signature and every definition is read by the
//! language's parser, and its overloads keep §4.6(4). Whoever writes entries
//! keeps this green.

use super::support::written;
use ryo_base::TextRange;
use ryo_sema::sig::{SignatureParam, check_overloads, std_signatures};
use ryo_sig::{Definition, Entry, Function, Module, ParamForm, std_library};
use ryo_syntax::SyntaxKind;
use ryo_syntax::ast::{AstElement, AstNode};
use ryo_syntax::tree::{GreenTree, SyntaxNode, WalkEvent};

/// Asserts that no error stands in `tree`.
#[track_caller]
fn no_error(tree: &GreenTree, what: &str) {
    let root = SyntaxNode::new_root(tree.clone());
    for element in root.descendants_with_tokens() {
        assert!(
            !matches!(element.kind(), SyntaxKind::ERROR | SyntaxKind::ERROR_TOKEN),
            "{what}: {element:?}"
        );
    }
    // The walk that makes no cursors sees as many elements.
    let walked = root
        .preorder()
        .filter(|e| !matches!(e, WalkEvent::Leave { .. }))
        .count();
    assert!(walked > 0, "{what}");
}

/// Where a parameter with a name begins, its `var` left out.
fn param_start(param: &SignatureParam<'_>) -> u32 {
    param.name_range.expect("a name").start()
}

fn functions() -> impl Iterator<Item = (&'static Module<'static>, &'static Function<'static>)> {
    let library = std_library().unwrap_or_else(|e| panic!("{e}"));
    library
        .modules()
        .iter()
        .flat_map(|m| m.functions().map(move |f| (m, f)))
}

#[test]
fn every_signature_is_read() {
    let read = std_signatures().unwrap_or_else(|e| panic!("{e}"));
    let mut count = 0;
    let mut functions = functions();
    for (id, signature) in read.signatures() {
        let signature = signature.unwrap_or_else(|e| panic!("{e}"));
        let (module, function) = functions.next().unwrap();
        let what = format!("{}: {}", module.file(), function.declaration());
        assert_eq!(id.name, function.full_name());
        no_error(signature.tree(), &what);

        // The tree has the parameters that have a node, and no others.
        let with_node = function
            .params()
            .iter()
            .filter(|p| matches!(p.form, ParamForm::Ordinary | ParamForm::UpdatedReceiver))
            .count();
        let in_the_tree = signature
            .declaration()
            .params()
            .map_or(0, |p| p.params().count());
        assert_eq!(in_the_tree, with_node, "{what}");
        let forms =
            |forms: &mut dyn Iterator<Item = (ParamForm, TextRange)>| forms.collect::<Vec<_>>();
        assert_eq!(
            forms(&mut signature.params().iter().map(|p| (p.form, p.range))),
            forms(&mut function.params().iter().map(|p| (p.form, p.range))),
            "{what}"
        );
        count += 1;
    }
    assert!(functions.next().is_none());
    assert_eq!(
        count,
        std_library()
            .unwrap()
            .modules()
            .iter()
            .flat_map(Module::functions)
            .count()
    );
}

#[test]
fn every_range_of_a_signature_is_that_of_its_text() {
    let read = std_signatures().unwrap();
    let mut choices = 0;
    let mut bounds = 0;
    for ((_, signature), (module, function)) in read.signatures().zip(functions()) {
        let signature = signature.unwrap();
        let what = function.declaration();
        let text = |range: TextRange| &module.text()[range.to_usize()];
        let node = |range: TextRange| text(signature.manifest_range(range));
        for t in signature.type_params() {
            assert_eq!(text(t.range), t.name, "{what}");
            if let Some(bound) = t.bound {
                bounds += 1;
                assert_eq!(text(bound.range), bound.word.name(), "{what}");
            }
        }
        for p in signature.params() {
            if let Some(range) = p.name_range {
                assert_eq!(Some(text(range)), p.name, "{what}");
            }
            let Some(param) = &p.node else {
                assert!(p.members.is_empty());
                continue;
            };
            let written = text(p.range);
            let written = written.strip_prefix("var ").unwrap_or(written);
            // The tree has the first member of a choice alone.
            let seen = match p.members.first() {
                Some(first) if param.eq().is_none() => {
                    &module.text()[param_start(p) as usize..first.range.end() as usize]
                }
                _ => written,
            };
            assert_eq!(node(param.syntax().text_range()), seen, "{what}");
            assert_eq!(
                Some(node(param.name().unwrap().text_range())),
                p.name,
                "{what}"
            );
            choices += usize::from(!p.members.is_empty());
            for member in &p.members {
                assert_eq!(self::written(&member.ty), text(member.range), "{what}");
                assert_eq!(
                    signature.manifest_range(member.ty.syntax_element().text_range()),
                    member.range
                );
            }
            // Where nothing was blanked the tree's text is the manifest's.
            if p.members.is_empty() {
                assert_eq!(param.syntax().text(), written, "{what}");
            }
        }
        let result = signature.result();
        assert_eq!(
            self::written(result),
            text(function.result_range()),
            "{what}"
        );
        assert_eq!(
            signature.manifest_range(result.syntax_element().text_range()),
            function.result_range()
        );
    }
    assert!(
        choices >= 3 && bounds > 0,
        "{choices} choices, {bounds} bounds"
    );
}

#[test]
fn every_definition_is_read() {
    let read = std_signatures().unwrap();
    let defined: Vec<_> = std_library()
        .unwrap()
        .entries()
        .filter_map(|(id, entry)| match entry {
            Entry::Type(t) if !matches!(t.definition(), Definition::Opaque(_)) => Some((id, t)),
            _ => None,
        })
        .collect();
    let mut count = 0;
    for ((id, definition), &(expected, entry)) in read.definitions().zip(&defined) {
        let definition = definition.unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(id, expected);
        no_error(definition.tree(), entry.declaration());
        assert_eq!(definition.tree().text(), entry.declaration());
        let whole = TextRange::new(0, definition.tree().text_len());
        assert_eq!(definition.manifest_range(whole), entry.declaration_range());
        count += 1;
    }
    assert_eq!(count, defined.len());
}

#[test]
fn every_entry_is_found_by_its_id() {
    let read = std_signatures().unwrap();
    for (id, entry) in std_library().unwrap().entries() {
        let opaque =
            matches!(entry, Entry::Type(t) if matches!(t.definition(), Definition::Opaque(_)));
        let function = matches!(entry, Entry::Function(_));
        assert_eq!(read.signature(id).is_some(), function, "{id:?}");
        assert_eq!(
            read.definition(id).is_some(),
            !function && !opaque,
            "{id:?}"
        );
    }
}

#[test]
fn overloads_differ_in_their_first_parameter() {
    if let Err(e) = check_overloads(std_library().unwrap()) {
        panic!("{e}");
    }
    std_signatures().unwrap().check_overloads().unwrap();
}
