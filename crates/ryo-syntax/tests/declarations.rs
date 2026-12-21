//! Hand-built trees for one item of each of the fourteen kinds of
//! declaration (§3.2, §3.3), read back through the typed accessors and
//! printed back byte for byte (task T-FE-01). There is no parser yet: each
//! tree is built from its text and its shape (see `tests/common`).

#![forbid(unsafe_code)]

mod common;

use common::decls::{DECLS, Decl, all_in_one};

use ryo_syntax::SyntaxKind;
use ryo_syntax::ast::*;

/// The program of one declaration.
fn program(d: &Decl) -> Program {
    let root = common::root(d.text, &format!("PROGRAM[{} EOF]", d.shape));
    Program::cast(root).expect("a PROGRAM")
}

fn decl(d: &Decl) -> Declaration {
    let p = program(d);
    let mut items = p.items();
    let item = items.next().expect("one item");
    assert!(items.next().is_none());
    item.declaration()
        .unwrap_or_else(|| panic!("{}: a declaration", d.name))
}

fn text<T: std::fmt::Display>(t: Option<T>) -> String {
    t.map(|t| t.to_string()).unwrap_or_default()
}

fn tok(t: Option<ryo_syntax::tree::SyntaxToken>) -> String {
    t.map(|t| t.text().to_string()).unwrap_or_default()
}

fn find(name: &str) -> &'static Decl {
    DECLS.iter().find(|d| d.name == name).expect("declared")
}

#[test]
fn every_declaration_prints_back_and_has_its_kind() {
    let kinds = [
        ("use", SyntaxKind::USE_DECL),
        ("let", SyntaxKind::LET_DECL),
        ("fn", SyntaxKind::FN_DECL),
        ("type", SyntaxKind::TYPE_DECL),
        ("enum", SyntaxKind::ENUM_DECL),
        ("error", SyntaxKind::ERROR_DECL),
        ("table", SyntaxKind::TABLE_DECL),
        ("route", SyntaxKind::ROUTE_DECL),
        ("group", SyntaxKind::GROUP_DECL),
        ("context", SyntaxKind::CONTEXT_DECL),
        ("job", SyntaxKind::JOB_DECL),
        ("on", SyntaxKind::ON_DECL),
        ("client", SyntaxKind::CLIENT_DECL),
        ("test", SyntaxKind::TEST_DECL),
    ];
    for (name, kind) in kinds {
        let d = decl(find(name));
        assert_eq!(d.syntax().kind(), kind, "{name}");
        assert_eq!(
            d.syntax().parent().map(|p| p.kind()),
            Some(SyntaxKind::ITEM)
        );
    }
    // The fourteen kinds of the grammar, each a production of §3.3.
    assert_eq!(kinds.len(), 14);
    for (_, kind) in kinds {
        assert_eq!(kind.production().map(|p| p.section), Some("3.3"));
    }
}

#[test]
fn use_declaration() {
    let Declaration::UseDecl(u) = decl(find("use")) else {
        panic!()
    };
    assert_eq!(tok(u.use_kw()), "use");
    let segs: Vec<_> = u
        .path()
        .expect("path")
        .segments()
        .map(|t| t.text().to_string())
        .collect();
    assert_eq!(segs, ["billing", "invoices"]);
    let names: Vec<_> = u.names().map(|n| n.to_string()).collect();
    assert_eq!(names, ["Invoice", "total"]);
    assert_eq!(tok(u.r_brace()), "}");
}

#[test]
fn let_declaration_with_doc_and_visibility() {
    let p = program(find("let"));
    let item = p.items().next().expect("item");
    let docs: Vec<_> = item.docs().map(|t| t.text().to_string()).collect();
    assert_eq!(docs, ["/// The default page size."]);
    assert_eq!(tok(item.visibility()), "pub");
    let Some(Declaration::LetDecl(l)) = item.declaration() else {
        panic!()
    };
    assert_eq!(tok(l.name()), "page_size");
    let Some(Type::NamedType(t)) = l.ty() else {
        panic!("a refined named type")
    };
    assert!(matches!(t.name(), Some(TypeName::Builtin(b)) if b.to_string() == "int"));
    let args: Vec<_> = t.refinement().expect("refinement").args().collect();
    let [RefineArg::RangeSpec(r)] = args.as_slice() else {
        panic!("{args:?}")
    };
    assert_eq!(text(r.lo()), "1");
    assert_eq!(tok(r.op()), "..");
    assert_eq!(text(r.hi()), "100");
    assert!(matches!(l.value(), Some(Expr::Literal(Literal::Number(n))) if n.to_string() == "25"));
}

