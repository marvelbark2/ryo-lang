//! The symbols of a document: what it declares, by name and place.
//!
//! They are found in the tree, whatever errors the text has. An error costs
//! the symbol whose own name is gone, and no other. Declarations hold others in
//! two ways: a `type`, an `enum`, a `table` and a `client` have members, which
//! are read in place, and a `group` has groups to any depth that the parser
//! allows, so that they are gone through with a stack.
//!
//! Some choices are an interim reading, for no rule says anything: what has no
//! symbol (a `use`, a spread, a `require`, an index, a `unique` and a policy),
//! that a name ends after 200 characters, and that a line end or a control
//! character in one becomes a blank.
//!
//! The list is flat and each symbol knows the one that it is in, which is what
//! the older form of the answer needs. The form with children is written from
//! it in one pass. Rejected: *symbols that hold their children*. Writing them,
//! and giving them back, would recurse.

use super::message::json;
use super::position::Lines;
use ryo_base::TextRange;
use ryo_syntax::ast::{
    AstChildren, AstElement, AstNode, AstToken, Declaration, GroupDecl, GroupMember, Item, OnDecl,
    RouteDecl, TableMember, TypeMember,
};
use ryo_syntax::kinds::SyntaxKind;
use ryo_syntax::tree::{SyntaxNode, SyntaxToken, WalkEvent};

/// The longest name, in characters.
const LONGEST: usize = 200;

/// What a symbol is shown as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Namespace = 3,
    Class = 5,
    Method = 6,
    Field = 8,
    Enum = 10,
    Interface = 11,
    Function = 12,
    Variable = 13,
    Constant = 14,
    EnumMember = 22,
    Struct = 23,
    Event = 24,
}

/// Something that a document declares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Symbol {
    pub(crate) name: String,
    pub(crate) kind: Kind,
    /// All of it.
    pub(crate) range: TextRange,
    /// What names it, inside of the range.
    pub(crate) selection: TextRange,
    /// The place in the list of the symbol that it is in, which is before it.
    pub(crate) parent: Option<usize>,
}

/// The symbols in the tree of a file, in the order of the text, each before
/// those that are in it.
pub(crate) fn symbols(root: &SyntaxNode) -> Vec<Symbol> {
    let mut found = Found::default();
    for item in root.children().filter_map(Item::cast) {
        if let Some(declaration) = item.declaration() {
            found.declaration(&item, &declaration);
        }
    }
    found.0
}

#[derive(Default)]
struct Found(Vec<Symbol>);

impl Found {
    /// Adds a symbol, and gives its place in the list.
    fn add(
        &mut self,
        kind: Kind,
        name: &str,
        range: TextRange,
        selection: TextRange,
        parent: Option<usize>,
    ) -> usize {
        self.0.push(Symbol {
            name: shown(name),
            kind,
            range,
            selection,
            parent,
        });
        self.0.len() - 1
    }

    /// Adds what is called by a token, if that is there.
    fn named(
        &mut self,
        kind: Kind,
        node: &SyntaxNode,
        name: Option<SyntaxToken>,
        parent: Option<usize>,
    ) -> Option<usize> {
        let name = name?;
        let (range, selection) = (node.text_range(), name.text_range());
        Some(self.add(kind, name.text(), range, selection, parent))
    }

