//! Printing any tree reproduces its source byte for byte (plan T-FE-01,
//! Done when; brief: "tokens keep exact text and trivia"), for hand-built
//! trees with comments, blank lines, CRLF line ends, tabs and text in other
//! scripts (§2.1, §2.3, §2.4(4)), and the split of trivia into trailing and
//! leading parts that the contract documents.

use ryo_syntax::SyntaxKind as K;
use ryo_syntax::tree::{GreenBuilder, SyntaxNode, TriviaKind, is_trivia};

use super::fixtures;
use super::generate::generate;
use super::support::is_all_trivia;

/// Every way of printing a tree, and of printing each of its nodes.
fn check_printing(name: &str, src: &str, root: &SyntaxNode) {
    let tree = root.tree();
    assert_eq!(tree.text(), src, "{name}: the tree's text");
    assert_eq!(tree.to_string(), src, "{name}: Display of the tree");
    assert_eq!(tree.text_len() as usize, src.len(), "{name}: text length");
    assert_eq!(root.print(), src, "{name}: printing the root");
    assert_eq!(root.full_text(), src, "{name}: the root's full text");
    assert_eq!(root.to_string(), src, "{name}: Display of the root");
    let mut joined = String::new();
    for t in root.tokens() {
        joined.push_str(t.gap());
        joined.push_str(t.text());
        assert!(
            is_all_trivia(t.gap()),
            "{name}: the gap of {t:?} is trivia: {:?}",
            t.gap()
        );
        assert!(
            is_trivia(t.gap()),
            "{name}: the crate agrees that {:?} is trivia",
            t.gap()
        );
        assert_eq!(
            t.text().is_empty(),
            t.kind() == K::EOF,
            "{name}: only EOF is empty: {t:?}"
        );
        assert_eq!(t.to_string(), t.text(), "{name}: Display of a token");
    }
    assert_eq!(
        joined, src,
        "{name}: the gaps and texts of the tokens, in order"
    );
    let last = root.last_token().expect("a token");
    assert_eq!(last.kind(), K::EOF, "{name}: the last token is EOF");
    assert_eq!(
        last.text_range(),
        ryo_base::TextRange::empty(src.len() as u32),
        "{name}: EOF is empty, at the end of the text"
    );
    assert!(
        is_all_trivia(last.gap()),
        "{name}: EOF's gap is the trivia at the end"
    );
    for node in root.descendants() {
        assert_eq!(node.print(), node.full_text(), "{name}: printing {node:?}");
        let full = node.full_text();
        let text = node.text();
        assert!(
            full.ends_with(text),
            "{name}: {node:?}'s text ends its full text"
        );
        assert!(
            is_all_trivia(&full[..full.len() - text.len()]),
            "{name}: {node:?}'s full text is trivia and then its text"
        );
        assert_eq!(node.to_string(), full, "{name}: Display of {node:?}");
    }
}

#[test]
fn every_hand_built_tree_prints_its_source() {
    for f in fixtures::all() {
        check_printing(f.name, &f.src, &f.root());
    }
}

#[test]
fn a_generated_tree_of_several_hundred_kib_prints_its_source() {
    let s = generate(512 * 1024, 7);
    for reserve in [true, false] {
        let root = SyntaxNode::new_root(s.build(reserve));
        assert_eq!(root.print(), s.text);
        assert_eq!(root.tree().text(), s.text);
        assert_eq!(root.tree().element_count() as usize, s.elements());
    }
}