#[test]
fn fn_declaration() {
    let Declaration::FnDecl(f) = decl(find("fn")) else {
        panic!()
    };
    assert_eq!(tok(f.name()), "add");
    let params: Vec<_> = f.params().expect("params").params().collect();
    assert_eq!(params.len(), 2);
    assert_eq!(tok(params[0].name()), "a");
    assert!(params[0].default().is_none());
    assert_eq!(text(params[1].default()), "1");
    assert!(matches!(f.ret(), Some(Type::Builtin(b)) if b.to_string() == "int"));
    let stmts: Vec<_> = f.body().expect("body").statements().collect();
    let [Statement::Expr(Expr::Additive(a))] = stmts.as_slice() else {
        panic!("{stmts:?}")
    };
    assert!(matches!(a.lhs(), Some(Expr::Lower(t)) if t.text() == "a"));
    assert_eq!(tok(a.op()), "+");
    assert!(matches!(a.rhs(), Some(Expr::Lower(t)) if t.text() == "b"));
}

#[test]
fn type_declaration() {
    let Declaration::TypeDecl(t) = decl(find("type")) else {
        panic!()
    };
    assert_eq!(tok(t.name()), "Account");
    assert!(t.aliased().is_none());
    let members: Vec<_> = t.body().expect("record body").members().collect();
    assert_eq!(members.len(), 4);
    let TypeMember::Field(email) = &members[1] else {
        panic!()
    };
    assert_eq!(text(email.label()), "email");
    assert!(email.question().is_some());
    assert!(
        matches!(&members[2], TypeMember::Spread(s) if matches!(s.ty(), Some(Type::Upper(u)) if u.text() == "Audit"))
    );
    let TypeMember::Invariant(inv) = &members[3] else {
        panic!()
    };
    assert!(matches!(inv.condition(), Some(Expr::Compare(_))));
    assert_eq!(tok(inv.message()), "\"email is empty\"");
}

#[test]
fn enum_declaration() {
    let Declaration::EnumDecl(e) = decl(find("enum")) else {
        panic!()
    };
    let cases: Vec<_> = e.cases().collect();
    assert_eq!(
        cases.iter().map(|c| tok(c.name())).collect::<Vec<_>>(),
        ["draft", "sent"]
    );
    assert!(cases[0].params().is_none());
    assert_eq!(cases[1].params().expect("params").params().count(), 1);
}

#[test]
fn error_declaration() {
    let Declaration::ErrorDecl(e) = decl(find("error")) else {
        panic!()
    };
    assert_eq!(tok(e.name()), "NotFound");
    assert_eq!(tok(e.status()), "404");
}

#[test]
fn table_declaration() {
    let Declaration::TableDecl(t) = decl(find("table")) else {
        panic!()
    };
    assert_eq!(tok(t.stored_name()), "\"customers\"");
    let members: Vec<_> = t.members().collect();
    assert_eq!(members.len(), 6);
    let TableMember::Column(id) = &members[0] else {
        panic!()
    };
    assert!(matches!(
        id.mods().collect::<Vec<_>>().as_slice(),
        [ColumnMod::Key(_)]
    ));
    let TableMember::Column(plan) = &members[2] else {
        panic!()
    };
    assert_eq!(text(plan.default()), "\"free\"");
    let TableMember::Column(owner) = &members[3] else {
        panic!()
    };
    let mods: Vec<_> = owner.mods().collect();
    let [ColumnMod::Node(via), ColumnMod::Cascade(_)] = mods.as_slice() else {
        panic!("{mods:?}")
    };
    assert_eq!(tok(via.target()), "User");
    let TableMember::IndexDecl(ix) = &members[4] else {
        panic!()
    };
    assert_eq!(
        ix.columns()
            .map(|c| c.text().to_string())
            .collect::<Vec<_>>(),
        ["email", "plan"]
    );
    let TableMember::PolicyDecl(pol) = &members[5] else {
        panic!()
    };
    assert_eq!(tok(pol.action()), "read");
    let Some(Expr::Compare(c)) = pol.condition() else {
        panic!()
    };
    let Some(Expr::Postfix(lhs)) = c.lhs() else {
        panic!()
    };
    assert!(matches!(lhs.operand(), Some(Expr::It(_))));
    assert!(
        matches!(lhs.suffix(), Some(Suffix::Member { safe: false, member: Some(m), .. }) if m.to_string() == "owner")
    );
    // The comment after the policy trails its last token.
    let last = pol.syntax().last_token().expect("token");
    assert_eq!(last.trailing_trivia().text(), " // owners only");
}

