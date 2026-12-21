//! Typed accessors return the right children (plan T-FE-01: "typed AST
//! accessors over the lossless tree"; task text: "for at least one construct
//! of each declaration kind and for precedence-shaped expressions (§3.10)").
//!
//! Each case reads a hand-built tree only through the `ast` module and
//! compares what it finds with the source: one construct of each of the
//! fourteen declaration kinds of §3.2, the expressions of §3.10 (rendered
//! from the accessors as fully parenthesised text, so the nesting the
//! precedence table prescribes is what is compared), statements of §3.5,
//! types of §3.4, patterns of §3.8 and markup of §3.7.

use ryo_syntax::SyntaxKind as K;
use ryo_syntax::ast::*;
use ryo_syntax::tree::{SyntaxElement, SyntaxToken};

use super::fixtures;
use super::support::Fixture;

// ── Helpers ─────────────────────────────────────────────────────────────────

/// The text of an element, without the trivia before it.
fn text(e: &impl AstElement) -> String {
    match e.syntax_element() {
        SyntaxElement::Node(n) => n.text().to_owned(),
        SyntaxElement::Token(t) => t.text().to_owned(),
    }
}

/// The text of an optional element; `∅` when it is missing.
fn ot<E: AstElement>(e: Option<E>) -> String {
    e.map_or_else(|| "∅".to_owned(), |e| text(&e))
}

/// The text of an optional token; `∅` when it is missing.
fn tt(t: Option<SyntaxToken>) -> String {
    ot(t)
}

fn texts<E: AstElement>(it: impl Iterator<Item = E>) -> Vec<String> {
    it.map(|e| text(&e)).collect()
}

fn declarations(f: Fixture) -> Vec<Declaration> {
    let program = Program::cast(f.root()).expect("the root is a program");
    assert_eq!(program.eof().map(|t| t.kind()), Some(K::EOF));
    program.declarations().collect()
}

fn block_statements(b: Option<Block>) -> Vec<Statement> {
    b.expect("a block").statements().collect()
}

/// An expression rendered from its accessors, fully parenthesised: a
/// binary level as `(lhs op rhs)`, a prefix as `(op operand)`, a
/// parenthesised primary as `[inner]`, a lambda as `(head => body)`, a
/// `catch` as `(operand catch handler)`; postfix suffixes as written, with
/// trailing blocks and projections as `{…}` and `.{…}`.
fn sexpr(e: &Expr) -> String {
    let oe = |e: Option<Expr>| e.map_or_else(|| "∅".to_owned(), |e| sexpr(&e));
    let bin = |l: Option<Expr>, op: Option<SyntaxToken>, r: Option<Expr>| {
        format!("({} {} {})", oe(l), tt(op), oe(r))
    };
    match e {
        Expr::Lambda(l) => format!("({} => {})", lambda_head(l.head()), oe(l.body())),
        Expr::CatchExpr(c) => format!("({} catch {})", oe(c.operand()), handler(c.handler())),
        Expr::Coalesce(n) => bin(n.lhs(), n.op(), n.rhs()),
        Expr::OrExpr(n) => bin(n.lhs(), n.op(), n.rhs()),
        Expr::AndExpr(n) => bin(n.lhs(), n.op(), n.rhs()),
        Expr::Compare(n) => match n.pattern() {
            Some(p) => format!("({} {} {})", oe(n.lhs()), tt(n.op()), text(&p)),
            None => bin(n.lhs(), n.op(), n.rhs()),
        },
        Expr::Range(n) => bin(n.lhs(), n.op(), n.rhs()),
        Expr::Additive(n) => bin(n.lhs(), n.op(), n.rhs()),
        Expr::Term(n) => bin(n.lhs(), n.op(), n.rhs()),
        Expr::Unary(u) => format!("({} {})", tt(u.op()), oe(u.operand())),
        Expr::Postfix(p) => {
            let base = oe(p.operand());
            match p.suffix() {
                Some(Suffix::Member { dot, member, .. }) => {
                    format!("{base}{}{}", dot.text(), ot(member))
                }
                Some(Suffix::Call(c)) => {
                    let args: Vec<String> = c.args().map(|a| arg(&a)).collect();
                    format!("{base}({})", args.join(", "))
                }
                Some(Suffix::TrailingBlock(_)) => format!("{base}{{…}}"),
                Some(Suffix::Index(i)) => format!("{base}[{}]", oe(i)),
                Some(Suffix::Projection(_)) => format!("{base}.{{…}}"),
                None => format!("{base}∅"),
            }
        }
        Expr::Primary(p) if p.l_paren().is_some() => format!("[{}]", oe(p.inner())),
        Expr::Primary(p) => format!(".{}", tt(p.case_name())),
        other => text(other),
    }
}

fn arg(a: &Arg) -> String {
    let value = a.value().map_or_else(|| "∅".to_owned(), |v| sexpr(&v));
    match a.label() {
        Some(l) => format!("{}: {value}", l.text()),
        None => value,
    }
}

fn lambda_head(h: Option<LambdaHead>) -> String {
    match h {
        Some(LambdaHead::Lower(t) | LambdaHead::Underscore(t)) => t.text().to_owned(),
        Some(LambdaHead::Node(n)) => {
            let ps: Vec<String> = n
                .params()
                .map(|p| match p {
                    LambdaParam::Lower(t) => t.text().to_owned(),
                    LambdaParam::Node(n) => format!("{}: {}", tt(n.name()), ot(n.ty())),
                })
                .collect();
            format!("({})", ps.join(", "))
        }
        None => "∅".to_owned(),
    }
}

fn handler(h: Option<Handler>) -> String {
    let h = h.expect("a handler");
    match h.binding() {
        Some(b) => format!(
            "{} => {}",
            b.text(),
            h.body().map_or_else(|| "∅".to_owned(), |e| sexpr(&e))
        ),
        None => format!("{{{} arms}}", h.arms().count()),
    }
}

