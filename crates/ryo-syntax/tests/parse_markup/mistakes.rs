//! What is wrong in markup: the one rule of each mistake, where it is
//! reported, the tree it leaves, and what is still read after it.

use crate::common::check::{assert_rules, errors};
use crate::common::shape_of;
use crate::common::texts::MARKUP_MISTAKES;
use crate::{parse, rules};

/// Asserts the errors of each text in order, each as its rule and the text
/// it covers.
#[track_caller]
fn reported(table: &[(&str, &[(&str, &str)])]) {
    for (text, expected) in table {
        let parse = parse(text);
        assert_eq!(parse.syntax().full_text(), *text, "the text is kept");
        let found = errors(&parse);
        let found: Vec<_> = found.iter().map(|(rule, at)| (*rule, &**at)).collect();
        assert_eq!(found, *expected, "{text:?}");
    }
}

/// Asserts the one error of each text, and the tree of what is left. No text
/// has a hole, so each tree is all this task's.
#[track_caller]
fn shaped(table: &[(&str, (&str, &str), &str)]) {
    for (text, error, shape) in table {
        reported(&[(text, &[*error])]);
        let found = shape_of(&parse(text).syntax());
        assert_eq!(found, format!("PROGRAM[{shape} EOF]"), "{text:?}");
    }
}

#[test]
fn each_mistake_names_its_rule_and_no_other() {
    rules(&["R-3.7-1", "R-3.7-2", "R-2.10-P8", "R-2.10-1", "G-markup"]);
    assert_rules(MARKUP_MISTAKES);
}

#[test]
fn an_end_tag_with_another_name_ends_the_element() {
    rules(&["R-3.7-2", "G-element"]);
    shaped(&[
        (
            "<div><p>a</b><i/></div>",
            ("R-3.7-2", "b"),
            "ELEMENT[TAG_START HTML_NAME TAG_END \
             ELEMENT[TAG_START HTML_NAME TAG_END TEXT END_TAG_START HTML_NAME TAG_END] \
             ELEMENT[TAG_START HTML_NAME TAG_SELF_CLOSE] END_TAG_START HTML_NAME TAG_END]",
        ),
        // Names are compared as they are written.
        (
            "<><svgIcon></svgicon>it's</>",
            ("R-3.7-2", "svgicon"),
            "FRAGMENT[FRAGMENT_START \
             ELEMENT[TAG_START HTML_NAME TAG_END END_TAG_START HTML_NAME TAG_END] TEXT \
             FRAGMENT_END]",
        ),
        (
            "<><Card></card>it's</>",
            ("R-3.7-2", "card"),
            "FRAGMENT[FRAGMENT_START \
             ELEMENT[TAG_START UPPER TAG_END END_TAG_START HTML_NAME TAG_END] TEXT \
             FRAGMENT_END]",
        ),
        // A dotted name is one name, reported whole.
        (
            "<><ui.Card></ ui.Row >it's</>",
            ("R-3.7-2", "ui.Row"),
            "FRAGMENT[FRAGMENT_START \
             ELEMENT[TAG_START TAG_NAME[LOWER DOT UPPER] TAG_END \
             END_TAG_START TAG_NAME[LOWER DOT UPPER] TAG_END] TEXT FRAGMENT_END]",
        ),
        (
            "<ui.Card></Card>",
            ("R-3.7-2", "Card"),
            "ELEMENT[TAG_START TAG_NAME[LOWER DOT UPPER] TAG_END END_TAG_START UPPER TAG_END]",
        ),
        // Not judged as a component's name: the mistake is that it differs.
        (
            "<ui.Card></ui.card>",
            ("R-3.7-2", "ui.card"),
            "ELEMENT[TAG_START TAG_NAME[LOWER DOT UPPER] TAG_END \
             END_TAG_START TAG_NAME[LOWER DOT ERROR[LOWER]] TAG_END]",
        ),
        // Raw text ends at the end tag of either element that has it.
        (
            "<script>a</style>",
            ("R-3.7-2", "style"),
            "ELEMENT[TAG_START HTML_NAME TAG_END RAW_TEXT END_TAG_START HTML_NAME TAG_END]",
        ),
        (
            "<script>a</SCRIPT>",
            ("R-3.7-2", "SCRIPT"),
            "ELEMENT[TAG_START HTML_NAME TAG_END RAW_TEXT END_TAG_START UPPER TAG_END]",
        ),
    ]);
    // Each mistake of its own is reported.
    reported(&[(
        "<div><p></b><p></i></div>",
        &[("R-3.7-2", "b"), ("R-3.7-2", "i")],
    )]);
}