#[test]
fn route_declaration() {
    let Declaration::RouteDecl(r) = decl(find("route")) else {
        panic!()
    };
    assert_eq!(text(r.verb()), "get");
    assert_eq!(tok(r.path()), "\"/customers/{id}\"");
    let params: Vec<_> = r.params().expect("params").params().collect();
    assert_eq!(tok(params[0].name()), "id");
    let entries: Vec<_> = r
        .options()
        .and_then(|o| o.record())
        .expect("options")
        .entries()
        .collect();
    let [RecEntry::Node(e)] = entries.as_slice() else {
        panic!()
    };
    assert!(matches!(e.value(), Some(Expr::Literal(Literal::True(_)))));
    assert!(r.handler().is_none());
    let stmts: Vec<_> = r.body().expect("body").statements().collect();
    let [Statement::ReturnStmt(ret)] = stmts.as_slice() else {
        panic!()
    };
    let Some(Expr::Postfix(call)) = ret.value() else {
        panic!()
    };
    let args: Vec<_> = call.call_args().expect("call").args().collect();
    assert_eq!(args.len(), 1);
    assert!(args[0].label().is_none());
    assert_eq!(text(args[0].value()), "id");
    assert!(matches!(call.suffix(), Some(Suffix::Call(_))));
}

#[test]
fn group_declaration() {
    let Declaration::GroupDecl(g) = decl(find("group")) else {
        panic!()
    };
    assert_eq!(tok(g.path()), "\"/admin\"");
    let members: Vec<_> = g.members().collect();
    let [GroupMember::RouteDecl(r), GroupMember::RequireStmt(req)] = members.as_slice() else {
        panic!()
    };
    assert_eq!(tok(r.path()), "\"/stats\"");
    let handler: Vec<_> = r
        .handler()
        .expect("handler")
        .segments()
        .map(|t| t.text().to_string())
        .collect();
    assert_eq!(handler, ["admin", "stats"]);
    assert!(r.body().is_none());
    assert!(req.otherwise().is_none());
}

#[test]
fn context_declaration() {
    let Declaration::ContextDecl(c) = decl(find("context")) else {
        panic!()
    };
    assert_eq!(tok(c.name()), "user");
    let Some(Type::Node(t)) = c.ty() else {
        panic!("a nullable type node")
    };
    assert!(matches!(t.inner(), Some(Type::Upper(u)) if u.text() == "User"));
    assert!(t.question().is_some());
}

#[test]
fn job_declaration() {
    let Declaration::JobDecl(j) = decl(find("job")) else {
        panic!()
    };
    assert_eq!(tok(j.name()), "send_reminders");
    let entries: Vec<_> = j
        .options()
        .and_then(|o| o.record())
        .expect("options")
        .entries()
        .collect();
    let [RecEntry::Node(every)] = entries.as_slice() else {
        panic!()
    };
    assert!(matches!(
        every.value(),
        Some(Expr::Literal(Literal::Cron(_)))
    ));
    let stmts: Vec<_> = j.body().expect("body").statements().collect();
    let [Statement::ForStmt(f)] = stmts.as_slice() else {
        panic!()
    };
    assert_eq!((tok(f.first()), tok(f.second())), ("c".into(), "i".into()));
    assert!(matches!(
        f.iterable().and_then(|h| h.expr()),
        Some(Expr::Postfix(_))
    ));
    assert_eq!(f.body().expect("body").statements().count(), 1);
}

#[test]
fn on_declaration() {
    let Declaration::OnDecl(o) = decl(find("on")) else {
        panic!()
    };
    let Some(QualUpper::Node(q)) = o.event() else {
        panic!()
    };
    assert_eq!(
        q.qualifiers()
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>(),
        ["billing"]
    );
    assert_eq!(tok(q.name()), "InvoicePaid");
    assert_eq!(tok(o.binding()), "event");
    assert!(o.handler().is_none());
}

