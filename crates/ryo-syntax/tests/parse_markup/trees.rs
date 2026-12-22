//! The trees of well-formed markup.

use crate::common::check::assert_trees;
use crate::{MARKUP, rules};

/// Asserts the tree of each text, as what `markup` builds.
fn check(table: &[(&str, &str)]) {
    let table: Vec<_> = table.iter().map(|(t, s)| (MARKUP, *t, *s)).collect();
    assert_trees(&table);
}

#[test]
fn markup_is_an_element_or_a_fragment() {
    rules(&["G-markup", "G-fragment", "R-3.9-6", "R-2.10-P1"]);
    check(&[
        ("<p/>", "ELEMENT[TAG_START HTML_NAME TAG_SELF_CLOSE]"),
        ("<></>", "FRAGMENT[FRAGMENT_START FRAGMENT_END]"),
        ("<>it's</>", "FRAGMENT[FRAGMENT_START TEXT FRAGMENT_END]"),
        (
            "<><i/>a<b/></>",
            "FRAGMENT[FRAGMENT_START ELEMENT[TAG_START HTML_NAME TAG_SELF_CLOSE] TEXT \
             ELEMENT[TAG_START HTML_NAME TAG_SELF_CLOSE] FRAGMENT_END]",
        ),
        (
            "<><></><>{a}</></>",
            "FRAGMENT[FRAGMENT_START FRAGMENT[FRAGMENT_START FRAGMENT_END] \
             FRAGMENT[FRAGMENT_START HOLE[L_BRACE LOWER R_BRACE] FRAGMENT_END] FRAGMENT_END]",
        ),
    ]);
}

#[test]
fn an_element_has_content_and_an_end_tag_or_closes_itself() {
    rules(&["G-element", "R-3.7-1", "R-3.7-2", "R-2.10-T1-2"]);
    check(&[
        (
            "<p></p>",
            "ELEMENT[TAG_START HTML_NAME TAG_END END_TAG_START HTML_NAME TAG_END]",
        ),
        (
            "<p>a</p>",
            "ELEMENT[TAG_START HTML_NAME TAG_END TEXT END_TAG_START HTML_NAME TAG_END]",
        ),
        ("<p />", "ELEMENT[TAG_START HTML_NAME TAG_SELF_CLOSE]"),
        // White space in the tags, and capitals written alike.
        (
            "<p\n>a</ p\n>",
            "ELEMENT[TAG_START HTML_NAME TAG_END TEXT END_TAG_START HTML_NAME TAG_END]",
        ),
        (
            "<svgIcon>a</svgIcon>",
            "ELEMENT[TAG_START HTML_NAME TAG_END TEXT END_TAG_START HTML_NAME TAG_END]",
        ),
        // The name of the element around it, again.
        (
            "<b><b>a</b>c</b>",
            "ELEMENT[TAG_START HTML_NAME TAG_END \
             ELEMENT[TAG_START HTML_NAME TAG_END TEXT END_TAG_START HTML_NAME TAG_END] \
             TEXT END_TAG_START HTML_NAME TAG_END]",
        ),
    ]);
}

#[test]
fn the_first_letter_of_the_last_part_of_a_name_tells_a_component() {
    rules(&["G-tag_name", "R-2.10-1", "G-HTML_NAME", "R-2.4-3"]);
    check(&[
        ("<h1/>", "ELEMENT[TAG_START HTML_NAME TAG_SELF_CLOSE]"),
        ("<my-card/>", "ELEMENT[TAG_START HTML_NAME TAG_SELF_CLOSE]"),
        // An element's name is no word of the language.
        ("<if/>", "ELEMENT[TAG_START HTML_NAME TAG_SELF_CLOSE]"),
        ("<B/>", "ELEMENT[TAG_START UPPER TAG_SELF_CLOSE]"),
        (
            "<Card>a</Card>",
            "ELEMENT[TAG_START UPPER TAG_END TEXT END_TAG_START UPPER TAG_END]",
        ),
        (
            "<ui.Card/>",
            "ELEMENT[TAG_START TAG_NAME[LOWER DOT UPPER] TAG_SELF_CLOSE]",
        ),
        (
            "<shop.ui.Card2 a>b</ shop.ui.Card2 >",
            "ELEMENT[TAG_START TAG_NAME[LOWER DOT LOWER DOT UPPER] ATTR_NAME TAG_END TEXT \
             END_TAG_START TAG_NAME[LOWER DOT LOWER DOT UPPER] TAG_END]",
        ),
    ]);
}