#[test]
fn after_the_end_tag_of_an_outer_element_nothing_is_judged() {
    rules(&["R-3.7-2", "G-fragment"]);
    let rest = "ERROR[TAG_END TEXT]";
    shaped(&[
        (
            "<ul><li>a</ul> it's",
            ("R-3.7-2", "ul"),
            &format!(
                "ELEMENT[TAG_START HTML_NAME TAG_END ELEMENT[TAG_START HTML_NAME TAG_END TEXT \
                 END_TAG_START HTML_NAME {rest}]]"
            ),
        ),
        (
            "<ui.List><li>a</ui.List> it's",
            ("R-3.7-2", "ui.List"),
            &format!(
                "ELEMENT[TAG_START TAG_NAME[LOWER DOT UPPER] TAG_END ELEMENT[TAG_START HTML_NAME \
                 TAG_END TEXT END_TAG_START TAG_NAME[LOWER DOT UPPER] {rest}]]"
            ),
        ),
        (
            "<div><>a</div> it's",
            ("G-program", "</"),
            &format!(
                "ELEMENT[TAG_START HTML_NAME TAG_END FRAGMENT[FRAGMENT_START TEXT \
                 ERROR[END_TAG_START HTML_NAME {rest}]]]"
            ),
        ),
    ]);
    // Neither a mistake after it nor the end of the file is one more, however
    // many elements are open.
    reported(&[
        ("<a><b><c><d></a></x>{ < \" ' </br> <", &[("R-3.7-2", "a")]),
        ("<a><b><></a></x><", &[("G-program", "</")]),
        // The element itself is no outer one, nor is one that is closed.
        ("<b><b><b></b></b></b>", &[]),
        ("<div><p></p><i></p><b/></div>", &[("R-3.7-2", "p")]),
    ]);
}

#[test]
fn an_end_tag_without_a_name_or_of_a_fragment_ends_what_is_open() {
    rules(&["G-element", "G-fragment"]);
    shaped(&[
        (
            "<div><p>a</>it's</div>",
            ("G-program", "</>"),
            "ELEMENT[TAG_START HTML_NAME TAG_END \
             ELEMENT[TAG_START HTML_NAME TAG_END TEXT ERROR[FRAGMENT_END]] TEXT \
             END_TAG_START HTML_NAME TAG_END]",
        ),
        (
            "<div><p>a</ >it's</div>",
            ("G-program", ">"),
            "ELEMENT[TAG_START HTML_NAME TAG_END \
             ELEMENT[TAG_START HTML_NAME TAG_END TEXT END_TAG_START TAG_END] TEXT \
             END_TAG_START HTML_NAME TAG_END]",
        ),
        (
            "<div><>a</p>it's</div>",
            ("G-program", "</"),
            "ELEMENT[TAG_START HTML_NAME TAG_END \
             FRAGMENT[FRAGMENT_START TEXT ERROR[END_TAG_START HTML_NAME TAG_END]] TEXT \
             END_TAG_START HTML_NAME TAG_END]",
        ),
        (
            "<div><>a</ui.Card>it's</div>",
            ("G-program", "</"),
            "ELEMENT[TAG_START HTML_NAME TAG_END \
             FRAGMENT[FRAGMENT_START TEXT ERROR[END_TAG_START LOWER DOT UPPER TAG_END]] TEXT \
             END_TAG_START HTML_NAME TAG_END]",
        ),
        // With a `/>` the tag ends the fragment too.
        (
            "<div><>a</p/>it's</div>",
            ("G-program", "</"),
            "ELEMENT[TAG_START HTML_NAME TAG_END \
             FRAGMENT[FRAGMENT_START TEXT ERROR[END_TAG_START HTML_NAME TAG_SELF_CLOSE]] TEXT \
             END_TAG_START HTML_NAME TAG_END]",
        ),
        (
            "<div><>a</ >it's</div>",
            ("G-program", "</"),
            "ELEMENT[TAG_START HTML_NAME TAG_END \
             FRAGMENT[FRAGMENT_START TEXT ERROR[END_TAG_START TAG_END]] TEXT \
             END_TAG_START HTML_NAME TAG_END]",
        ),
    ]);
}