#[test]
fn client_declaration() {
    let Declaration::ClientDecl(c) = decl(find("client")) else {
        panic!()
    };
    assert_eq!(tok(c.name()), "stripe");
    let fns: Vec<_> = c.fns().collect();
    let [f] = fns.as_slice() else { panic!() };
    assert_eq!(tok(f.name()), "charge");
    assert!(matches!(f.ret(), Some(Type::Upper(u)) if u.text() == "Charge"));
    assert_eq!(f.verb().map(|v| v.kind()), Some(SyntaxKind::POST_KW));
    assert_eq!(tok(f.path()), "\"/v1/charges\"");
}

#[test]
fn test_declaration_with_a_template() {
    let Declaration::TestDecl(t) = decl(find("test")) else {
        panic!()
    };
    assert_eq!(tok(t.name()), "\"total adds tax\"");
    let stmts: Vec<_> = t.body().expect("body").statements().collect();
    let [Statement::LetStmt(l), Statement::RequireStmt(r)] = stmts.as_slice() else {
        panic!()
    };
    assert!(matches!(l.binding(), Some(Binding::Lower(b)) if b.text() == "t"));
    let Some(Expr::Postfix(call)) = l.value() else {
        panic!()
    };
    let args: Vec<_> = call.call_args().expect("args").args().collect();
    assert_eq!(args.len(), 2);
    assert_eq!(text(args[1].label()), "rate");
    assert!(matches!(
        args[1].value(),
        Some(Expr::Literal(Literal::Number(_)))
    ));
    let Some(Expr::Literal(Literal::Template(tpl))) = r.otherwise() else {
        panic!()
    };
    let parts: Vec<_> = tpl.parts().collect();
    let [TemplatePart::Text(s), TemplatePart::Hole(h)] = parts.as_slice() else {
        panic!("{parts:?}")
    };
    assert_eq!(s.text(), "wrong total: ");
    assert!(matches!(h.expr(), Some(Expr::Lower(t)) if t.text() == "t"));
    assert_eq!(tok(tpl.end()), "\"");
}

#[test]
fn component_with_markup() {
    let Declaration::FnDecl(f) = decl(find("component")) else {
        panic!()
    };
    assert_eq!(tok(f.name()), "Badge");
    let stmts: Vec<_> = f.body().expect("body").statements().collect();
    let [Statement::Expr(Expr::Markup(Markup::Element(e)))] = stmts.as_slice() else {
        panic!()
    };
    assert!(matches!(e.name(), Some(TagName::HtmlName(n)) if n.text() == "span"));
    let attrs: Vec<_> = e.attributes().collect();
    let [Attribute::Node(a)] = attrs.as_slice() else {
        panic!()
    };
    assert_eq!(tok(a.name()), "class");
    assert_eq!(tok(a.string()), "\"badge\"");
    let children: Vec<_> = e.children().collect();
    assert!(matches!(
        children.as_slice(),
        [Child::Hole(_), Child::Text(_)]
    ));
    assert!(matches!(e.end_name(), Some(TagName::HtmlName(n)) if n.text() == "span"));
    assert_eq!(tok(e.tag_end()), ">");
    assert_eq!(tok(e.end_tag_end()), ">");
    assert_ne!(e.tag_end(), e.end_tag_end());
}

#[test]
fn match_with_patterns_and_guards() {
    let Declaration::FnDecl(f) = decl(find("match")) else {
        panic!()
    };
    let stmts: Vec<_> = f.body().expect("body").statements().collect();
    let [Statement::Expr(Expr::MatchExpr(m))] = stmts.as_slice() else {
        panic!()
    };
    let arms: Vec<_> = m.arms().collect();
    assert_eq!(arms.len(), 3);
    let alts: Vec<_> = arms[0].pattern().expect("pattern").alts().collect();
    let [Alt::Node(a)] = alts.as_slice() else {
        panic!()
    };
    assert_eq!(tok(a.case_name()), "draft");
    assert!(arms[0].guard().is_none());
    assert!(matches!(arms[1].guard(), Some(Expr::Compare(_))));
    assert!(matches!(
        arms[1].body(),
        Some(Expr::Literal(Literal::String(_)))
    ));
    let alts: Vec<_> = arms[2].pattern().expect("pattern").alts().collect();
    assert!(matches!(alts.as_slice(), [Alt::Underscore(_)]));
}