#[test]
fn an_attribute_is_a_name_alone_or_with_a_value_of_one_of_three_forms() {
    rules(&["G-attribute", "G-ATTR_NAME", "R-2.10-2", "R-2.10-3"]);
    check(&[
        (
            "<input disabled>",
            "ELEMENT[TAG_START HTML_NAME ATTR_NAME TAG_END]",
        ),
        (
            "<a href=\"/home\" class=\"link\">Home</a>",
            "ELEMENT[TAG_START HTML_NAME ATTRIBUTE[ATTR_NAME EQ STRING] \
             ATTRIBUTE[ATTR_NAME EQ STRING] TAG_END TEXT END_TAG_START HTML_NAME TAG_END]",
        ),
        (
            "<p a='it is \"{b}\"' b=\"it's \\{c\\} > \\\"d\\\"\"/>",
            "ELEMENT[TAG_START HTML_NAME ATTRIBUTE[ATTR_NAME EQ RAW_STRING] \
             ATTRIBUTE[ATTR_NAME EQ STRING] TAG_SELF_CLOSE]",
        ),
        (
            "<p a=\"b {c}!\" b={d}/>",
            "ELEMENT[TAG_START HTML_NAME ATTRIBUTE[ATTR_NAME EQ TEMPLATE[STRING_START \
             STRING_PART TEMPLATE_HOLE[L_BRACE LOWER R_BRACE] STRING_PART STRING_END]] \
             ATTRIBUTE[ATTR_NAME EQ HOLE[L_BRACE LOWER R_BRACE]] TAG_SELF_CLOSE]",
        ),
        // Every character of a name, and white space of every kind around
        // the parts of a tag.
        (
            "<p @click.once = \"a\"\n\t:b-c_d  _e\n  data-x1\n= {f}\n/>",
            "ELEMENT[TAG_START HTML_NAME ATTRIBUTE[ATTR_NAME EQ STRING] ATTR_NAME ATTR_NAME \
             ATTRIBUTE[ATTR_NAME EQ HOLE[L_BRACE LOWER R_BRACE]] TAG_SELF_CLOSE]",
        ),
        // Words of the language, and a component's attributes.
        (
            "<ui.Field for=\"a\" type='b' Name if>c</ui.Field>",
            "ELEMENT[TAG_START TAG_NAME[LOWER DOT UPPER] ATTRIBUTE[ATTR_NAME EQ STRING] \
             ATTRIBUTE[ATTR_NAME EQ RAW_STRING] ATTR_NAME ATTR_NAME TAG_END TEXT \
             END_TAG_START TAG_NAME[LOWER DOT UPPER] TAG_END]",
        ),
        (
            "<p a=\"\n  b\n\">c</p>",
            "ELEMENT[TAG_START HTML_NAME ATTRIBUTE[ATTR_NAME EQ STRING] TAG_END TEXT \
             END_TAG_START HTML_NAME TAG_END]",
        ),
    ]);
}