    fn declaration(&mut self, item: &Item, declaration: &Declaration) {
        let item = item.syntax();
        match declaration {
            Declaration::UseDecl(_) => {}
            Declaration::LetDecl(one) => {
                self.named(Kind::Constant, item, one.name(), None);
            }
            Declaration::ContextDecl(one) => {
                self.named(Kind::Variable, item, one.name(), None);
            }
            Declaration::FnDecl(one) => {
                self.named(Kind::Function, item, one.name(), None);
            }
            Declaration::JobDecl(one) => {
                self.named(Kind::Function, item, one.name(), None);
            }
            Declaration::ErrorDecl(one) => {
                self.named(Kind::Struct, item, one.name(), None);
            }
            Declaration::TestDecl(one) => {
                self.named(Kind::Method, item, one.name(), None);
            }
            Declaration::TypeDecl(one) => {
                let parent = self.named(Kind::Struct, item, one.name(), None);
                let Some(body) = one.body().filter(|_| parent.is_some()) else {
                    return;
                };
                for member in body.members() {
                    if let TypeMember::Field(field) = member {
                        let label = field.label().map(|label| label.syntax().clone());
                        self.named(Kind::Field, field.syntax(), label, parent);
                    }
                }
            }
            Declaration::EnumDecl(one) => {
                let parent = self.named(Kind::Enum, item, one.name(), None);
                for case in one.cases().filter(|_| parent.is_some()) {
                    self.named(Kind::EnumMember, case.syntax(), case.name(), parent);
                }
            }
            Declaration::TableDecl(one) => {
                let parent = self.named(Kind::Class, item, one.name(), None);
                for member in one.members().filter(|_| parent.is_some()) {
                    if let TableMember::Column(column) = member {
                        let label = column.label().map(|label| label.syntax().clone());
                        self.named(Kind::Field, column.syntax(), label, parent);
                    }
                }
            }
            Declaration::ClientDecl(one) => {
                let parent = self.named(Kind::Interface, item, one.name(), None);
                for function in one.fns().filter(|_| parent.is_some()) {
                    self.named(Kind::Method, function.syntax(), function.name(), parent);
                }
            }
            Declaration::RouteDecl(one) => self.route(item, one, None),
            Declaration::OnDecl(one) => self.on(item, one),
            Declaration::GroupDecl(one) => self.group(item, one),
        }
    }

    fn route(&mut self, node: &SyntaxNode, route: &RouteDecl, parent: Option<usize>) {
        let (Some(verb), Some(path)) = (route.verb(), route.path()) else {
            return;
        };
        let name = format!("{} {}", verb.text(), without_quotes(path.text()));
        let verb = verb.syntax().text_range();
        let selection = TextRange::new(verb.start(), path.text_range().end());
        self.add(Kind::Method, &name, node.text_range(), selection, parent);
    }

    fn on(&mut self, item: &SyntaxNode, on: &OnDecl) {
        let Some(event) = on.event() else {
            return;
        };
        let event = event.syntax_element();
        let mut name = "on ".to_owned();
        match event.as_node() {
            None => name.extend(event.as_token().map(SyntaxToken::text)),
            Some(node) => {
                // `shop.` alone is no event.
                if node.token_of_kind(SyntaxKind::UPPER).is_none() {
                    return;
                }
                for step in node.preorder() {
                    // Without the comments that can stand between the parts.
                    if let WalkEvent::Token { range, .. } = step {
                        name.push_str(&node.tree().text()[range.to_usize()]);
                    }
                }
            }
        }
        let (range, selection) = (item.text_range(), event.text_range());
        self.add(Kind::Event, &name, range, selection, None);
    }

    /// Adds a group and everything in it.
    fn group(&mut self, item: &SyntaxNode, group: &GroupDecl) {
        let mut open: Vec<(AstChildren<GroupMember>, usize)> = Vec::new();
        let place = self.head_of_group(item, group, None);
        open.extend(place.map(|place| (group.members(), place)));
        while let Some((members, parent)) = open.last_mut() {
            let parent = Some(*parent);
            match members.next() {
                None => drop(open.pop()),
                Some(GroupMember::RouteDecl(route)) => {
                    self.route(route.syntax(), &route, parent);
                }
                Some(GroupMember::GroupDecl(group)) => {
                    let place = self.head_of_group(group.syntax(), &group, parent);
                    open.extend(place.map(|place| (group.members(), place)));
                }
                Some(GroupMember::RequireStmt(_)) => {}
            }
        }
    }

    fn head_of_group(
        &mut self,
        node: &SyntaxNode,
        group: &GroupDecl,
        parent: Option<usize>,
    ) -> Option<usize> {
        let (name, selection) = match (group.path(), group.group_kw()) {
            (Some(path), _) => (
                format!("group {}", without_quotes(path.text())),
                path.text_range(),
            ),
            (None, Some(word)) => ("group".to_owned(), word.text_range()),
            (None, None) => return None,
        };
        let range = node.text_range();
        Some(self.add(Kind::Namespace, &name, range, selection, parent))
    }
}