/// The value of a `let` statement.
fn let_value(s: &Statement) -> Expr {
    match s {
        Statement::LetStmt(l) => l.value().expect("a value"),
        Statement::VarStmt(v) => v.value().expect("a value"),
        other => panic!("not a let: {other:?}"),
    }
}

// ── Declarations (§3.2–§3.3) ────────────────────────────────────────────────

#[test]
fn use_declaration() {
    let [Declaration::UseDecl(u)] = &declarations(fixtures::use_decl())[..] else {
        panic!("one use")
    };
    assert_eq!(tt(u.use_kw()), "use");
    assert_eq!(texts(u.path().expect("a path").segments()), ["std", "http"]);
    assert_eq!(tt(u.dot_l_brace()), ".{");
    let names: Vec<(K, String)> = u
        .names()
        .map(|n| (n.syntax().kind(), n.text().to_owned()))
        .collect();
    assert_eq!(
        names,
        [
            (K::LOWER, "get".to_owned()),
            (K::UPPER, "Request".to_owned())
        ]
    );
    assert_eq!(tt(u.r_brace()), "}");
}

#[test]
fn let_declaration_with_documentation_and_visibility() {
    let program = Program::cast(fixtures::let_decl().root()).expect("a program");
    let item = program.items().next().expect("an item");
    assert_eq!(
        texts(item.docs()),
        ["/// The largest page.", "/// Counted from one."]
    );
    assert_eq!(tt(item.visibility()), "pub");
    let Some(Declaration::LetDecl(l)) = item.declaration() else {
        panic!("a let")
    };
    assert_eq!(tt(l.name()), "max_page");
    assert!(matches!(l.ty(), Some(Type::Builtin(b)) if b.text() == "int"));
    assert!(matches!(l.value(), Some(Expr::Literal(Literal::Number(n))) if n.text() == "50"));
    assert_eq!(
        (tt(l.let_kw()), tt(l.colon()), tt(l.eq())),
        ("let".into(), ":".into(), "=".into())
    );
}

#[test]
fn fn_declarations() {
    let ds = declarations(fixtures::fn_decl());
    let [Declaration::FnDecl(add), Declaration::FnDecl(first)] = &ds[..] else {
        panic!("two fns")
    };
    assert_eq!(tt(add.name()), "add");
    assert!(add.type_params().is_none());
    let params: Vec<Param> = add.params().expect("params").params().collect();
    assert_eq!(params.len(), 2);
    assert_eq!(
        (
            tt(params[0].name()),
            ot(params[0].ty()),
            ot(params[0].default())
        ),
        ("a".into(), "int".into(), "∅".into())
    );
    assert_eq!(
        (
            tt(params[1].name()),
            ot(params[1].ty()),
            ot(params[1].default())
        ),
        ("b".into(), "int".into(), "1".into())
    );
    assert_eq!(
        (tt(add.arrow()), ot(add.ret())),
        ("->".into(), "int".into())
    );
    let [Statement::ReturnStmt(r)] = &block_statements(add.body())[..] else {
        panic!("one return")
    };
    assert_eq!(sexpr(&r.value().expect("a value")), "(a + b)");

    assert_eq!(tt(first.name()), "front");
    assert_eq!(
        texts(first.type_params().expect("type params").params()),
        ["E"]
    );
    let p = first
        .params()
        .expect("params")
        .params()
        .next()
        .expect("a param");
    let Some(Type::ListType(list)) = p.ty() else {
        panic!("a list type")
    };
    assert!(matches!(list.element(), Some(Type::Upper(t)) if t.text() == "E"));
    let Some(Type::Node(optional)) = first.ret() else {
        panic!("an optional type")
    };
    assert!(matches!(optional.inner(), Some(Type::Upper(t)) if t.text() == "E"));
    assert_eq!(tt(optional.question()), "?");
    let [Statement::ReturnStmt(r)] = &block_statements(first.body())[..] else {
        panic!("one return")
    };
    let Some(Expr::Postfix(index)) = r.value() else {
        panic!("an index")
    };
    assert_eq!(ot(index.operand()), "es");
    assert_eq!(
        (tt(index.l_brack()), ot(index.index()), tt(index.r_brack())),
        ("[".into(), "0".into(), "]".into())
    );
    assert!(matches!(index.suffix(), Some(Suffix::Index(Some(e))) if text(&e) == "0"));
}

#[test]
fn type_declarations() {
    let ds = declarations(fixtures::type_decl());
    let [Declaration::TypeDecl(user), Declaration::TypeDecl(score)] = &ds[..] else {
        panic!("two types")
    };
    assert_eq!(tt(user.name()), "User");
    assert_eq!(
        texts(user.type_params().expect("type params").params()),
        ["T"]
    );
    assert!(user.aliased().is_none());
    let members: Vec<TypeMember> = user.body().expect("a body").members().collect();
    let [
        TypeMember::Field(name),
        TypeMember::Field(age),
        TypeMember::Spread(spread),
        TypeMember::Invariant(inv),
    ] = &members[..]
    else {
        panic!("field, field, spread, invariant: {members:?}")
    };
    assert_eq!(
        (ot(name.label()), tt(name.question()), ot(name.ty())),
        ("name".into(), "∅".into(), "str".into())
    );
    assert_eq!(
        (
            ot(age.label()),
            tt(age.question()),
            ot(age.ty()),
            ot(age.default())
        ),
        ("age".into(), "?".into(), "int".into(), "0".into())
    );
    assert_eq!(
        (tt(spread.dots()), ot(spread.ty())),
        ("...".into(), "Base".into())
    );
    assert_eq!(sexpr(&inv.condition().expect("a condition")), "(age >= 0)");
    assert_eq!(tt(inv.message()), "\"age must not be negative\"");

    assert_eq!(tt(score.name()), "Score");
    assert!(score.body().is_none());
    let Some(Type::Node(optional)) = score.aliased() else {
        panic!("an optional type")
    };
    let Some(Type::NamedType(named)) = optional.inner() else {
        panic!("a named type")
    };
    assert!(matches!(named.name(), Some(TypeName::Builtin(b)) if b.text() == "int"));
    let args: Vec<RefineArg> = named.refinement().expect("a refinement").args().collect();
    let [RefineArg::RangeSpec(range)] = &args[..] else {
        panic!("a range")
    };
    assert!(matches!(range.lo(), Some(Bound::Number(n)) if n.text() == "0"));
    assert_eq!(
        (tt(range.op()), ot(range.hi())),
        ("..".into(), "100".into())
    );
}