#[test]
fn all_declarations_in_one_file() {
    let (text, shape) = all_in_one();
    let root = common::root(&text, &shape);
    let normal = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
    assert_eq!(normal(&common::shape_of(&root)), normal(&shape));
    let p = Program::cast(root).expect("program");
    assert_eq!(p.declarations().count(), DECLS.len());
    // Each item's text range is its declaration, without the separators.
    for (item, d) in p.items().zip(&DECLS) {
        assert_eq!(
            item.syntax().text(),
            d.text.trim_end_matches('\n'),
            "{}",
            d.name
        );
    }
}

#[test]
fn places_branches_suffixes_and_projections() {
    let Declaration::FnDecl(f) = decl(find("expressions")) else {
        panic!()
    };
    assert!(f.params().is_none());
    let stmts: Vec<_> = f.body().expect("body").statements().collect();
    assert_eq!(stmts.len(), 5);
    // a.b[0] += 1
    let Statement::AssignStmt(assign) = &stmts[0] else {
        panic!()
    };
    let Some(Place::Node(place)) = assign.place() else {
        panic!()
    };
    assert_eq!(tok(place.root()), "a");
    let segs = place.segments();
    assert!(
        matches!(&segs[..], [PlaceSegment::Field(Some(l)), PlaceSegment::Index(Some(Expr::Literal(_)))] if l.to_string() == "b")
    );
    assert_eq!(text(assign.op()), "+=");
    assert_eq!(
        Place::Node(place.clone())
            .root()
            .map(|t| t.text().to_string()),
        Some("a".into())
    );
    // if x { 1 } else if y { 2 } else { 3 }
    let Statement::Expr(Expr::IfExpr(i)) = &stmts[1] else {
        panic!()
    };
    let branches: Vec<_> = i.branches().collect();
    assert_eq!(branches.len(), 2);
    assert!(matches!(branches[1].0.expr(), Some(Expr::Lower(y)) if y.text() == "y"));
    assert!(branches.iter().all(|(_, b)| b.is_some()));
    let last = i.else_block().expect("else block");
    assert_eq!(last.syntax().text(), "{ 3 }");
    // items.map { i => i }
    let Statement::Expr(Expr::Postfix(call)) = &stmts[2] else {
        panic!()
    };
    let Some(Suffix::TrailingBlock(tb)) = call.suffix() else {
        panic!("{:?}", call.suffix())
    };
    assert_eq!(
        tb.params()
            .expect("params")
            .params()
            .map(|t| t.text().to_string())
            .collect::<Vec<_>>(),
        ["i"]
    );
    assert_eq!(tb.statements().count(), 1);
    assert!(
        matches!(call.operand(), Some(Expr::Postfix(inner)) if matches!(inner.suffix(), Some(Suffix::Member { .. })))
    );
    // u.{name, posts.{title}}
    let Statement::Expr(Expr::Postfix(proj)) = &stmts[3] else {
        panic!()
    };
    let Some(Suffix::Projection(p)) = proj.suffix() else {
        panic!()
    };
    let entries: Vec<_> = p.entries().collect();
    let [ProjEntry::Label(name), ProjEntry::Node(posts)] = entries.as_slice() else {
        panic!("{entries:?}")
    };
    assert_eq!(name.to_string(), "name");
    assert_eq!(text(posts.label()), "posts");
    let suffixes = posts.suffixes();
    let [Suffix::Projection(inner)] = suffixes.as_slice() else {
        panic!("{suffixes:?}")
    };
    assert_eq!(inner.entries().count(), 1);
    // v[1]
    let Statement::Expr(Expr::Postfix(index)) = &stmts[4] else {
        panic!()
    };
    assert!(
        matches!(index.suffix(), Some(Suffix::Index(Some(Expr::Literal(Literal::Number(n))))) if n.to_string() == "1")
    );
    assert!(matches!(index.index(), Some(Expr::Literal(_))));
    assert!(index.member().is_none());
}

fn node_text<T: AstNode>(n: &T) -> String {
    n.syntax().text().to_owned()
}