#[test]
fn an_end_tag_holds_a_name_and_nothing_else() {
    rules(&["G-element"]);
    shaped(&[
        (
            "<div><p>a</p b>it's</div>",
            ("G-program", "b"),
            "ELEMENT[TAG_START HTML_NAME TAG_END \
             ELEMENT[TAG_START HTML_NAME TAG_END TEXT END_TAG_START HTML_NAME ERROR[ATTR_NAME] \
             TAG_END] TEXT END_TAG_START HTML_NAME TAG_END]",
        ),
        (
            "<div><p>a</p/>it's</div>",
            ("G-program", "/>"),
            "ELEMENT[TAG_START HTML_NAME TAG_END \
             ELEMENT[TAG_START HTML_NAME TAG_END TEXT END_TAG_START HTML_NAME \
             ERROR[TAG_SELF_CLOSE]] TEXT END_TAG_START HTML_NAME TAG_END]",
        ),
        (
            "<p>a</p",
            ("G-program", ""),
            "ELEMENT[TAG_START HTML_NAME TAG_END TEXT END_TAG_START HTML_NAME]",
        ),
    ]);
}

#[test]
fn the_end_tag_of_a_void_element_closes_nothing() {
    rules(&["R-2.10-P8", "G-child"]);
    let br = "ELEMENT[TAG_START HTML_NAME TAG_END]";
    shaped(&[
        (
            "<p>a<br></br>b</p>",
            ("R-2.10-P8", "br"),
            &format!(
                "ELEMENT[TAG_START HTML_NAME TAG_END TEXT {br} \
                 ERROR[END_TAG_START HTML_NAME TAG_END] TEXT END_TAG_START HTML_NAME TAG_END]"
            ),
        ),
        // First and last among the children, in a fragment, in any case.
        (
            "<></bR></>",
            ("R-2.10-P8", "bR"),
            "FRAGMENT[FRAGMENT_START ERROR[END_TAG_START HTML_NAME TAG_END] FRAGMENT_END]",
        ),
        (
            "<p></ hr a></p>",
            ("R-2.10-P8", "hr"),
            "ELEMENT[TAG_START HTML_NAME TAG_END ERROR[END_TAG_START HTML_NAME ERROR[ATTR_NAME] \
             TAG_END] END_TAG_START HTML_NAME TAG_END]",
        ),
        // It is the only mistake, also where the file ends after it.
        (
            "<p>a</br>",
            ("R-2.10-P8", "br"),
            "ELEMENT[TAG_START HTML_NAME TAG_END TEXT ERROR[END_TAG_START HTML_NAME TAG_END]]",
        ),
        // With a `/>` it is an end tag to the lexer: the element is closed.
        (
            "<div><p>a</br/>it's</div>",
            ("R-2.10-P8", "br"),
            "ELEMENT[TAG_START HTML_NAME TAG_END ELEMENT[TAG_START HTML_NAME TAG_END TEXT \
             ERROR[END_TAG_START HTML_NAME TAG_SELF_CLOSE]] TEXT END_TAG_START HTML_NAME TAG_END]",
        ),
        (
            "<div><>a</br/>it's</div>",
            ("R-2.10-P8", "br"),
            "ELEMENT[TAG_START HTML_NAME TAG_END FRAGMENT[FRAGMENT_START TEXT \
             ERROR[END_TAG_START HTML_NAME TAG_SELF_CLOSE]] TEXT END_TAG_START HTML_NAME TAG_END]",
        ),
    ]);
    // Each is a mistake of its own, on a page of several lines.
    reported(&[
        (
            "<div>\n  <input></input>\n  <p>it's</p>\n  <img></img>\n</div>",
            &[("R-2.10-P8", "input"), ("R-2.10-P8", "img")],
        ),
        // It is not the end tag of the element around it, nor compared.
        ("<b><i></br></i></br></b>", &[("R-2.10-P8", "br"); 2]),
        // The start tag of a void element is none, so this one has a name
        // that differs.
        ("<><b><br></b><i></b>it's</>", &[("R-3.7-2", "b")]),
        // A component is no void element, whatever its name.
        ("<><Br>it's</Br>it's</>", &[]),
        ("<><br.Hr>it's</br.Hr>it's</>", &[]),
        ("<><p>it's</Br>it's</>", &[("R-3.7-2", "Br")]),
        ("<><p>it's</br.Hr>it's</>", &[("R-3.7-2", "br.Hr")]),
    ]);
}