#[test]
fn enum_declarations() {
    let ds = declarations(fixtures::enum_decl());
    let [Declaration::EnumDecl(status), Declaration::EnumDecl(maybe)] = &ds[..] else {
        panic!("two enums")
    };
    assert_eq!(tt(status.name()), "Status");
    let cases: Vec<Case> = status.cases().collect();
    assert_eq!(cases.len(), 2);
    assert_eq!(tt(cases[0].name()), "draft");
    assert!(cases[0].params().is_none());
    assert_eq!(tt(cases[1].name()), "published");
    let ps: Vec<String> = cases[1]
        .params()
        .expect("params")
        .params()
        .map(|p| format!("{}:{}", tt(p.name()), ot(p.ty())))
        .collect();
    assert_eq!(ps, ["at:time"]);
    assert_eq!(
        texts(maybe.type_params().expect("type params").params()),
        ["T"]
    );
    assert_eq!(
        maybe.cases().map(|c| tt(c.name())).collect::<Vec<_>>(),
        ["none", "some"]
    );
}

#[test]
fn error_declarations() {
    let ds = declarations(fixtures::error_decl());
    let [Declaration::ErrorDecl(nf), Declaration::ErrorDecl(gone)] = &ds[..] else {
        panic!("two errors")
    };
    assert_eq!(
        (tt(nf.name()), tt(nf.status())),
        ("NotFound".into(), "404".into())
    );
    assert_eq!(
        nf.params()
            .expect("params")
            .params()
            .map(|p| tt(p.name()))
            .collect::<Vec<_>>(),
        ["what"]
    );
    assert_eq!(
        (tt(gone.name()), tt(gone.status()), tt(gone.arrow())),
        ("Gone".into(), "410".into(), "->".into())
    );
    assert!(gone.params().is_none());
}

#[test]
fn table_declaration() {
    let [Declaration::TableDecl(t)] = &declarations(fixtures::table_decl())[..] else {
        panic!("a table")
    };
    assert_eq!(
        (tt(t.name()), tt(t.as_kw()), tt(t.stored_name())),
        ("Post".into(), "as".into(), "\"posts\"".into())
    );
    let members: Vec<TableMember> = t.members().collect();
    assert_eq!(members.len(), 8, "{members:?}");
    let column = |i: usize| match &members[i] {
        TableMember::Column(c) => c.clone(),
        other => panic!("member {i} is {other:?}"),
    };
    let mods = |c: &Column| -> Vec<String> {
        c.mods()
            .map(|m| match m {
                ColumnMod::Key(t) | ColumnMod::Unique(t) | ColumnMod::Cascade(t) => {
                    t.text().to_owned()
                }
                ColumnMod::Node(n) if n.via_kw().is_some() => format!("via {}", tt(n.target())),
                ColumnMod::Node(n) => format!("as {}", tt(n.stored_name())),
            })
            .collect()
    };
    let id = column(0);
    assert_eq!((ot(id.label()), ot(id.ty())), ("id".into(), "id".into()));
    assert_eq!(mods(&id), ["key"]);
    assert_eq!(mods(&column(1)), ["unique"]);
    let author = column(2);
    assert_eq!(ot(author.ty()), "User");
    assert_eq!(mods(&author), ["via author_id", "cascade"]);
    let slug = column(3);
    assert_eq!(ot(slug.default()), "\"\"");
    assert_eq!(mods(&slug), ["as \"post_slug\""]);
    let TableMember::IndexDecl(index) = &members[4] else {
        panic!("an index")
    };
    assert_eq!(texts(index.columns()), ["title", "slug"]);
    let TableMember::UniqueDecl(unique) = &members[5] else {
        panic!("a unique")
    };
    assert_eq!(texts(unique.columns()), ["author", "slug"]);
    let TableMember::PolicyDecl(policy) = &members[6] else {
        panic!("a policy")
    };
    assert_eq!(tt(policy.action()), "read");
    assert!(matches!(
        policy.condition(),
        Some(Expr::Literal(Literal::True(_)))
    ));
    let TableMember::Invariant(inv) = &members[7] else {
        panic!("an invariant")
    };
    assert_eq!(
        sexpr(&inv.condition().expect("a condition")),
        "(title != \"\")"
    );
}

#[test]
fn route_declarations() {
    let ds = declarations(fixtures::route_decl());
    let [
        Declaration::RouteDecl(get),
        Declaration::RouteDecl(post),
        Declaration::RouteDecl(ws),
    ] = &ds[..]
    else {
        panic!("three routes")
    };
    assert_eq!(get.verb().map(|v| v.syntax().kind()), Some(K::GET_KW));
    assert_eq!(tt(get.path()), "\"/posts/{id}\"");
    let params: Vec<RouteParam> = get.params().expect("params").params().collect();
    assert_eq!(params.len(), 2);
    assert_eq!(
        (
            tt(params[0].name()),
            ot(params[0].ty()),
            tt(params[0].in_kw())
        ),
        ("id".into(), "int".into(), "∅".into())
    );
    assert_eq!(
        (
            tt(params[1].name()),
            tt(params[1].in_kw()),
            ot(params[1].source()),
            ot(params[1].default())
        ),
        ("page".into(), "in".into(), "query".into(), "1".into())
    );
    let options = get.options().expect("options").record().expect("a record");
    assert_eq!(texts(options.entries()), ["auth: true"]);
    assert_eq!(tt(get.fat_arrow()), "=>");
    assert_eq!(
        texts(get.handler().expect("a handler").segments()),
        ["posts", "show"]
    );
    assert!(get.body().is_none());

    assert_eq!(post.verb().map(|v| v.syntax().kind()), Some(K::POST_KW));
    assert!(post.handler().is_none());
    let stmts = block_statements(post.body());
    let [Statement::LetStmt(l), Statement::ReturnStmt(r)] = &stmts[..] else {
        panic!("let, return")
    };
    assert!(matches!(l.binding(), Some(Binding::Lower(t)) if t.text() == "post"));
    assert_eq!(sexpr(&l.value().expect("a value")), "create(form)");
    assert_eq!(ot(r.value()), "post");

    assert_eq!(ws.verb().map(|v| v.syntax().kind()), Some(K::WS_KW));
    let [Statement::Expr(e)] = &block_statements(ws.body())[..] else {
        panic!("one expression")
    };
    assert_eq!(sexpr(e), "serve(socket)");
}