#[test]
fn an_if_pairs_each_head_with_its_own_block() {
    // The second branch has no block (a tree with a syntax error): its
    // `None` stays with it, and the final `else` keeps its own block.
    let text = "fn f() {\n    if x { 1 } else if y else { 3 }\n}\n";
    let shape = "PROGRAM[ITEM[FN_DECL[FN_KW LOWER L_PAREN R_PAREN BLOCK[L_BRACE \
                 IF_EXPR[IF_KW HEAD_EXPR[LOWER] BLOCK[L_BRACE INT R_BRACE] ELSE_KW IF_KW HEAD_EXPR[LOWER] \
                 ELSE_KW BLOCK[L_BRACE INT R_BRACE]] NEWLINE R_BRACE]]] NEWLINE EOF]";
    let root = common::root(text, shape);
    let iff = root.descendants().find_map(IfExpr::cast).expect("an if");
    let branches: Vec<(String, Option<String>)> = iff
        .branches()
        .map(|(h, b)| (node_text(&h), b.as_ref().map(node_text)))
        .collect();
    assert_eq!(
        branches,
        [
            ("x".to_owned(), Some("{ 1 }".to_owned())),
            ("y".to_owned(), None)
        ]
    );
    assert_eq!(
        iff.else_block().as_ref().map(node_text).as_deref(),
        Some("{ 3 }")
    );
    // Without a final `else` block there is none, even after `else if`.
    for (text, shape) in [
        (
            "fn f() {\n    if x { 1 } else if y { 2 }\n}\n",
            "IF_EXPR[IF_KW HEAD_EXPR[LOWER] BLOCK[L_BRACE INT R_BRACE] ELSE_KW IF_KW HEAD_EXPR[LOWER] \
             BLOCK[L_BRACE INT R_BRACE]]",
        ),
        (
            "fn f() {\n    if x { 1 }\n}\n",
            "IF_EXPR[IF_KW HEAD_EXPR[LOWER] BLOCK[L_BRACE INT R_BRACE]]",
        ),
    ] {
        let shape = format!(
            "PROGRAM[ITEM[FN_DECL[FN_KW LOWER L_PAREN R_PAREN BLOCK[L_BRACE {shape} NEWLINE R_BRACE]]] NEWLINE EOF]"
        );
        let root = common::root(text, &shape);
        let iff = root.descendants().find_map(IfExpr::cast).expect("an if");
        assert!(iff.else_block().is_none(), "{text:?}");
        assert!(iff.branches().all(|(_, b)| b.is_some()), "{text:?}");
    }
}

#[test]
fn a_policy_action_is_one_of_its_three_words() {
    let text = "table T {\n    policy delete = true\n    policy write = ok\n}\n";
    let shape = "PROGRAM[ITEM[TABLE_DECL[TABLE_KW UPPER L_BRACE \
                 POLICY_DECL[POLICY_KW LOWER EQ TRUE_KW] NEWLINE \
                 POLICY_DECL[POLICY_KW LOWER EQ LOWER] NEWLINE R_BRACE]] NEWLINE EOF]";
    let root = common::root(text, shape);
    let actions: Vec<String> = root
        .descendants()
        .filter_map(PolicyDecl::cast)
        .map(|p| tok(p.action()))
        .collect();
    assert_eq!(actions, ["", "write"], "`delete` is not an action of §3.3");
}

#[test]
fn separators_are_read_through_their_holders() {
    let (text, shape) = all_in_one();
    let program = Program::cast(common::root(&text, &shape)).expect("a PROGRAM");
    let seps: Vec<SyntaxKind> = program.separators().map(|s| s.kind()).collect();
    assert_eq!(seps.len(), DECLS.len(), "one NEWLINE after each item");
    assert!(seps.iter().all(|k| *k == SyntaxKind::NEWLINE));
    let table = match decl(find("table")) {
        Declaration::TableDecl(t) => t,
        other => panic!("{other:?}"),
    };
    let iseps: Vec<String> = table.separators().map(|s| s.to_string()).collect();
    assert_eq!(iseps, ["\n"; 6], "the members are separated by line ends");
    // `Sep` and `Isep` accept exactly their tokens.
    for k in SyntaxKind::all() {
        let k = *k;
        assert_eq!(
            Sep::can_cast_kind(k),
            matches!(k, SyntaxKind::NEWLINE | SyntaxKind::SEMICOLON)
        );
        assert_eq!(
            Isep::can_cast_kind(k),
            matches!(k, SyntaxKind::COMMA | SyntaxKind::NEWLINE)
        );
    }
}