#[test]
fn an_element_that_is_open_at_the_end_of_the_file_is_reported_once() {
    rules(&["R-3.7-1", "G-fragment", "R-2.10-T1-3"]);
    shaped(&[
        (
            "<a><b><c>it's",
            ("R-3.7-1", ""),
            "ELEMENT[TAG_START HTML_NAME TAG_END ELEMENT[TAG_START HTML_NAME TAG_END \
             ELEMENT[TAG_START HTML_NAME TAG_END TEXT]]]",
        ),
        (
            "<a><>",
            ("G-program", ""),
            "ELEMENT[TAG_START HTML_NAME TAG_END FRAGMENT[FRAGMENT_START]]",
        ),
        (
            "<><script>a</p>",
            ("R-3.7-1", ""),
            "FRAGMENT[FRAGMENT_START ELEMENT[TAG_START HTML_NAME TAG_END RAW_TEXT]]",
        ),
        (
            "<a><b></b>",
            ("R-3.7-1", ""),
            "ELEMENT[TAG_START HTML_NAME TAG_END \
             ELEMENT[TAG_START HTML_NAME TAG_END END_TAG_START HTML_NAME TAG_END]]",
        ),
        // The comment took the end tags.
        (
            "<a><b><!-- c</b></a>",
            ("R-2.10-T1-3", "<!--"),
            "ELEMENT[TAG_START HTML_NAME TAG_END ELEMENT[TAG_START HTML_NAME TAG_END COMMENT]]",
        ),
    ]);
    // The message names the innermost one, and the line of its start tag.
    let parse = parse("<a>\n  <Card\n  b>\n    <i></i>\n");
    let messages: Vec<_> = parse.diagnostics.iter().map(|d| d.message()).collect();
    assert_eq!(messages.len(), 1);
    for part in ["`<Card>`", "line 2:", "`</Card>`"] {
        assert!(messages[0].contains(part), "{messages:?}");
    }
}

#[test]
fn a_dotted_name_ends_in_a_components_name() {
    rules(&["R-2.10-1", "G-tag_name"]);
    shaped(&[
        (
            "<ui.card a/>",
            ("R-2.10-1", "card"),
            "ELEMENT[TAG_START TAG_NAME[LOWER DOT ERROR[LOWER]] ATTR_NAME TAG_SELF_CLOSE]",
        ),
        // Reported once, in the start tag.
        (
            "<><a.b.c>it's</a.b.c>it's</>",
            ("R-2.10-1", "c"),
            "FRAGMENT[FRAGMENT_START ELEMENT[TAG_START TAG_NAME[LOWER DOT LOWER DOT \
             ERROR[LOWER]] TAG_END TEXT END_TAG_START TAG_NAME[LOWER DOT LOWER DOT \
             ERROR[LOWER]] TAG_END] TEXT FRAGMENT_END]",
        ),
        // One mistake, whatever stands before the last dot.
        (
            "<Ui.if.card/>",
            ("R-2.10-1", "card"),
            "ELEMENT[TAG_START TAG_NAME[ERROR[UPPER] DOT ERROR[IF_KW] DOT ERROR[LOWER]] \
             TAG_SELF_CLOSE]",
        ),
        (
            "<ui.if/>",
            ("R-2.10-1", "if"),
            "ELEMENT[TAG_START TAG_NAME[LOWER DOT ERROR[IF_KW]] TAG_SELF_CLOSE]",
        ),
        // The last part is missing.
        (
            "<ui./>",
            ("R-2.10-1", "/>"),
            "ELEMENT[TAG_START TAG_NAME[LOWER DOT] TAG_SELF_CLOSE]",
        ),
        (
            "<ui. card/>",
            ("R-2.10-1", "card"),
            "ELEMENT[TAG_START TAG_NAME[LOWER DOT] ATTR_NAME TAG_SELF_CLOSE]",
        ),
        (
            "<ui.Card.>it's</ui.Card.>",
            ("R-2.10-1", ">"),
            "ELEMENT[TAG_START TAG_NAME[LOWER DOT ERROR[UPPER] DOT] TAG_END TEXT \
             END_TAG_START TAG_NAME[LOWER DOT ERROR[UPPER] DOT] TAG_END]",
        ),
    ]);
}