#[test]
fn group_declaration() {
    let [Declaration::GroupDecl(g)] = &declarations(fixtures::group_decl())[..] else {
        panic!("a group")
    };
    assert_eq!(tt(g.path()), "\"/admin\"");
    assert_eq!(
        texts(
            g.options()
                .expect("options")
                .record()
                .expect("a record")
                .entries()
        ),
        ["role: \"admin\""]
    );
    let members: Vec<GroupMember> = g.members().collect();
    let [
        GroupMember::RequireStmt(req),
        GroupMember::RouteDecl(home),
        GroupMember::GroupDecl(users),
    ] = &members[..]
    else {
        panic!("require, route, group: {members:?}")
    };
    assert_eq!(
        sexpr(&req.condition().expect("a condition")),
        "is_admin(user)"
    );
    assert_eq!(
        texts(home.handler().expect("a handler").segments()),
        ["admin", "home"]
    );
    assert_eq!(tt(users.path()), "\"/users\"");
    let inner: Vec<GroupMember> = users.members().collect();
    let [GroupMember::RouteDecl(remove)] = &inner[..] else {
        panic!("one route")
    };
    assert_eq!(remove.verb().map(|v| v.syntax().kind()), Some(K::DELETE_KW));
    assert_eq!(tt(remove.path()), "\"/{id}\"");
}

#[test]
fn context_declaration() {
    let [Declaration::ContextDecl(c)] = &declarations(fixtures::context_decl())[..] else {
        panic!("a context")
    };
    assert_eq!(tt(c.name()), "user");
    let Some(Type::Node(optional)) = c.ty() else {
        panic!("an optional type")
    };
    assert_eq!(
        (ot(optional.inner()), tt(optional.question())),
        ("User".into(), "?".into())
    );
    let [Statement::ReturnStmt(r)] = &block_statements(c.body())[..] else {
        panic!("one return")
    };
    let Some(Expr::Postfix(p)) = r.value() else {
        panic!("a member")
    };
    let Some(Suffix::Member { dot, safe, member }) = p.suffix() else {
        panic!("a member suffix")
    };
    assert_eq!(
        (dot.text(), safe, ot(member)),
        (".", false, "user".to_owned())
    );
}

#[test]
fn job_declaration() {
    let [Declaration::JobDecl(j)] = &declarations(fixtures::job_decl())[..] else {
        panic!("a job")
    };
    assert_eq!(tt(j.name()), "send_digest");
    assert_eq!(
        j.params()
            .expect("params")
            .params()
            .map(|p| tt(p.name()))
            .collect::<Vec<_>>(),
        ["user", "day"]
    );
    let entries: Vec<RecEntry> = j
        .options()
        .expect("options")
        .record()
        .expect("a record")
        .entries()
        .collect();
    assert_eq!(entries.len(), 2);
    let RecEntry::Node(every) = &entries[1] else {
        panic!("a labelled entry")
    };
    assert_eq!(ot(every.label()), "every");
    assert!(
        matches!(every.value(), Some(Expr::Literal(Literal::Number(n))) if n.syntax().kind() == K::DURATION)
    );
    let stmts = block_statements(j.body());
    let [
        Statement::DeferStmt(defer),
        Statement::ParallelStmt(parallel),
    ] = &stmts[..]
    else {
        panic!("defer, parallel")
    };
    assert_eq!(
        sexpr(&defer.expr().expect("an expression")),
        "log(\"sent\")"
    );
    let [Statement::Expr(e)] = &block_statements(parallel.body())[..] else {
        panic!("one expression")
    };
    assert_eq!(sexpr(e), "notify(user)");
}

#[test]
fn on_declarations() {
    let ds = declarations(fixtures::on_decl());
    let [Declaration::OnDecl(paid), Declaration::OnDecl(refunded)] = &ds[..] else {
        panic!("two handlers")
    };
    let Some(QualUpper::Node(event)) = paid.event() else {
        panic!("a qualified event")
    };
    assert_eq!(
        (texts(event.qualifiers()), tt(event.name())),
        (vec!["billing".to_owned()], "Paid".to_owned())
    );
    assert_eq!(tt(paid.binding()), "event");
    assert!(paid.handler().is_none());
    assert_eq!(block_statements(paid.body()).len(), 1);
    assert!(matches!(refunded.event(), Some(QualUpper::Upper(t)) if t.text() == "Refunded"));
    assert!(refunded.binding().is_none() && refunded.body().is_none());
    assert_eq!(
        texts(refunded.handler().expect("a handler").segments()),
        ["billing", "refund"]
    );
}