#[test]
fn trivia_keeps_crlf_tabs_blank_lines_comments_and_other_scripts() {
    let f = fixtures::trivia();
    let root = f.root();
    let tokens: Vec<_> = root.tokens().collect();
    let newlines: Vec<_> = tokens.iter().filter(|t| t.kind() == K::NEWLINE).collect();
    assert!(!newlines.is_empty());
    for nl in &newlines {
        assert_eq!(
            nl.text(),
            "\r\n",
            "a NEWLINE's text is its one CRLF terminator (§2.1(2))"
        );
    }
    let docs: Vec<_> = tokens
        .iter()
        .filter(|t| t.kind() == K::DOC)
        .map(|t| t.text().to_owned())
        .collect();
    assert_eq!(
        docs,
        ["/// Größte Seite.", "/// 二行目"],
        "a DOC is its comment, without the terminator"
    );
    let error = tokens
        .iter()
        .find(|t| t.kind() == K::ERROR_TOKEN)
        .expect("an error token");
    assert_eq!(
        error.text(),
        "größe",
        "bytes that are no name are kept as written (§2.4(4))"
    );
    let string = tokens
        .iter()
        .find(|t| t.kind() == K::STRING)
        .expect("a string");
    assert_eq!(string.text(), "\"naïve ☕\"");
    let ret = tokens
        .iter()
        .find(|t| t.kind() == K::RETURN_KW)
        .expect("return");
    assert_eq!(ret.gap(), "\t// tab before\r\n\t\t");
    let int = ret.next_token().expect("the value");
    assert_eq!((int.gap(), int.text()), ("  ", "1"));
    let eof = tokens.last().expect("EOF");
    assert_eq!(eof.gap(), "// the end, no newline: 終");
    // Blank lines after a NEWLINE belong to the next token's gap: several
    // terminators make one NEWLINE (§2.9).
    let fn_kw = tokens.iter().find(|t| t.kind() == K::FN_KW).expect("fn");
    assert_eq!(fn_kw.gap(), "\r\n\r\n");
}

#[test]
fn a_comment_on_the_same_line_trails_the_token_before_it() {
    let f = fixtures::trivia();
    let root = f.root();
    let string = root
        .tokens()
        .find(|t| t.kind() == K::STRING)
        .expect("a string");
    let trailing = string.trailing_trivia();
    assert_eq!(trailing.text(), " // trailing ünïcode");
    let kinds: Vec<_> = trailing.pieces().map(|p| p.kind).collect();
    assert_eq!(kinds, [TriviaKind::Whitespace, TriviaKind::Comment]);
    for p in trailing.pieces() {
        assert_eq!(
            &f.src[p.range.to_usize()],
            &trailing.text()[(p.range.start() - trailing.range().start()) as usize
                ..(p.range.end() - trailing.range().start()) as usize]
        );
    }
    let brace = root.tokens().find(|t| t.kind() == K::L_BRACE).expect("{");
    assert_eq!(brace.trailing_trivia().text(), "\t// tab before");
    let ret = brace.next_token().expect("return");
    let leading: Vec<_> = ret
        .leading_trivia()
        .map(|p| (p.kind, f.src[p.range.to_usize()].to_owned()))
        .collect();
    assert_eq!(
        leading,
        [
            (TriviaKind::LineEnd, "\r\n".to_owned()),
            (TriviaKind::Whitespace, "\t\t".to_owned())
        ]
    );
}

#[test]
fn trailing_and_leading_trivia_split_every_gap() {
    for f in fixtures::all() {
        let root = f.root();
        let tokens: Vec<_> = root.tokens().collect();
        for (i, t) in tokens.iter().enumerate() {
            let leading: String = t
                .leading_trivia()
                .map(|p| &f.src[p.range.to_usize()])
                .collect();
            if i == 0 {
                assert_eq!(
                    leading,
                    t.gap(),
                    "{}: the first token leads with its whole gap",
                    f.name
                );
                continue;
            }
            let before = &tokens[i - 1];
            let trailing = before.trailing_trivia();
            assert!(
                !trailing.text().contains(['\n', '\r']),
                "{}: trailing trivia stops before a line end",
                f.name
            );
            assert_eq!(
                format!("{}{leading}", trailing.text()),
                t.gap(),
                "{}: trailing trivia of {before:?} and leading trivia of {t:?} make the gap",
                f.name
            );
            assert_eq!(trailing.range().start(), t.gap_range().start());
        }
        let last = tokens.last().expect("EOF");
        assert_eq!(
            last.trailing_trivia().text(),
            "",
            "{}: nothing trails EOF",
            f.name
        );
    }
}

