//! [`same`] lets pass what formatting may change (§29.2), and names the first
//! place where anything else differs.

use ryo_syntax::SyntaxKind as K;
use ryo_syntax::fmt::{Difference, DifferenceKind, same};
use ryo_syntax::tree::{SyntaxNode, TriviaKind, WalkEvent, trivia_pieces};

use super::common;
use super::grammar::{parse, try_parse};
use super::productions::SAMPLES;

/// Checks that the two programs differ in nothing.
#[track_caller]
fn passes(first: &str, second: &str) {
    let (a, b) = (parse(first), parse(second));
    assert_eq!(same(&a, &b), Ok(()), "{first}\n---\n{second}");
    assert_eq!(same(&b, &a), Ok(()), "{second}\n---\n{first}");
}

/// Checks that the first difference between the programs is of `kind`, and
/// that `at` and `to` are what is there.
#[track_caller]
fn differs(first: &str, second: &str, kind: DifferenceKind, at: &str, to: &str) {
    let (a, b) = (parse(first), parse(second));
    let found = same(&a, &b).expect_err("a difference");
    let show = |d: Difference| {
        (
            d.kind,
            &first[d.first.to_usize()],
            &second[d.second.to_usize()],
        )
    };
    assert_eq!(show(found), (kind, at, to), "{first}\n---\n{second}");
    let back = same(&b, &a).expect_err("a difference");
    assert_eq!((back.first, back.second), (found.second, found.first));
}

#[test]
fn what_formatting_may_change() {
    passes("let a = 1", "\n\n  let\ta  =\r\n1  \n\n");
    passes("let a = 1;let b = 2", "let a = 1\n\n;\n\nlet b = 2;;");
    passes(
        "type T { a: int, b: int }",
        "type T {\n a: int\n b: int,\n}",
    );
    passes("let a = b(c, [d, e])", "let a = b(c, [d, e, ], )");
    passes("fn f(a: int) {}", "fn f(a: int,) {}");
    passes("use a.{ b }", "use a.{\nb,\n}");
    passes("fn f() { let { a } = b }", "fn f() { let { a, } = b; }");
    passes(
        "let a = b catch { _ => c }",
        "let a = b catch {\n _ => c,\n}",
    );
    passes("let a = // b \nc", "let a =\n\n    // b\nc");
    passes("/// a  \nlet a = 1", "/// a\nlet a = 1");
    passes("let a = b(c // d\n)", "let a = b(c, // d\n)");
    passes("let a = { b }", "let a = {\n  b,\n}");
    passes("let a = { b; }", "let a = {\n  b\n}");
}

#[test]
fn what_formatting_may_change_in_markup() {
    passes("let a = <p>b  c\n  d</p>", "let a = <p>b  c\n\n\td</p>");
    passes("let a = <p>\n  <b/>\n\n</p>", "let a = <p><b /></p>");
    passes("let a = <p b=\"c\" />", "let a = <p\n  b=\"c\"\n/>");
    // What stands in an attribute of a `pre` is not in it.
    passes(
        "let a = <pre b={<i>c\nd</i>}>e</pre>",
        "let a = <pre b={<i>c\n  d</i>}>e</pre>",
    );
    passes(
        "let a = <p>{ f{b;}+c }<pre d={e+f}>g</pre ></p>",
        "let a = <p>{f { b } + c}<pre d={e + f}>g</pre></p>",
    );
}

#[test]
fn tokens() {
    use DifferenceKind::Token;
    differs("let a = 1", "let b = 1", Token, "a", "b");
    differs("let a = 1", "let a = 1.0", Token, "1", "1.0");
    differs("let a = \"b {c}\"", "let a = \"b {d}\"", Token, "c", "d");
    differs(
        "let a = \"b {c}\"",
        "let a = \"b  {c}\"",
        Token,
        "b ",
        "b  ",
    );
    differs("let a = \"b\"", "let a = 'b'", Token, "\"b\"", "'b'");
    differs("let a = b + c", "let a = b - c", Token, "+", "-");
    differs("let a = 1", "pub let a = 1", Token, "", "pub");
    differs("let a = b(c)", "let a = b(c, d)", Token, ")", ",");
    differs("type T { a?: int }", "type T { a: int }", Token, "?", ":");
    differs(
        "let a = <style> b </style>",
        "let a = <style> b</style>",
        Token,
        " b ",
        " b",
    );
}