#[test]
fn a_hole_holds_an_expression_or_a_for() {
    rules(&["G-hole", "R-3.9-1h", "R-2.10-T1-4"]);
    check(&[
        (
            "<p>{a + 1}</p>",
            "ELEMENT[TAG_START HTML_NAME TAG_END HOLE[L_BRACE ADDITIVE[LOWER PLUS INT] R_BRACE] \
             END_TAG_START HTML_NAME TAG_END]",
        ),
        (
            "<p>User {a} {b}.</p>",
            "ELEMENT[TAG_START HTML_NAME TAG_END TEXT HOLE[L_BRACE LOWER R_BRACE] TEXT \
             HOLE[L_BRACE LOWER R_BRACE] TEXT END_TAG_START HTML_NAME TAG_END]",
        ),
        // The first brace is the hole's, the second a record's.
        (
            "<p style={{ a: 1 }}/>",
            "ELEMENT[TAG_START HTML_NAME ATTRIBUTE[ATTR_NAME EQ HOLE[L_BRACE \
             RECORD_LIT[L_BRACE REC_ENTRY[LOWER COLON INT] R_BRACE] R_BRACE]] TAG_SELF_CLOSE]",
        ),
        // A quote in the text of the element and of the hole.
        (
            "<p>it's {\"a > b\"} isn't</p>",
            "ELEMENT[TAG_START HTML_NAME TAG_END TEXT HOLE[L_BRACE STRING R_BRACE] TEXT \
             END_TAG_START HTML_NAME TAG_END]",
        ),
        (
            "<p>{for a in b { <i>it's</i> }} it's</p>",
            "ELEMENT[TAG_START HTML_NAME TAG_END HOLE[L_BRACE FOR_STMT[FOR_KW LOWER IN_KW \
             HEAD_EXPR[LOWER] BLOCK[L_BRACE ELEMENT[TAG_START HTML_NAME TAG_END TEXT \
             END_TAG_START HTML_NAME TAG_END] R_BRACE]] R_BRACE] TEXT \
             END_TAG_START HTML_NAME TAG_END]",
        ),
        (
            "<ul>{for a in b {\n  <li>{a}</li>\n}}</ul>",
            "ELEMENT[TAG_START HTML_NAME TAG_END HOLE[L_BRACE FOR_STMT[FOR_KW LOWER IN_KW \
             HEAD_EXPR[LOWER] BLOCK[L_BRACE ELEMENT[TAG_START HTML_NAME TAG_END \
             HOLE[L_BRACE LOWER R_BRACE] END_TAG_START HTML_NAME TAG_END] NEWLINE R_BRACE]] \
             R_BRACE] END_TAG_START HTML_NAME TAG_END]",
        ),
    ]);
}

#[test]
fn branches_in_content_are_expressions() {
    rules(&["G-hole", "G-child"]);
    check(&[
        (
            "<div>{if a { <i>it's</i> }}</div>",
            "ELEMENT[TAG_START HTML_NAME TAG_END HOLE[L_BRACE IF_EXPR[IF_KW HEAD_EXPR[LOWER] \
             BLOCK[L_BRACE ELEMENT[TAG_START HTML_NAME TAG_END TEXT END_TAG_START HTML_NAME \
             TAG_END] R_BRACE]] R_BRACE] END_TAG_START HTML_NAME TAG_END]",
        ),
        (
            "<div>{if a { <i/> } else { <b/> }} it's</div>",
            "ELEMENT[TAG_START HTML_NAME TAG_END HOLE[L_BRACE IF_EXPR[IF_KW HEAD_EXPR[LOWER] \
             BLOCK[L_BRACE ELEMENT[TAG_START HTML_NAME TAG_SELF_CLOSE] R_BRACE] ELSE_KW \
             BLOCK[L_BRACE ELEMENT[TAG_START HTML_NAME TAG_SELF_CLOSE] R_BRACE]] R_BRACE] TEXT \
             END_TAG_START HTML_NAME TAG_END]",
        ),
        (
            "<div>{match a { .b => <i/>, _ => <b/> }} it's</div>",
            "ELEMENT[TAG_START HTML_NAME TAG_END HOLE[L_BRACE MATCH_EXPR[MATCH_KW \
             HEAD_EXPR[LOWER] L_BRACE ARM[PATTERN[ALT[DOT LOWER]] FAT_ARROW \
             ELEMENT[TAG_START HTML_NAME TAG_SELF_CLOSE]] COMMA ARM[PATTERN[UNDERSCORE] \
             FAT_ARROW ELEMENT[TAG_START HTML_NAME TAG_SELF_CLOSE]] R_BRACE] R_BRACE] TEXT \
             END_TAG_START HTML_NAME TAG_END]",
        ),
    ]);
}