/// The contract (module `tree`): "a comment on a line of its own leads the
/// next token". After a `NEWLINE` token, whose text is the line terminator,
/// the next line has begun, so a comment there is on a line of its own.
#[test]
fn a_comment_on_a_line_of_its_own_leads_the_next_token_even_after_a_newline_token() {
    let src = "use a\n// about b\nuse b\n// the end";
    let mut b = GreenBuilder::new();
    b.start_node(K::PROGRAM);
    for (gap, name) in [("", "a"), ("// about b\n", "b")] {
        b.start_node(K::ITEM);
        b.start_node(K::USE_DECL);
        b.token(K::USE_KW, gap, "use");
        b.start_node(K::MODULE_PATH);
        b.token(K::LOWER, " ", name);
        b.finish_node();
        b.finish_node();
        b.finish_node();
        b.token(K::NEWLINE, "", "\n");
    }
    b.token(K::EOF, "// the end", "");
    b.finish_node();
    let root = SyntaxNode::new_root(b.finish());
    assert_eq!(root.print(), src);
    let second_use = root
        .tokens()
        .filter(|t| t.kind() == K::USE_KW)
        .nth(1)
        .expect("use");
    let leading: Vec<_> = second_use.leading_trivia().map(|p| p.kind).collect();
    assert_eq!(
        leading,
        [TriviaKind::Comment, TriviaKind::LineEnd],
        "the comment above `use b` leads it"
    );
    let first_newline = root
        .tokens()
        .find(|t| t.kind() == K::NEWLINE)
        .expect("NEWLINE");
    assert_eq!(
        first_newline.trailing_trivia().text(),
        "",
        "nothing trails a line terminator"
    );
    let eof = root.last_token().expect("EOF");
    assert_eq!(
        eof.leading_trivia().map(|p| p.kind).collect::<Vec<_>>(),
        [TriviaKind::Comment],
        "the last comment, on a line of its own, leads EOF"
    );
}

#[test]
fn edge_files_print_back() {
    for f in [
        fixtures::empty(),
        fixtures::blank(),
        fixtures::comments_only(),
        fixtures::no_final_newline(),
    ] {
        let root = f.root();
        assert_eq!(root.print(), f.src, "{}", f.name);
        assert_eq!(root.full_range().len() as usize, f.src.len(), "{}", f.name);
    }
    let empty = fixtures::empty().root();
    assert_eq!(empty.kind(), K::PROGRAM);
    assert_eq!(
        empty.tokens().map(|t| t.kind()).collect::<Vec<_>>(),
        [K::EOF]
    );
    assert!(empty.text_range().is_empty());
    let comments = fixtures::comments_only().root();
    let pieces: Vec<_> = comments
        .last_token()
        .expect("EOF")
        .leading_trivia()
        .map(|p| p.kind)
        .collect();
    assert_eq!(
        pieces,
        [
            TriviaKind::Comment,
            TriviaKind::LineEnd,
            TriviaKind::DocComment,
            TriviaKind::LineEnd,
            TriviaKind::Comment,
            TriviaKind::LineEnd,
            TriviaKind::Comment,
        ],
        "a `///` comment that documents nothing stays trivia (§2.3(2))"
    );
}

#[test]
fn trivia_is_space_tab_line_ends_and_comments_only() {
    for ok in [
        "",
        " ",
        "\t",
        "\n",
        "\r\n",
        "// x",
        "// x\r\n  // y\n",
        "/// doc",
        "//\r\n",
    ] {
        assert!(is_trivia(ok), "{ok:?} is trivia");
        assert!(is_all_trivia(ok));
    }
    // A lone CR is not a line end (§2.1(2)); only spaces and tabs are
    // blanks (§2.1(4)); comments run to the line end, so `/* */` is not
    // trivia (§2.3(3)).
    for bad in [
        "\r", "a", "/", "/* x */", "\u{a0}", "\u{feff}", "\u{b}", "\u{c}", "// x\ry", " \r ",
    ] {
        assert!(!is_trivia(bad), "{bad:?} is not trivia");
        assert!(!is_all_trivia(bad));
    }
}

fn one_token(kind: K, gap: &str, text: &str) {
    let mut b = GreenBuilder::new();
    b.start_node(K::PROGRAM);
    b.token(kind, gap, text);
    b.token(K::EOF, "", "");
    b.finish_node();
    let _ = b.finish();
}

#[test]
#[should_panic(expected = "not trivia")]
fn a_lone_carriage_return_cannot_be_a_gap() {
    one_token(K::LOWER, "\r", "a");
}

#[test]
#[should_panic(expected = "not trivia")]
fn a_no_break_space_cannot_be_a_gap() {
    one_token(K::LOWER, "\u{a0}", "a");
}

#[test]
#[should_panic(expected = "NEWLINE")]
fn a_newline_is_one_line_terminator() {
    one_token(K::NEWLINE, "", "\n\n");
}

#[test]
#[should_panic]
fn a_token_of_fixed_text_keeps_its_text() {
    one_token(K::FN_KW, "", "fun");
}

#[test]
#[should_panic]
fn only_eof_has_empty_text() {
    one_token(K::LOWER, "", "");
}