#[test]
fn commas_that_must_be_there() {
    use DifferenceKind::Token;
    // The grammar has none after the last of these, so none may come or go;
    // where one is between two entries it is a token as any other.
    let shape = "PROGRAM[ITEM[LET_DECL[LET_KW LOWER EQ POSTFIX[LOWER CALL_ARGS[L_PAREN ARG[LOWER] \
                 COMMA ARG[LOWER] R_PAREN]]]] EOF]";
    let two = common::root("let a = b(c, d)", shape);
    let none = common::root("let a = b(c d)", &shape.replace("COMMA ", ""));
    let found = same(&two, &none).expect_err("a difference");
    assert_eq!((found.kind, found.first.start()), (Token, 11));
    let table = "PROGRAM[ITEM[TABLE_DECL[TABLE_KW UPPER L_BRACE INDEX_DECL[INDEX_KW L_PAREN LOWER \
                 COMMA R_PAREN] R_BRACE]] EOF]";
    let comma = common::root("table T { index(a,) }", table);
    let none = common::root("table T { index(a) }", &table.replace("COMMA ", ""));
    assert_eq!(same(&comma, &none).expect_err("a difference").kind, Token);
    let names = "PROGRAM[LET_STMT[LET_KW BINDING[L_BRACK LOWER COMMA R_BRACK] EQ LOWER] EOF]";
    let comma = common::root("let [a,] = b", names);
    let none = common::root("let [a] = b", &names.replace("COMMA ", ""));
    assert_eq!(same(&comma, &none).expect_err("a difference").kind, Token);
}

#[test]
fn separators() {
    use DifferenceKind::Separator;
    let shape = "PROGRAM[ITEM[TYPE_DECL[TYPE_KW UPPER RECORD_BODY[L_BRACE FIELD[LOWER COLON LOWER] \
                 COMMA FIELD[LOWER COLON LOWER] R_BRACE]]] EOF]";
    let two = common::root("type T { a: b, c: d }", shape);
    let line = common::root("type T { a: b\nc: d }", &shape.replace("COMMA", "NEWLINE"));
    let none = common::root("type T { a: b c: d }", &shape.replace("COMMA ", ""));
    assert_eq!(same(&two, &line), Ok(()));
    for separated in [&two, &line] {
        let found = same(separated, &none).expect_err("a difference");
        assert_eq!((found.kind, found.second.start()), (Separator, 13));
        assert_eq!(
            same(&none, separated).expect_err("a difference").kind,
            Separator
        );
    }
}

#[test]
fn nodes() {
    use DifferenceKind::Node;
    let left = "PROGRAM[ITEM[LET_DECL[LET_KW LOWER EQ ADDITIVE[ADDITIVE[LOWER MINUS LOWER] MINUS \
                LOWER]]] EOF]";
    let right = "PROGRAM[ITEM[LET_DECL[LET_KW LOWER EQ ADDITIVE[LOWER MINUS ADDITIVE[LOWER MINUS \
                 LOWER]]]] EOF]";
    let text = "let a = b - c - d";
    let (a, b) = (common::root(text, left), common::root(text, right));
    // One has a node where the other has the token `b`.
    assert_eq!(
        same(&a, &b).expect_err("a difference").kind,
        DifferenceKind::Token
    );
    let kinds = common::root(text, &left.replace("ADDITIVE", "TERM"));
    let found = same(&a, &kinds).expect_err("a difference");
    assert_eq!((found.kind, found.first.start()), (Node, 7));
    // Braces that hold a block, and braces that hold a record.
    for (block, record) in [
        ("let a = { b; }", "let a = { b }"),
        ("let a = {\n  b\n}", "let a = {\n  b,\n}"),
        ("let a = { ; }", "let a = {}"),
    ] {
        assert_eq!(
            same(&parse(block), &parse(record))
                .expect_err("a difference")
                .kind,
            Node
        );
    }
}

#[test]
fn comments() {
    use DifferenceKind::Comment;
    differs(
        "let a = // b\nc",
        "let a = // d\nc",
        Comment,
        "// b",
        "// d",
    );
    differs(
        "let a = // b\nc",
        "let a = //  b\nc",
        Comment,
        "// b",
        "//  b",
    );
    differs("let a = // b\nc", "let a = c", Comment, "// b", "");
    differs("let a = // b\nc", "let a = c // b", Comment, "// b", "");
    differs(
        "// a\n// b\nlet a = 1",
        "// a\nlet a = 1",
        Comment,
        "// b",
        "",
    );
    differs(
        "// a\n// b\nlet a = 1",
        "// a // b\nlet a = 1",
        Comment,
        "// a",
        "// a // b",
    );
    differs(
        "/// a\nlet a = 1",
        "/// b\nlet a = 1",
        Comment,
        "/// a",
        "/// b",
    );
    differs("let a = 1 // b", "let a = 1", Comment, "// b", "");
    // One that documents an item is a token (§2.3(2)).
    differs(
        "/// a\nlet a = 1",
        "/// a\n\nlet a = 1",
        DifferenceKind::Token,
        "/// a",
        "",
    );
}