#[test]
fn a_child_is_text_a_hole_markup_or_a_comment() {
    rules(&[
        "G-child",
        "G-content",
        "R-2.10-T1-1",
        "R-2.10-T1-3",
        "R-2.10-T1-5",
        "R-2.10-T1-6",
        "R-2.10-T1-8",
    ]);
    check(&[
        (
            "<p>a<!-- <b> {c} it's -->{d}<b/><>e</>f</p>",
            "ELEMENT[TAG_START HTML_NAME TAG_END TEXT COMMENT HOLE[L_BRACE LOWER R_BRACE] \
             ELEMENT[TAG_START HTML_NAME TAG_SELF_CLOSE] FRAGMENT[FRAGMENT_START TEXT \
             FRAGMENT_END] TEXT END_TAG_START HTML_NAME TAG_END]",
        ),
        // Between two children of any kind there may be no text.
        (
            "<p>{a}{b}<!----><!--c--><i/><b/></p>",
            "ELEMENT[TAG_START HTML_NAME TAG_END HOLE[L_BRACE LOWER R_BRACE] \
             HOLE[L_BRACE LOWER R_BRACE] COMMENT COMMENT ELEMENT[TAG_START HTML_NAME \
             TAG_SELF_CLOSE] ELEMENT[TAG_START HTML_NAME TAG_SELF_CLOSE] \
             END_TAG_START HTML_NAME TAG_END]",
        ),
        // One run of text, whatever is in it: words of the language, quotes,
        // braces, comments of code, other scripts.
        (
            "<p>if it's \"so\" // return } \\{a} &amp; 'x > y' 世界 👋</p>",
            "ELEMENT[TAG_START HTML_NAME TAG_END TEXT END_TAG_START HTML_NAME TAG_END]",
        ),
        (
            "<ul>\n  <li>one</li>\n  <li>two</li>\n</ul>",
            "ELEMENT[TAG_START HTML_NAME TAG_END TEXT \
             ELEMENT[TAG_START HTML_NAME TAG_END TEXT END_TAG_START HTML_NAME TAG_END] TEXT \
             ELEMENT[TAG_START HTML_NAME TAG_END TEXT END_TAG_START HTML_NAME TAG_END] TEXT \
             END_TAG_START HTML_NAME TAG_END]",
        ),
    ]);
}

#[test]
fn a_void_element_is_its_start_tag_in_either_form() {
    rules(&["R-3.7-1", "R-2.10-P8"]);
    let names = [
        "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source",
        "track", "wbr",
    ];
    for name in names {
        // The text after it is the parent's.
        for (tag, end) in [
            (format!("<{name}>"), "TAG_END"),
            (format!("<{name} />"), "TAG_SELF_CLOSE"),
        ] {
            let one = format!("ELEMENT[TAG_START HTML_NAME {end}]");
            check(&[
                (&tag, &one),
                (
                    &format!("<p>{tag}it's</p>"),
                    &format!(
                        "ELEMENT[TAG_START HTML_NAME TAG_END {one} TEXT END_TAG_START HTML_NAME \
                         TAG_END]"
                    ),
                ),
            ]);
        }
    }
    check(&[
        (
            "<img src=\"a.png\" alt={b}>",
            "ELEMENT[TAG_START HTML_NAME ATTRIBUTE[ATTR_NAME EQ STRING] ATTRIBUTE[ATTR_NAME EQ \
             HOLE[L_BRACE LOWER R_BRACE]] TAG_END]",
        ),
        // A component is no void element, whatever its name.
        (
            "<Br>a</Br>",
            "ELEMENT[TAG_START UPPER TAG_END TEXT END_TAG_START UPPER TAG_END]",
        ),
    ]);
}

#[test]
fn only_script_and_style_hold_raw_text() {
    rules(&["R-3.7-3", "G-content", "R-2.10-P7"]);
    let raw = "ELEMENT[TAG_START HTML_NAME TAG_END RAW_TEXT END_TAG_START HTML_NAME TAG_END]";
    check(&[
        ("<script>if (a < b) { say(\"it's\") }</script>", raw),
        ("<script>'</p>' + `<b>${c}</b>` // it's\n</script>", raw),
        ("<style>p > b { content: \"<'{\" }\n</style>", raw),
        (
            "<script></script>",
            "ELEMENT[TAG_START HTML_NAME TAG_END END_TAG_START HTML_NAME TAG_END]",
        ),
        (
            "<script src=\"a.js\" />",
            "ELEMENT[TAG_START HTML_NAME ATTRIBUTE[ATTR_NAME EQ STRING] TAG_SELF_CLOSE]",
        ),
        // The value of an attribute does not change how the content is read.
        (
            "<script type={a}>{b} it's</script>",
            "ELEMENT[TAG_START HTML_NAME ATTRIBUTE[ATTR_NAME EQ HOLE[L_BRACE LOWER R_BRACE]] \
             TAG_END RAW_TEXT END_TAG_START HTML_NAME TAG_END]",
        ),
        (
            "<div><style>a{}</style>{b}<script>\"</script>it's</div>",
            "ELEMENT[TAG_START HTML_NAME TAG_END \
             ELEMENT[TAG_START HTML_NAME TAG_END RAW_TEXT END_TAG_START HTML_NAME TAG_END] \
             HOLE[L_BRACE LOWER R_BRACE] \
             ELEMENT[TAG_START HTML_NAME TAG_END RAW_TEXT END_TAG_START HTML_NAME TAG_END] \
             TEXT END_TAG_START HTML_NAME TAG_END]",
        ),
        // Any other element, and a component of that name, has children.
        (
            "<Script>it's {a}<b/></Script>",
            "ELEMENT[TAG_START UPPER TAG_END TEXT HOLE[L_BRACE LOWER R_BRACE] \
             ELEMENT[TAG_START HTML_NAME TAG_SELF_CLOSE] END_TAG_START UPPER TAG_END]",
        ),
        (
            "<pre>\n  it's {a}\n</pre>",
            "ELEMENT[TAG_START HTML_NAME TAG_END TEXT HOLE[L_BRACE LOWER R_BRACE] TEXT \
             END_TAG_START HTML_NAME TAG_END]",
        ),
    ]);
}