/// The text between the quotes. The last one can be missing.
fn without_quotes(path: &str) -> &str {
    let path = path.strip_prefix('"').unwrap_or(path);
    path.strip_suffix('"').unwrap_or(path)
}

/// A name as it is shown: one line, and not too long.
fn shown(name: &str) -> String {
    let mut shown = String::new();
    let mut rest = name.chars().peekable();
    for _ in 0..LONGEST {
        let Some(one) = rest.next() else {
            break;
        };
        // The two characters of one line end give one blank.
        if one == '\r' {
            rest.next_if_eq(&'\n');
        }
        let blank = one.is_control() || matches!(one, '\u{2028}' | '\u{2029}');
        shown.push(if blank { ' ' } else { one });
    }
    shown
}

/// The answer for a client that takes symbols with children.
pub(crate) fn nested(symbols: &[Symbol], lines: &Lines<'_>) -> String {
    let mut out = "[".to_owned();
    // The symbols that are not written to their end, each in the one before
    // it, and whether one that is in it has been written.
    let mut open: Vec<(usize, bool)> = Vec::new();
    let end = |children| if children { "]}" } else { "}" };
    for (place, symbol) in symbols.iter().enumerate() {
        while let Some(&(last, children)) = open.last()
            && Some(last) != symbol.parent
        {
            out.push_str(end(children));
            open.pop();
        }
        match open.last_mut() {
            Some((_, children @ false)) => {
                *children = true;
                out.push_str(r#","children":["#);
            }
            None if place == 0 => {}
            _ => out.push(','),
        }
        out.push_str(&format!(
            r#"{{"name":{},"kind":{},"range":{},"selectionRange":{}"#,
            json(&symbol.name),
            symbol.kind as u8,
            json(&lines.range(symbol.range)),
            json(&lines.range(symbol.selection)),
        ));
        open.push((place, false));
    }
    while let Some((_, children)) = open.pop() {
        out.push_str(end(children));
    }
    out.push(']');
    out
}

/// The answer for a client that does not.
pub(crate) fn flat(symbols: &[Symbol], uri: &str, lines: &Lines<'_>) -> String {
    let uri = json(uri);
    let mut out = "[".to_owned();
    for (place, symbol) in symbols.iter().enumerate() {
        out.push_str(if place == 0 { "" } else { "," });
        out.push_str(&format!(
            r#"{{"name":{},"kind":{},"location":{{"uri":"#,
            json(&symbol.name),
            symbol.kind as u8,
        ));
        // It can be longer than all the rest, and is written many times.
        out.push_str(&uri);
        out.push_str(&format!(
            r#","range":{}}}"#,
            json(&lines.range(symbol.range))
        ));
        if let Some(parent) = symbol.parent {
            out.push_str(r#","containerName":"#);
            out.push_str(&json(&symbols[parent].name));
        }
        out.push('}');
    }
    out.push(']');
    out
}

#[cfg(test)]
mod tests {
    use super::super::sample::{PROGRAM, Parsed, damaged};
    use super::{Symbol, flat, nested, symbols};
    use proptest::prelude::*;
    use ryo_base::TextRange;

    /// Every symbol of a text: how deep it is in others, its kind and name.
    fn listed(text: &str) -> Vec<String> {
        let parsed = Parsed::new(text);
        let all = symbols(&parsed.root);
        let depth = |symbol: &Symbol| {
            let outer = |one: &Symbol| one.parent.map(|parent| all[parent].clone());
            std::iter::successors(outer(symbol), outer).count()
        };
        let one = |symbol: &Symbol| {
            let indent = "  ".repeat(depth(symbol));
            format!("{indent}{} {}", symbol.kind as u8, symbol.name)
        };
        all.iter().map(one).collect()
    }

    /// The text of the range and of the selection of the symbol with a name.
    #[track_caller]
    fn place(text: &str, name: &str) -> (String, String) {
        let parsed = Parsed::new(text);
        let all = symbols(&parsed.root);
        let one = all.iter().find(|one| one.name == name);
        let one = one.unwrap_or_else(|| panic!("no {name} in {all:?}"));
        let of = |range: TextRange| parsed.text()[range.to_usize()].to_owned();
        (of(one.range), of(one.selection))
    }

    #[test]
    fn each_declaration_has_its_symbol() {
        let expected = [
            "14 day",
            "13 master",
            "23 Berth",
            "  8 number",
            "  8 match",
            "23 Names",
            "10 Slot",
            "  22 free",
            "  22 taken",
            "23 Full",
            "5 Visit",
            "  8 ship",
            "  8 days",
            "12 wait",
            "12 Page",
            "6 get /posts/{id}",
            "3 group /admin",
            "  6 get /ships",
            "  3 group",
            "    6 post /ships",
            "12 sweep",
            "24 on ships.Paid",
            "11 weather",
            "  6 at",
            "6 \"a \\\"day\\\" is long\"",
        ];
        assert_eq!(listed(PROGRAM), expected);
    }

    #[test]
    fn the_fields_of_a_type_are_those_of_its_own_body() {
        let text = "type A = { x: int }\ntype B { y: { z: int } }\n";
        assert_eq!(listed(text), ["23 A", "23 B", "  8 y"]);
    }

    #[test]
    fn a_range_is_all_of_a_declaration_and_the_selection_what_names_it() {
        let of = |name| place(PROGRAM, name);
        let pair = |range: &str, selection: &str| (range.to_owned(), selection.to_owned());
        assert_eq!(
            of("day"),
            pair("/// How long a day is.\nlet day = 24h", "day")
        );
        let (range, selection) = of("Berth");
        assert!(range.starts_with("/// A berth,\n/// and what lies there.\npub type Berth {"));
        assert!(range.ends_with("has a number\"\n}"));
        assert_eq!(selection, "Berth");
        assert_eq!(of("match"), pair("match: str? = null", "match"));
        assert_eq!(of("taken"), pair("taken(ship: Ship, days: int)", "taken"));
        assert_eq!(of("ship"), pair("ship: str(1..80) unique", "ship"));
        let route = pair(
            "get \"/posts/{id}\" (id: int) { id }",
            "get \"/posts/{id}\"",
        );
        assert_eq!(of("get /posts/{id}"), route);
        let (range, selection) = of("group /admin");
        assert!(range.starts_with("group \"/admin\" with {") && range.ends_with("}\n  }\n}"));
        assert_eq!(selection, "\"/admin\"");
        let (range, selection) = of("group");
        assert!(range.starts_with("group {\n") && range.ends_with("{ 4 }\n  }"));
        assert_eq!(selection, "group");
        let route = pair("post \"/ships\" { 4 }", "post \"/ships\"");
        assert_eq!(of("post /ships"), route);
        let (range, selection) = of("on ships.Paid");
        assert!(range.starts_with("on ships.Paid(paid) {") && range.ends_with("\n}"));
        assert_eq!(selection, "ships.Paid");
        let function = "fn at(place: str) -> str = get \"/{place}\"";
        assert_eq!(of("at"), pair(function, "at"));
        let (range, selection) = of("\"a \\\"day\\\" is long\"");
        assert!(range.starts_with("test \"a ") && range.ends_with("\n}"));
        assert_eq!(selection, "\"a \\\"day\\\" is long\"");
    }

    #[test]
    fn the_range_of_every_declaration_has_its_doc_lines() {
        for (declaration, name) in [
            ("let a = 1", "a"),
            ("pub fn a() {}", "a"),
            ("job a() { 1 }", "a"),
            ("context a: int { 1 }", "a"),
            ("type A = int", "A"),
            ("enum A { a }", "A"),
            ("error A(a: int) -> 409", "A"),
            ("table A { a: int }", "A"),
            ("get \"/a\" { 1 }", "get /a"),
            ("group \"/a\" { get \"/b\" { 1 } }", "group /a"),
            ("on A(b) { 1 }", "on A"),
            (
                "client a with { base: \"b\" } { fn c() -> str = get \"/c\" }",
                "a",
            ),
            ("test \"a\" {}", "\"a\""),
        ] {
            let text = format!("let z = 1\n\n/// One,\n/// two.\n{declaration}\n");
            let range = format!("/// One,\n/// two.\n{declaration}");
            assert_eq!(Parsed::new(&text).errors, 0, "{declaration}");
            assert_eq!(place(&text, name).0, range);
        }
    }

    #[test]
    fn the_name_of_an_event_is_put_together_without_what_stands_between() {
        assert_eq!(listed("on Paid => f\n"), ["24 on Paid"]);
        assert_eq!(listed("on a.b.Paid => f\n"), ["24 on a.b.Paid"]);
        let text = "on a. // x\n  Paid => f\n";
        assert_eq!(listed(text), ["24 on a.Paid"]);
        assert_eq!(place(text, "on a.Paid").1, "a. // x\n  Paid");
    }

    #[test]
    fn what_has_no_name_has_no_symbol_and_nothing_in_it_has_one() {
        for text in [
            "let = 1\n",
            "fn () { 1 }\n",
            "job (a: int) {}\n",
            "context : int { 1 }\n",
            "type { a: int }\n",
            "enum { a, b }\n",
            "error (a: int) -> 404\n",
            "table { a: int }\n",
            "client { fn a() -> str = get \"/a\" }\n",
            "get { 1 }\n",
            "get x { 1 }\n",
            "on => f\n",
            "on a. => f\n",
            "test { 1 }\n",
            "test \"{1}\" { 1 }\n",
            "use a.{ b }\n",
        ] {
            assert!(listed(text).is_empty(), "{text}: {:?}", listed(text));
        }
        assert_eq!(listed("type A { : int, b: int }\n"), ["23 A", "  8 b"]);
        let text = "group \"/a\" { get { 1 }\n get \"/b\" { 1 } }\n";
        assert_eq!(listed(text), ["3 group /a", "  6 get /b"]);
    }

    #[test]
    fn a_program_with_errors_keeps_the_other_symbols() {
        let text = "fn a() { let = }\nnonsense )\nfn b(1) {\n}\ntype C { d: }\nlet e = 1\n";
        assert!(Parsed::new(text).errors > 0);
        let expected = ["12 a", "12 b", "23 C", "  8 d", "14 e"];
        assert_eq!(listed(text), expected);
        // A file that somebody is writing to its end.
        assert_eq!(listed("let a = 1\nget \"/b"), ["14 a", "6 get /b"]);
        assert_eq!(
            listed("group \"/a\" {\nget \"/b\" {"),
            ["3 group /a", "  6 get /b"]
        );
    }

    #[test]
    fn a_name_is_one_line_and_not_too_long() {
        assert_eq!(
            super::shown("a\tb\r\nc\n\nd\re\u{85}f\u{2028}g"),
            "a b c  d e f g"
        );
        let text = format!("test \"{}\" {{ 1 }}\n", "é".repeat(300));
        assert_eq!(listed(&text), [format!("6 \"{}", "é".repeat(199))]);
        let text = format!("let {} = 1\n", "a".repeat(200));
        assert_eq!(listed(&text), [format!("14 {}", "a".repeat(200))]);
    }

    #[test]
    fn groups_nest_as_deep_as_the_parser_goes() {
        let text = "group {\n".repeat(5000) + "get \"/a\" { 1 }" + &"}\n".repeat(5000);
        let parsed = Parsed::new(&text);
        let all = symbols(&parsed.root);
        assert!(all.len() > 256, "{}", all.len());
        for (place, symbol) in all.iter().enumerate() {
            assert_eq!(symbol.parent, place.checked_sub(1));
        }
        let out = nested(&all, &parsed.lines());
        let closed = "]}".repeat(all.len() - 1);
        assert!(out.ends_with(&format!("}}{closed}]")), "{out}");
    }

    #[test]
    fn a_client_gets_the_form_that_it_takes() {
        let text = "type A { b: int, c: int }\ngroup { group { get \"/\" { 1 } } }\nlet d = 1\n";
        let parsed = Parsed::new(text);
        let all = symbols(&parsed.root);
        let range = |line: u32, start: u32, end: u32| {
            format!(
                r#"{{"start":{{"line":{line},"character":{start}}},"end":{{"line":{line},"character":{end}}}}}"#
            )
        };
        let one = |name: &str, kind: u8, all: [u32; 3], name_at: [u32; 2], children: &str| {
            let [line, start, end] = all;
            format!(
                r#"{{"name":"{name}","kind":{kind},"range":{},"selectionRange":{}{children}}}"#,
                range(line, start, end),
                range(line, name_at[0], name_at[1]),
            )
        };
        let within = |children: &[String]| format!(r#","children":[{}]"#, children.join(","));
        let fields = [
            one("b", 8, [0, 9, 15], [9, 10], ""),
            one("c", 8, [0, 17, 23], [17, 18], ""),
        ];
        let route = one("get /", 6, [1, 16, 29], [16, 23], "");
        let inner = one("group", 3, [1, 8, 31], [8, 13], &within(&[route]));
        let expected = [
            one("A", 23, [0, 0, 25], [5, 6], &within(&fields)),
            one("group", 3, [1, 0, 33], [0, 5], &within(&[inner])),
            one("d", 14, [2, 0, 9], [4, 5], ""),
        ];
        let expected = format!("[{}]", expected.join(","));
        assert_eq!(nested(&all, &parsed.lines()), expected);

        let one = |name: &str, kind: u8, [line, start, end]: [u32; 3], within: &str| {
            let range = range(line, start, end);
            let within = match within {
                "" => String::new(),
                within => format!(r#","containerName":"{within}""#),
            };
            format!(
                r#"{{"name":"{name}","kind":{kind},"location":{{"uri":"u\"","range":{range}}}{within}}}"#
            )
        };
        let expected = [
            one("A", 23, [0, 0, 25], ""),
            one("b", 8, [0, 9, 15], "A"),
            one("c", 8, [0, 17, 23], "A"),
            one("group", 3, [1, 0, 33], ""),
            one("group", 3, [1, 8, 31], "group"),
            one("get /", 6, [1, 16, 29], "group"),
            one("d", 14, [2, 0, 9], ""),
        ];
        let expected = format!("[{}]", expected.join(","));
        assert_eq!(flat(&all, "u\"", &parsed.lines()), expected);

        let nothing = Parsed::new("");
        assert_eq!(nested(&[], &nothing.lines()), "[]");
        assert_eq!(flat(&[], "u", &nothing.lines()), "[]");
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 2 * ProptestConfig::default().cases,
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        #[test]
        fn the_symbols_of_a_damaged_program_are_in_order(text in damaged()) {
            let parsed = Parsed::new(&text);
            let all = symbols(&parsed.root);
            for (place, one) in all.iter().enumerate() {
                let Symbol { name, range, selection, parent, .. } = one;
                prop_assert!(!name.trim().is_empty() && name.chars().count() <= 200);
                prop_assert!(!name.chars().any(char::is_control));
                prop_assert!(!selection.is_empty());
                prop_assert!(range.start() <= selection.start());
                prop_assert!(selection.end() <= range.end());
                // Within its parent, and behind the one before it there.
                if let Some(parent) = *parent {
                    prop_assert!(parent < place);
                    let outer = all[parent].range;
                    prop_assert!(outer.start() <= range.start() && range.end() <= outer.end());
                }
                let beside = all[..place].iter().rev().find(|other| other.parent == *parent);
                if let Some(beside) = beside {
                    prop_assert!(beside.range.end() <= range.start());
                }
                if place > 0 {
                    prop_assert!(all[place - 1].range.start() <= range.start());
                }
            }
            // What is written is JSON, with every symbol in it once.
            let out = nested(&all, &parsed.lines());
            let read: serde_json::Value = serde_json::from_str(&out).unwrap();
            let mut names = Vec::new();
            let mut open: Vec<&serde_json::Value> = read.as_array().unwrap().iter().rev().collect();
            while let Some(one) = open.pop() {
                names.push(one["name"].as_str().unwrap().to_owned());
                let children = one.get("children").map(|all| all.as_array().unwrap());
                prop_assert!(children.is_none_or(|all| !all.is_empty()));
                open.extend(children.into_iter().flatten().rev());
            }
            let expected: Vec<String> = all.iter().map(|one| one.name.clone()).collect();
            prop_assert_eq!(names, expected);
        }
    }
}