#[test]
fn client_declaration() {
    let [Declaration::ClientDecl(c)] = &declarations(fixtures::client_decl())[..] else {
        panic!("a client")
    };
    assert_eq!(tt(c.name()), "github");
    assert_eq!(
        c.options()
            .expect("options")
            .record()
            .expect("a record")
            .entries()
            .count(),
        1
    );
    let fns: Vec<ClientFn> = c.fns().collect();
    assert_eq!(fns.len(), 2);
    assert_eq!(tt(fns[0].name()), "user");
    assert_eq!(fns[0].verb().map(|v| v.syntax().kind()), Some(K::GET_KW));
    assert_eq!(
        (ot(fns[0].ret()), tt(fns[0].eq()), tt(fns[0].path())),
        ("GitUser".into(), "=".into(), "\"/users/{name}\"".into())
    );
    assert!(fns[0].options().is_none());
    assert_eq!(fns[1].verb().map(|v| v.syntax().kind()), Some(K::PUT_KW));
    assert!(fns[1].ret().is_none());
    assert_eq!(
        texts(
            fns[1]
                .options()
                .expect("options")
                .record()
                .expect("a record")
                .entries()
        ),
        ["auth: true"]
    );
}

#[test]
fn test_declaration() {
    let [Declaration::TestDecl(t)] = &declarations(fixtures::test_decl())[..] else {
        panic!("a test")
    };
    assert_eq!(tt(t.name()), "\"adds two numbers\"");
    let [Statement::RequireStmt(r)] = &block_statements(t.body())[..] else {
        panic!("one require")
    };
    assert_eq!(
        sexpr(&r.condition().expect("a condition")),
        "(add(1, 2) == 3)"
    );
    assert!(r.else_kw().is_none());
}

#[test]
fn every_declaration_kind_is_covered() {
    let mut kinds: Vec<K> = fixtures::declarations()
        .into_iter()
        .flat_map(declarations)
        .map(|d| match d.syntax_element() {
            SyntaxElement::Node(n) => n.kind(),
            SyntaxElement::Token(t) => t.kind(),
        })
        .collect();
    kinds.dedup();
    assert_eq!(
        kinds,
        [
            K::USE_DECL,
            K::LET_DECL,
            K::FN_DECL,
            K::TYPE_DECL,
            K::ENUM_DECL,
            K::ERROR_DECL,
            K::TABLE_DECL,
            K::ROUTE_DECL,
            K::GROUP_DECL,
            K::CONTEXT_DECL,
            K::JOB_DECL,
            K::ON_DECL,
            K::CLIENT_DECL,
            K::TEST_DECL
        ]
    );
}

// ── Statements and expressions (§3.5, §3.6, §3.10) ──────────────────────────

fn statements() -> Vec<Statement> {
    let [Declaration::FnDecl(f)] = &declarations(fixtures::statements())[..] else {
        panic!("one fn")
    };
    block_statements(f.body())
}

#[test]
fn binary_levels_nest_by_the_precedence_table() {
    let s = statements();
    assert_eq!(s.len(), 20);
    // Level 7 over level 8 over prefix, left-associative.
    assert_eq!(sexpr(&let_value(&s[0])), "((a + (b * c)) - ((- a) % 2))");
    // Level 3 over 4 over 5; `!` binds tighter than `&&`; `in` is level 5.
    assert_eq!(
        sexpr(&let_value(&s[1])),
        "(((! ok) && (a < b)) || (c in xs))"
    );
    assert_eq!(sexpr(&let_value(&s[3])), "(a ..< b)");
    // `??` associates to the right.
    assert_eq!(sexpr(&let_value(&s[6])), "(a ?? (b ?? c))");
}

#[test]
fn a_catch_stays_in_a_lambda_body_and_a_throw_binds_tighter_than_coalesce() {
    let s = statements();
    // §3.10, levels 0 and 1: the lambda's body takes the catch with it.
    assert_eq!(
        sexpr(&let_value(&s[4])),
        "((sku, qty) => (quote(sku, qty) catch err => (qty * list_price)))"
    );
    // §3.10, level 2 and the prefixes: `throw` applies to the call after
    // `??`, and the member call on the left is one operand.
    assert_eq!(
        sexpr(&let_value(&s[5])),
        "(store.carts.find(owner) ?? (throw Denied(\"cart\", owner)))"
    );
    let Expr::Coalesce(c) = let_value(&s[5]) else {
        panic!("a coalesce")
    };
    let Some(Expr::Postfix(call)) = c.lhs() else {
        panic!("a call")
    };
    assert!(matches!(call.suffix(), Some(Suffix::Call(_))));
    let Some(Expr::Postfix(member)) = call.operand() else {
        panic!("a member")
    };
    assert!(
        matches!(member.member(), Some(m) if m.text() == "find" && m.syntax().kind() == K::LOWER)
    );
    let Some(Expr::Postfix(receiver)) = member.operand() else {
        panic!("a member")
    };
    assert!(matches!(receiver.member(), Some(m) if m.text() == "carts"));
}