#[test]
fn markup_text() {
    use DifferenceKind::{Space, Text, Token};
    differs(
        "let a = <p>b c</p>",
        "let a = <p>b  c</p>",
        Text,
        "b c",
        "b  c",
    );
    differs(
        "let a = <p>b\nc</p>",
        "let a = <p>bc</p>",
        Text,
        "b\nc",
        "bc",
    );
    // Blanks without a line end are text; with one they are none.
    differs(
        "let a = <p> <b/></p>",
        "let a = <p>\n<b/></p>",
        Token,
        " ",
        "",
    );
    differs(
        "let a = <pre>b\nc</pre>",
        "let a = <pre>b\n c</pre>",
        Text,
        "b\nc",
        "b\n c",
    );
    differs(
        "let a = <pre><i>{b}\nc</i></pre>",
        "let a = <pre><i>{b} c</i></pre>",
        Text,
        "\nc",
        " c",
    );
    // So does the white space in a tag or a hole, and what separates there;
    // and in the holes of a literal.
    for tag in ["pre", "textarea"] {
        for (first, second, a, b) in [
            ("{b + c}", "{b  + c}", " ", "  "),
            ("{b + c}", "{b +\nc}", " ", "\n"),
            ("{ b}", "{b}", " ", ""),
            ("{b{ c; }}", "{b{ c }}", "; ", " "),
            ("{b(c,)}", "{b(c)}", ",", ""),
            ("{b// c\n}", "{b// c \n}", "// c\n", "// c \n"),
            ("<i b/>", "<i b />", "", " "),
            ("<p><i>b</i ></p>", "<p><i>b</i></p>", " ", ""),
        ] {
            differs(
                &format!("let a = <{tag}>{first}</{tag}>"),
                &format!("let a = <{tag}>{second}</{tag}>"),
                Space,
                a,
                b,
            );
        }
    }
    for sort in ["", "sql", "sh"] {
        for (kind, first, second, a, b) in [
            (Space, "b{c }", "b{c}", " ", ""),
            (Space, "{b(\"{c}\", d)}", "{b(\"{c}\",\nd)}", " ", "\n"),
            (Space, "{b{ c; }}", "{b{ c }}", "; ", " "),
            (Text, "{<p>b\n c</p>}", "{<p>b\nc</p>}", "b\n c", "b\nc"),
            (Space, "{<pre>b</pre> + c}", "{<pre>b</pre> +c}", " ", ""),
        ] {
            differs(
                &format!("let a = {sort}\"{first}\""),
                &format!("let a = {sort}\"{second}\""),
                kind,
                a,
                b,
            );
        }
    }
    let found = same(&parse("let a = \"{b }\""), &parse("let a = \"{b}\""));
    assert_eq!(
        found.expect_err("a difference").to_string(),
        "a run of white space differs: at byte 11 of the first text, at byte 11 of the second"
    );
    // A brace that is written in another way is another token.
    for tag in ["p", "pre"] {
        differs(
            &format!("let a = <{tag}>b \\}}</{tag}>"),
            &format!("let a = <{tag}>b }}</{tag}>"),
            Text,
            "b \\}",
            "b }",
        );
    }
    // What follows one that keeps its blanks does not.
    for first in ["<pre/>", "<pre></pre>", "<pre>{b }</pre>"] {
        passes(
            &format!("let a = <p>{first}<i>{{b }}</i></p>"),
            &format!("let a = <p>{first}<i>{{b}}</i></p>"),
        );
    }
    differs(
        "let a = <p><!-- b --></p>",
        "let a = <p><!--  b --></p>",
        Token,
        "<!-- b -->",
        "<!--  b -->",
    );
}

/// What of a tree formatting must not change, by a way of its own: the nodes
/// and the tokens, the tokens with the comments between them, and as they are
/// written the literals with holes and what is in a `pre`.
#[derive(Debug, Default, PartialEq)]
struct Facts {
    nodes: Vec<String>,
    tokens: Vec<String>,
}