#[test]
fn what_stands_before_a_dot_is_a_small_name() {
    rules(&["R-2.4-3", "R-2.5-1", "G-tag_name"]);
    shaped(&[
        (
            "<Ui.Card></Ui.Card>",
            ("R-2.4-3", "Ui"),
            "ELEMENT[TAG_START TAG_NAME[ERROR[UPPER] DOT UPPER] TAG_END \
             END_TAG_START TAG_NAME[ERROR[UPPER] DOT UPPER] TAG_END]",
        ),
        (
            "<if.Card/>",
            ("R-2.5-1", "if"),
            "ELEMENT[TAG_START TAG_NAME[ERROR[IF_KW] DOT UPPER] TAG_SELF_CLOSE]",
        ),
        // After a dot a reserved word breaks the grammar alone.
        (
            "<a.if.Card/>",
            ("G-program", "if"),
            "ELEMENT[TAG_START TAG_NAME[LOWER DOT ERROR[IF_KW] DOT UPPER] TAG_SELF_CLOSE]",
        ),
    ]);
}

#[test]
fn what_is_wrong_in_a_start_tag_ends_before_the_next_attribute() {
    rules(&["G-attribute", "G-element"]);
    shaped(&[
        // No value.
        (
            "<p a=/>",
            ("G-program", "/>"),
            "ELEMENT[TAG_START HTML_NAME ATTRIBUTE[ATTR_NAME EQ] TAG_SELF_CLOSE]",
        ),
        (
            "<p a= b=\"c\">it's</p>",
            ("G-program", "b"),
            "ELEMENT[TAG_START HTML_NAME ATTRIBUTE[ATTR_NAME EQ] ATTRIBUTE[ATTR_NAME EQ STRING] \
             TAG_END TEXT END_TAG_START HTML_NAME TAG_END]",
        ),
        (
            "<p a==\"b\"/>",
            ("G-program", "="),
            "ELEMENT[TAG_START HTML_NAME ATTRIBUTE[ATTR_NAME EQ] ERROR[EQ STRING] \
             TAG_SELF_CLOSE]",
        ),
        // A value without its quotes is one, not the next attribute.
        (
            "<p a=b c>it's</p>",
            ("G-program", "b"),
            "ELEMENT[TAG_START HTML_NAME ATTRIBUTE[ATTR_NAME EQ ERROR[ATTR_NAME]] ATTR_NAME \
             TAG_END TEXT END_TAG_START HTML_NAME TAG_END]",
        ),
        // A value without its name.
        (
            "<p =\"a\" b/>",
            ("G-program", "="),
            "ELEMENT[TAG_START HTML_NAME ERROR[EQ STRING] ATTR_NAME TAG_SELF_CLOSE]",
        ),
        (
            "<p a 'b'>it's</p>",
            ("G-program", "'b'"),
            "ELEMENT[TAG_START HTML_NAME ATTR_NAME ERROR[RAW_STRING] TAG_END TEXT \
             END_TAG_START HTML_NAME TAG_END]",
        ),
        // A hole is a value too, and stands for no attributes.
        (
            "<p {a} b/>",
            ("G-program", "{"),
            "ELEMENT[TAG_START HTML_NAME ERROR[L_BRACE LOWER R_BRACE] ATTR_NAME TAG_SELF_CLOSE]",
        ),
        // The file ends in the tag.
        (
            "<a><p b",
            ("G-program", ""),
            "ELEMENT[TAG_START HTML_NAME TAG_END ELEMENT[TAG_START HTML_NAME ATTR_NAME]]",
        ),
        (
            "<p a=",
            ("G-program", ""),
            "ELEMENT[TAG_START HTML_NAME ATTRIBUTE[ATTR_NAME EQ]]",
        ),
    ]);
    // Two mistakes.
    reported(&[("<p a= b=c/>", &[("G-program", "b"), ("G-program", "c")])]);
}

#[test]
fn what_the_lexer_rejected_is_not_reported_again() {
    rules(&[
        "R-2.2-T1-3",
        "R-2.10-1",
        "R-2.10-2",
        "R-2.10-T1-7",
        "R-2.7-P1",
    ]);
    reported(&[
        // The names are the same: what the lexer rejects after one is none.
        ("<p 1a=\"b\">c</p>", &[("R-2.2-T1-3", "1a")]),
        ("<p ^>c</p>", &[("R-2.2-T1-3", "^")]),
        ("<p>c</p ^>", &[("R-2.2-T1-3", "^")]),
        ("<p>c</^>", &[("R-2.2-T1-3", "^")]),
        ("<p a=^/>", &[("R-2.2-T1-3", "^")]),
        ("<p a=\"b\"c/>", &[("R-2.10-2", "c")]),
        // A name that is none is no other name either.
        ("<p>c</my_p>", &[("R-2.10-1", "my_p")]),
        ("<my_p>c</p>", &[("R-2.10-1", "my_p"), ("R-3.7-2", "p")]),
        ("<p>a < b</p>", &[("R-2.10-T1-7", "<")]),
        // The string took the rest of the file, and the end of the tag.
        ("<div><p a=\"b>c</p></div>", &[("R-2.7-P1", "\"")]),
    ]);
}