#[test]
fn postfix_chains_assignments_and_lambdas() {
    let s = statements();
    let Statement::AssignStmt(a) = &s[2] else {
        panic!("an assignment")
    };
    assert!(matches!(a.place(), Some(Place::Lower(t)) if t.text() == "total"));
    assert_eq!(ot(a.op()), "+=");
    assert_eq!(sexpr(&a.value().expect("a value")), "([(a + b)] * c)");

    let w = let_value(&s[7]);
    assert_eq!(sexpr(&w), "xs?.first.{…}");
    let Expr::Postfix(p) = w else {
        panic!("a projection")
    };
    let Some(Suffix::Projection(proj)) = p.suffix() else {
        panic!("a projection")
    };
    let entries: Vec<ProjEntry> = proj.entries().collect();
    let [ProjEntry::Label(name), ProjEntry::Node(total)] = &entries[..] else {
        panic!("label, entry: {entries:?}")
    };
    assert_eq!(name.text(), "name");
    assert_eq!(
        (ot(total.label()), ot(total.value())),
        ("total".into(), "a".into())
    );
    let Some(Expr::Postfix(safe)) = p.operand() else {
        panic!("a safe member")
    };
    assert!(matches!(
        safe.suffix(),
        Some(Suffix::Member { safe: true, .. })
    ));
    assert_eq!(tt(safe.safe_dot()), "?.");

    assert_eq!(sexpr(&let_value(&s[8])), "((x: int, y) => (x * y))");
    let Statement::Expr(call) = &s[9] else {
        panic!("a call")
    };
    assert_eq!(sexpr(call), "send(to: user, \"hi\")");

    let Expr::RecordLit(rec) = let_value(&s[10]) else {
        panic!("a record")
    };
    let entries: Vec<RecEntry> = rec.entries().collect();
    let [
        RecEntry::Node(spread),
        RecEntry::Lower(name),
        RecEntry::Node(age),
    ] = &entries[..]
    else {
        panic!("spread, name, entry: {entries:?}")
    };
    assert_eq!(
        (tt(spread.dots()), ot(spread.spread())),
        ("...".into(), "base".into())
    );
    assert_eq!(name.text(), "name");
    assert_eq!(
        (ot(age.label()), ot(age.value())),
        ("age".into(), "3".into())
    );

    let q = let_value(&s[11]);
    assert_eq!(sexpr(&q), "(load() catch {2 arms})");
    let Expr::CatchExpr(c) = q else {
        panic!("a catch")
    };
    let arms: Vec<Arm> = c.handler().expect("a handler").arms().collect();
    let pats: Vec<String> = arms.iter().map(|a| ot(a.pattern())).collect();
    assert_eq!(pats, ["NotFound", ".timeout"]);
    assert_eq!(ot(arms[0].body()), "null");

    let Statement::ReturnStmt(r) = &s[19] else {
        panic!("a return")
    };
    let v = r.value().expect("a value");
    assert_eq!(sexpr(&v), "(xs[0] == items.map{…}.len)");
    let Expr::Compare(cmp) = v else {
        panic!("a comparison")
    };
    let Some(Expr::Postfix(len)) = cmp.rhs() else {
        panic!(".len")
    };
    let Some(Expr::Postfix(map)) = len.operand() else {
        panic!("a trailing block")
    };
    let Some(Suffix::TrailingBlock(tb)) = map.suffix() else {
        panic!("a trailing block")
    };
    assert_eq!(texts(tb.params().expect("block params").params()), ["x"]);
    assert_eq!(tt(tb.fat_arrow()), "=>");
    let [Statement::Expr(body)] = &tb.statements().collect::<Vec<_>>()[..] else {
        panic!("one statement")
    };
    assert_eq!(sexpr(body), "(x + 1)");
}

#[test]
fn control_flow_and_literals() {
    let s = statements();
    let Statement::ForStmt(f) = &s[12] else {
        panic!("a for")
    };
    assert_eq!(
        (tt(f.first()), tt(f.comma()), tt(f.second())),
        ("i".into(), ",".into(), "x".into())
    );
    assert_eq!(ot(f.iterable().and_then(|h| h.expr())), "xs");
    let [Statement::Expr(Expr::IfExpr(i))] = &block_statements(f.body())[..] else {
        panic!("one if")
    };
    let branches: Vec<(String, Vec<Statement>)> = i
        .branches()
        .map(|(h, b)| (sexpr(&h.expr().expect("a head")), block_statements(b)))
        .collect();
    assert_eq!(branches.len(), 2);
    assert_eq!(branches[0].0, "(x is .some)");
    assert!(matches!(&branches[0].1[..], [Statement::Continue(_)]));
    assert_eq!(branches[1].0, "(x == 0)");
    assert!(matches!(&branches[1].1[..], [Statement::Break(_)]));
    let [Statement::AssignStmt(a)] = &block_statements(i.else_block())[..] else {
        panic!("an assignment")
    };
    let Some(Place::Node(place)) = a.place() else {
        panic!("a place with a field")
    };
    assert_eq!(tt(place.root()), "r");
    assert!(matches!(&place.segments()[..], [PlaceSegment::Field(Some(l))] if l.text() == "count"));

    let Statement::WhileStmt(w) = &s[13] else {
        panic!("a while")
    };
    assert_eq!(ot(w.condition().and_then(|h| h.expr())), "ok");
    let [Statement::AssignStmt(a)] = &block_statements(w.body())[..] else {
        panic!("an assignment")
    };
    assert!(matches!(a.value(), Some(Expr::Literal(Literal::False(_)))));

    let Expr::MapLit(empty) = let_value(&s[14]) else {
        panic!("a map")
    };
    assert_eq!(
        (tt(empty.colon()), empty.entries().count()),
        (":".into(), 0)
    );
    let Expr::ListLit(list) = let_value(&s[15]) else {
        panic!("a list")
    };
    let kinds: Vec<K> = list
        .elements()
        .map(|e| match e {
            Expr::Literal(Literal::Number(n)) => n.syntax().kind(),
            other => panic!("not a number: {other:?}"),
        })
        .collect();
    assert_eq!(kinds, [K::INT, K::DECIMAL, K::FLOAT, K::SIZE, K::DURATION]);
    let Expr::MapLit(map) = let_value(&s[16]) else {
        panic!("a map")
    };
    let entries: Vec<(String, String)> = map
        .entries()
        .map(|e| (ot(e.key()), ot(e.value())))
        .collect();
    assert_eq!(
        entries,
        [("\"a\"".into(), "1".into()), ("\"b\"".into(), "2".into())]
    );
    assert!(map.colon().is_none(), "the colon of `[:]` only");

    let Statement::LetStmt(rec) = &s[17] else {
        panic!("a let")
    };
    let Some(Binding::Node(b)) = rec.binding() else {
        panic!("a record binding")
    };
    let fields: Vec<String> = b
        .fields()
        .map(|f| {
            format!(
                "{}{}",
                ot(f.label()),
                f.binding()
                    .map(|t| format!(":{}", t.text()))
                    .unwrap_or_default()
            )
        })
        .collect();
    assert_eq!(fields, ["name", "age:years"]);
    let Statement::LetStmt(list) = &s[18] else {
        panic!("a let")
    };
    let Some(Binding::Node(b)) = list.binding() else {
        panic!("a list binding")
    };
    assert_eq!(
        (texts(b.names()), tt(b.dots()), tt(b.rest())),
        (vec!["head".to_owned()], "...".to_owned(), "tail".to_owned())
    );
    assert!(b.l_brace().is_none());
}