#[test]
fn a_whole_page() {
    rules(&["G-markup", "G-element", "G-child"]);
    check(&[
        (
            "<html lang=\"en\">\n  <head><title>{title}</title><meta charset=\"utf-8\"></head>\n  \
             <body>\n    <nav><a href=\"/\">Home</a> <a href=\"/users\">Users</a></nav>\n    \
             <hr>\n    {children}\n    <ui.Footer year={year}>Don't panic</ui.Footer>\n  \
             </body>\n</html>",
            "ELEMENT[TAG_START HTML_NAME ATTRIBUTE[ATTR_NAME EQ STRING] TAG_END TEXT \
             ELEMENT[TAG_START HTML_NAME TAG_END \
             ELEMENT[TAG_START HTML_NAME TAG_END HOLE[L_BRACE LOWER R_BRACE] \
             END_TAG_START HTML_NAME TAG_END] \
             ELEMENT[TAG_START HTML_NAME ATTRIBUTE[ATTR_NAME EQ STRING] TAG_END] \
             END_TAG_START HTML_NAME TAG_END] TEXT \
             ELEMENT[TAG_START HTML_NAME TAG_END TEXT \
             ELEMENT[TAG_START HTML_NAME TAG_END \
             ELEMENT[TAG_START HTML_NAME ATTRIBUTE[ATTR_NAME EQ STRING] TAG_END TEXT \
             END_TAG_START HTML_NAME TAG_END] TEXT \
             ELEMENT[TAG_START HTML_NAME ATTRIBUTE[ATTR_NAME EQ STRING] TAG_END TEXT \
             END_TAG_START HTML_NAME TAG_END] \
             END_TAG_START HTML_NAME TAG_END] TEXT \
             ELEMENT[TAG_START HTML_NAME TAG_END] TEXT \
             HOLE[L_BRACE LOWER R_BRACE] TEXT \
             ELEMENT[TAG_START TAG_NAME[LOWER DOT UPPER] ATTRIBUTE[ATTR_NAME EQ \
             HOLE[L_BRACE LOWER R_BRACE]] TAG_END TEXT \
             END_TAG_START TAG_NAME[LOWER DOT UPPER] TAG_END] TEXT \
             END_TAG_START HTML_NAME TAG_END] TEXT \
             END_TAG_START HTML_NAME TAG_END]",
        ),
        (
            "<section class=\"card\"><h2>{title}</h2><img src='a.png' alt=\"it's {title}\"/>\
             <!-- end --></section>",
            "ELEMENT[TAG_START HTML_NAME ATTRIBUTE[ATTR_NAME EQ STRING] TAG_END \
             ELEMENT[TAG_START HTML_NAME TAG_END HOLE[L_BRACE LOWER R_BRACE] \
             END_TAG_START HTML_NAME TAG_END] \
             ELEMENT[TAG_START HTML_NAME ATTRIBUTE[ATTR_NAME EQ RAW_STRING] \
             ATTRIBUTE[ATTR_NAME EQ TEMPLATE[STRING_START STRING_PART \
             TEMPLATE_HOLE[L_BRACE LOWER R_BRACE] STRING_END]] TAG_SELF_CLOSE] \
             COMMENT END_TAG_START HTML_NAME TAG_END]",
        ),
    ]);
}