/// A name in an end tag is wrong for one reason: if the lexer rejects any
/// part of it, it is not reported too that the name is another's, or that
/// `</>` belongs there.
#[test]
fn a_name_that_the_lexer_rejected_in_an_end_tag_is_one_mistake() {
    rules(&["R-3.7-2", "R-2.10-1", "R-2.2-T1-3", "G-fragment"]);
    for (name, error) in [
        ("b_c", ("R-2.10-1", "b_c")),
        ("1b", ("R-2.2-T1-3", "1b")),
        ("^", ("R-2.2-T1-3", "^")),
        (" ^ ", ("R-2.2-T1-3", "^")),
        ("/ ", ("R-2.2-T1-3", "/")),
        // The part before the first dot, one between two, and the last.
        ("aB.C", ("R-2.10-1", "aB")),
        ("a.bC.D", ("R-2.10-1", "bC")),
        ("a.B_c", ("R-2.10-1", "B_c")),
        // After the last dot stands no token that the grammar sees.
        ("a.1b", ("R-2.2-T1-3", "1b")),
        ("a.^", ("R-2.2-T1-3", "^")),
    ] {
        for start in ["p", "ui.Card", ""] {
            let text = format!("<div><{start}>it's</{name}>it's {{a}}</div>");
            reported(&[(&text, &[error])]);
        }
    }
    // What is wrong after such a name is one more mistake, as after any other.
    let name = ("R-2.10-1", "b_c");
    for start in ["p", "ui.Card", ""] {
        for (rest, error) in [
            (" d>it's", ("G-program", "d")),
            (" d='e' {f}/>it's", ("G-program", "d")),
            ("/>it's", ("G-program", "/>")),
            ("^>it's", ("R-2.2-T1-3", "^")),
        ] {
            let text = format!("<div><{start}>it's</b_c{rest}</div>");
            reported(&[(&text, &[name, error])]);
        }
        let text = format!("<{start}>it's</b_c");
        reported(&[(&text, &[name, ("G-program", "")])]);
        // Where no name stands, the rejected text is the one mistake.
        let text = format!("<div><{start}>it's</^ d>it's</div>");
        reported(&[(&text, &[("R-2.2-T1-3", "^")])]);
        // After the end tag of an outer element nothing is judged.
        let text = format!("<b_c><{start}>it's</b_c d>it's");
        reported(&[(&text, &[name, name])]);
    }
    // What is rejected after a name is no part of it. White space ends a name,
    // also after a dot.
    reported(&[
        ("<p>a</b. ^>", &[("R-3.7-2", "b."), ("R-2.2-T1-3", "^")]),
        ("<>a</b.\n^>", &[("G-program", "</"), ("R-2.2-T1-3", "^")]),
        ("<p>a</b^>", &[("R-3.7-2", "b"), ("R-2.2-T1-3", "^")]),
        ("<>a</b^>", &[("G-program", "</"), ("R-2.2-T1-3", "^")]),
        (
            "<>a</ui.Card ^>",
            &[("G-program", "</"), ("R-2.2-T1-3", "^")],
        ),
    ]);
}

#[test]
fn a_message_repeats_no_more_than_the_start_of_a_name() {
    rules(&["R-3.7-2"]);
    let long = format!("a{}", "é".repeat(3)) + &"b".repeat(100_000);
    for text in [
        format!("<p></{long}>"),
        format!("<{long}></p>"),
        format!("<{long}></>"),
        format!("<{long}></ >"),
        format!("<{long}>"),
        format!("<{}>", long.replace('é', "x")),
        format!("<{}></>", long.replace('é', "x")),
        format!("<p></{}>", long.replace('é', "-")),
    ] {
        let parse = parse(&text);
        assert!(!parse.diagnostics.is_empty());
        for d in &parse.diagnostics {
            assert!(d.message().len() < 400, "{}", d.message().len());
        }
    }
}

#[test]
fn what_is_no_markup_is_left_where_it_stands() {
    rules(&["G-markup"]);
    let found = shape_of(&parse("a").syntax());
    assert_eq!(found, "PROGRAM[ERROR[LOWER] EOF]");
    reported(&[
        ("a", &[("G-program", "a")]),
        ("", &[("G-program", "")]),
        ("{a}", &[("G-program", "{")]),
    ]);
}