// ── Types (§3.4) ────────────────────────────────────────────────────────────

#[test]
fn types_of_every_form() {
    let [Declaration::TypeDecl(t)] = &declarations(fixtures::types())[..] else {
        panic!("a type")
    };
    let Some(Type::RecordType(rec)) = t.aliased() else {
        panic!("a record type")
    };
    let fields: Vec<Field> = rec.fields().collect();
    assert_eq!(
        fields.iter().map(|f| ot(f.label())).collect::<Vec<_>>(),
        ["a", "b", "c", "d", "e", "f", "g"]
    );
    let ty = |i: usize| fields[i].ty().expect("a type");

    let Type::Node(opt) = ty(0) else {
        panic!("an optional")
    };
    let Some(Type::NamedType(map)) = opt.inner() else {
        panic!("map<…>")
    };
    assert!(matches!(map.name(), Some(TypeName::Builtin(b)) if b.text() == "map"));
    let args: Vec<Type> = map.args().expect("type args").args().collect();
    assert!(
        matches!(&args[..], [Type::Builtin(s), Type::ListType(l)] if s.text() == "str" && ot(l.element()) == "int")
    );

    let Type::FnType(f) = ty(1) else {
        panic!("a function type")
    };
    assert_eq!(
        (texts(f.params()), ot(f.ret())),
        (vec!["int".to_owned(), "str".to_owned()], "bool".to_owned())
    );

    let Type::NamedType(user) = ty(2) else {
        panic!("a projected type")
    };
    assert!(matches!(user.name(), Some(TypeName::Upper(u)) if u.text() == "User"));
    let entries: Vec<Tproj> = user.projection().expect("a projection").entries().collect();
    let [
        Tproj::Label(name),
        Tproj::Node(address),
        Tproj::Node(spread),
    ] = &entries[..]
    else {
        panic!("{entries:?}")
    };
    assert_eq!(name.text(), "name");
    assert_eq!(
        (ot(address.label()), tt(address.question())),
        ("address".into(), "?".into())
    );
    assert_eq!(
        texts(address.projection().expect("a nested projection").entries()),
        ["city"]
    );
    assert_eq!(
        (tt(spread.dots()), ot(spread.spread())),
        ("...".into(), "Base".into())
    );

    let Type::ListType(list) = ty(3) else {
        panic!("a refined list")
    };
    assert_eq!(ot(list.element()), "str");
    assert!(
        matches!(&list.refinement().expect("a refinement").args().collect::<Vec<_>>()[..], [RefineArg::RangeSpec(r)] if text(r) == "1..10")
    );

    let Type::NamedType(s) = ty(4) else {
        panic!("a refined str")
    };
    let args: Vec<RefineArg> = s.refinement().expect("a refinement").args().collect();
    let [RefineArg::Regex(re), RefineArg::Node(max)] = &args[..] else {
        panic!("{args:?}")
    };
    assert_eq!(re.text(), "re\"^[a-z]+$\"");
    assert_eq!(
        (tt(max.name()), ot(max.value())),
        ("max".into(), "3".into())
    );

    let Type::TypeAtom(atom) = ty(5) else {
        panic!("a parenthesised type")
    };
    assert_eq!(ot(atom.inner()), "int");

    let Type::NamedType(d) = ty(6) else {
        panic!("a refined decimal")
    };
    let [RefineArg::RangeSpec(r)] = &d
        .refinement()
        .expect("a refinement")
        .args()
        .collect::<Vec<_>>()[..]
    else {
        panic!("a range")
    };
    let Some(Bound::Node(lo)) = r.lo() else {
        panic!("a negative bound")
    };
    assert_eq!(
        (tt(lo.minus()), ot(lo.number())),
        ("-".into(), "1.5".into())
    );
    assert!(r.hi().is_none());
}

// ── Patterns (§3.8) ─────────────────────────────────────────────────────────

#[test]
fn match_arms_and_patterns_of_every_form() {
    let [Declaration::FnDecl(f)] = &declarations(fixtures::matching())[..] else {
        panic!("a fn")
    };
    let [Statement::ReturnStmt(r)] = &block_statements(f.body())[..] else {
        panic!("a return")
    };
    let Some(Expr::MatchExpr(m)) = r.value() else {
        panic!("a match")
    };
    assert_eq!(ot(m.scrutinee().and_then(|h| h.expr())), "s");
    let arms: Vec<Arm> = m.arms().collect();
    assert_eq!(arms.len(), 6);
    let alts = |i: usize| {
        arms[i]
            .pattern()
            .expect("a pattern")
            .alts()
            .collect::<Vec<Alt>>()
    };

    let [Alt::Node(circle)] = &alts(0)[..] else {
        panic!("a case")
    };
    assert_eq!(
        (tt(circle.dot()), tt(circle.case_name())),
        (".".into(), "circle".into())
    );
    assert_eq!(texts(circle.fields().expect("fields").fields()), ["r"]);
    assert_eq!(sexpr(&arms[0].guard().expect("a guard")), "(r > 10.0)");
    assert_eq!(ot(arms[0].body()), "\"big circle\"");

    let [Alt::Node(square), Alt::Node(point)] = &alts(1)[..] else {
        panic!("two alternatives")
    };
    let Some(QualUpper::Node(ctor)) = square.constructor() else {
        panic!("a qualified constructor")
    };
    assert_eq!(
        (texts(ctor.qualifiers()), tt(ctor.name())),
        (vec!["geo".to_owned()], "Square".to_owned())
    );
    let fps: Vec<FieldPat> = square.fields().expect("fields").fields().collect();
    let [FieldPat::Node(side)] = &fps[..] else {
        panic!("a field pattern")
    };
    assert_eq!(
        (ot(side.label()), ot(side.pattern())),
        ("side".into(), "0".into())
    );
    assert_eq!(tt(point.case_name()), "point");

    let [Alt::Node(list)] = &alts(2)[..] else {
        panic!("a list pattern")
    };
    let pats = list.list().expect("list patterns");
    assert_eq!(texts(pats.patterns()), ["first"]);
    let rest = pats.rest().expect("a rest");
    assert_eq!(
        (tt(rest.dots()), tt(rest.name())),
        ("...".into(), "rest".into())
    );
    let Some(Expr::Literal(Literal::Template(tpl))) = arms[2].body() else {
        panic!("a string with a hole")
    };
    let parts: Vec<String> = tpl
        .parts()
        .map(|p| match p {
            TemplatePart::Text(t) => t.text().to_owned(),
            TemplatePart::Hole(h) => format!(
                "{{{}}}",
                h.expr().map_or_else(|| "∅".to_owned(), |e| sexpr(&e))
            ),
        })
        .collect();
    assert_eq!(parts, ["list of ", "{rest.count()}"]);

    let [Alt::Node(rec)] = &alts(3)[..] else {
        panic!("a record pattern")
    };
    let fps: Vec<String> = rec.record_fields().map(|f| text(&f)).collect();
    assert_eq!(fps, ["x", "y: 0"]);
    assert!(matches!(
        arms[3].body(),
        Some(Expr::Literal(Literal::RawString(_)))
    ));

    let [Alt::PatRange(range)] = &alts(4)[..] else {
        panic!("a range pattern")
    };
    assert_eq!(
        (
            tt(range.lo_minus()),
            ot(range.lo()),
            tt(range.op()),
            tt(range.hi_minus()),
            ot(range.hi())
        ),
        ("-".into(), "5".into(), "..<".into(), "∅".into(), "0".into())
    );
    assert!(matches!(&alts(5)[..], [Alt::Underscore(_)]));
}