impl Facts {
    fn of(root: &SyntaxNode) -> Facts {
        let text = root.full_text();
        let mut facts = Facts::default();
        // Whether each open node is a `pre`, and where the outermost literal,
        // or the content of a `pre`, began.
        let mut keeps = vec![false];
        let (mut kept, mut name) = (None, false);
        for event in root.preorder() {
            match event {
                WalkEvent::Enter { kind, .. } => {
                    facts.nodes.push(format!("{kind:?}["));
                    keeps.push(false);
                }
                WalkEvent::Leave { .. } => {
                    facts.nodes.push("]".to_owned());
                    keeps.pop();
                }
                WalkEvent::Token {
                    kind, gap, range, ..
                } => {
                    for piece in trivia_pieces(&text[gap.to_usize()], gap.start()) {
                        if matches!(piece.kind, TriviaKind::Comment | TriviaKind::DocComment) {
                            let comment =
                                text[piece.range.to_usize()].trim_end_matches([' ', '\t']);
                            facts.tokens.push(comment.to_owned());
                        }
                    }
                    let token = &text[range.to_usize()];
                    if name && matches!(token, "pre" | "textarea") {
                        *keeps.last_mut().expect("a node") = true;
                    }
                    name = kind == K::TAG_START;
                    let (depth, at) = (keeps.len(), range.to_usize());
                    let keeps = keeps.last_mut().expect("a node");
                    match (kind, kept) {
                        (K::TAG_END, None) if *keeps => kept = Some((depth, at.end)),
                        (K::STRING_START | K::SQL_START | K::SH_START, None) => {
                            kept = Some((depth, at.end));
                        }
                        (K::STRING_END | K::END_TAG_START, Some((open, from))) if open == depth => {
                            facts.tokens.push(text[from..at.start].to_owned());
                            (*keeps, kept) = (false, None);
                        }
                        _ => {}
                    }
                    let token = match kind {
                        K::NEWLINE | K::SEMICOLON | K::COMMA => continue,
                        K::TEXT if kept.is_none() => match value(token) {
                            value if value.is_empty() => continue,
                            value => value,
                        },
                        K::DOC => token.trim_end_matches([' ', '\t']).to_owned(),
                        _ => token.to_owned(),
                    };
                    facts.nodes.push(format!("{kind:?} {token}"));
                    facts.tokens.push(format!("{kind:?} {token}"));
                }
            }
        }
        facts
    }
}

/// The value of a run of text (§2.10), written out from the rule.
fn value(text: &str) -> String {
    let lines: Vec<&str> = text.split('\n').collect();
    let blanks = [' ', '\t'];
    let mut kept = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        let line = if i > 0 {
            line.trim_start_matches(blanks)
        } else {
            line
        };
        let line = if i + 1 < lines.len() {
            line.trim_end_matches(blanks)
        } else {
            line
        };
        if lines.len() == 1 || !line.is_empty() {
            kept.push(line);
        }
    }
    kept.join(" ")
}

/// Each program that is one change away from `text`: a token left out, written
/// twice, or as the next one is, and something put before it.
fn changes(root: &SyntaxNode, text: &str) -> Vec<String> {
    const BEFORE: [&str; 13] = [
        ",",
        ";",
        "\n",
        " ",
        "!",
        "-",
        "a",
        "a.",
        "a + ",
        "throw ",
        "// a\n",
        "\n/// a\n",
        "...",
    ];
    let ranges: Vec<_> = root.tokens().map(|t| t.text_range().to_usize()).collect();
    let mut changes = Vec::new();
    for (i, range) in ranges.iter().enumerate() {
        let (before, token, after) = (
            &text[..range.start],
            &text[range.clone()],
            &text[range.end..],
        );
        changes.push(format!("{before}{after}"));
        changes.push(format!("{before}{token} {token}{after}"));
        changes.push(format!("{before}{token}x{after}"));
        if let Some(next) = ranges.get(i + 1) {
            changes.push(format!("{before}{}{after}", &text[next.clone()]));
        }
        for insert in BEFORE {
            changes.push(format!("{before}{insert}{token}{after}"));
        }
    }
    changes
}

#[test]
fn every_single_change_is_found_or_is_none() {
    let (mut other, mut equal) = (0, 0);
    for text in SAMPLES {
        let root = parse(text);
        let facts = Facts::of(&root);
        for change in changes(&root, text) {
            let Ok(changed) = try_parse(&change) else {
                continue;
            };
            let found = same(&root, &changed);
            if Facts::of(&changed) == facts {
                equal += 1;
                assert_eq!(found, Ok(()), "{text}\n---\n{change}");
            } else {
                other += 1;
                assert!(found.is_err(), "not found:\n{text}\n---\n{change}");
            }
            assert_eq!(same(&changed, &root).is_err(), found.is_err());
        }
    }
    println!("{other} programs differ, {equal} do not");
    assert!(other > 5000 && equal > 1000, "{other}, {equal}");
}