// ── Markup (§3.7) ───────────────────────────────────────────────────────────

fn element(c: &Child) -> Element {
    match c {
        Child::Markup(Markup::Element(e)) => e.clone(),
        other => panic!("not an element: {other:?}"),
    }
}

#[test]
fn markup_elements_attributes_children_and_content() {
    let [Declaration::FnDecl(card)] = &declarations(fixtures::component())[..] else {
        panic!("a component")
    };
    assert_eq!(
        card.name().map(|t| t.kind()),
        Some(K::UPPER),
        "a component's name is an UPPER"
    );
    let [Statement::Expr(Expr::Markup(Markup::Element(section)))] =
        &block_statements(card.body())[..]
    else {
        panic!("one element")
    };
    assert!(matches!(section.name(), Some(TagName::HtmlName(t)) if t.text() == "section"));
    assert!(matches!(section.end_name(), Some(TagName::HtmlName(t)) if t.text() == "section"));
    assert_eq!(
        (
            tt(section.tag_end()),
            tt(section.end_tag_start()),
            tt(section.end_tag_end())
        ),
        (">".into(), "</".into(), ">".into())
    );
    assert!(section.self_close().is_none() && section.raw_text().is_none());

    let attrs: Vec<AttributeNode> = section
        .attributes()
        .map(|a| match a {
            Attribute::Node(n) => n,
            Attribute::AttrName(t) => panic!("a bare attribute {t:?}"),
        })
        .collect();
    assert_eq!(
        attrs.iter().map(|a| tt(a.name())).collect::<Vec<_>>(),
        ["class", "title", "data-id"]
    );
    assert_eq!(tt(attrs[0].string()), "\"card\"");
    let title = attrs[1].template().expect("a string with a hole");
    assert_eq!(title.parts().count(), 3);
    assert_eq!(ot(attrs[2].hole().and_then(|h| h.expr())), "title");

    let children: Vec<Child> = section.children().collect();
    let shape: Vec<&str> = children
        .iter()
        .map(|c| match c {
            Child::Text(_) => "text",
            Child::Hole(_) => "hole",
            Child::Markup(Markup::Element(_)) => "element",
            Child::Markup(Markup::Fragment(_)) => "fragment",
            Child::Comment(_) => "comment",
        })
        .collect();
    assert_eq!(
        shape,
        [
            "text", "element", "text", "element", "text", "element", "text", "element", "text",
            "fragment", "text", "element", "text", "comment", "text"
        ]
    );
    let h2 = element(&children[1]);
    assert!(
        matches!(&h2.children().collect::<Vec<_>>()[..], [Child::Hole(h)] if ot(h.expr()) == "title")
    );
    let ul = element(&children[3]);
    let [Child::Hole(h)] = &ul.children().collect::<Vec<_>>()[..] else {
        panic!("one hole")
    };
    assert!(
        h.expr().is_none(),
        "a hole holding a `for` has no expression"
    );
    assert_eq!(tt(h.for_stmt().and_then(|f| f.first())), "item");
    let br = element(&children[5]);
    assert_eq!(
        (
            tt(br.tag_end()),
            br.children().count(),
            tt(br.end_tag_start())
        ),
        (">".into(), 0, "∅".into())
    );
    let icon = element(&children[7]);
    let Some(TagName::Node(name)) = icon.name() else {
        panic!("a component tag name")
    };
    assert_eq!(
        (texts(name.qualifiers()), tt(name.name())),
        (vec!["ui".to_owned()], "Icon".to_owned())
    );
    assert_eq!(
        (tt(icon.self_close()), tt(icon.tag_end())),
        ("/>".into(), "∅".into())
    );
    let Child::Markup(Markup::Fragment(frag)) = &children[9] else {
        panic!("a fragment")
    };
    assert_eq!(
        (tt(frag.open()), tt(frag.close())),
        ("<>".into(), "</>".into())
    );
    assert!(
        matches!(&frag.children().collect::<Vec<_>>()[..], [Child::Text(t)] if t.text() == "Grüße &amp; 世界 👋")
    );
    let script = element(&children[11]);
    assert_eq!(tt(script.raw_text()), "if (a < b) { go() }");
    assert_eq!(script.children().count(), 0, "raw text is no child");
    let Child::Comment(c) = &children[13] else {
        panic!("a comment")
    };
    assert_eq!(c.text(), "<!-- note -->");
}
