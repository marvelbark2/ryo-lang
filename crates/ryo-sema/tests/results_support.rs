//! Whole programs with bodies, from Ryo text, for the tests of results and of
//! links.
//!
//! `routes_support` reads the declarations over the real library and leaves
//! an error node in every body. What follows stands for the checker of bodies
//! as far as these tests need it: it gives each expression the type that it
//! has by itself, or the one that is expected where it stands, and keeps the
//! promises on which the two passes rest:
//!
//! - a string where a `Path` or a `Url` is expected is a literal of that type,
//!   and where both would do, its first character decides;
//! - at a result position of a route each value keeps its own type, and what
//!   branches there has the type that its ends share, or else `Response`;
//! - an `if` without `else` is `void` if its branch yields nothing, and `T?`
//!   if it yields a `T`.
//!
//! What it does not know is a mistake of the test, and it panics. Whatever it
//! makes is checked by the verifier.

#![forbid(unsafe_code)]
#![allow(dead_code, reason = "each test program uses a part of it")]

#[path = "routes_support.rs"]
mod routes_support;

use routes_support::draft;
use ryo_base::{Diagnostic, FileId, Span, Symbol, TextRange};
use ryo_sema::calls::library::library_def;
use ryo_sema::hir::{
    Arg, ArgParam, ArgValue, Arm, Attr, BinaryOp, Block, Body, BodyBuilder, BodyId, BodyKind,
    BodyOwner, Call, CallForm, Callee, Child, ClientDecl, ContextDecl, Conversion, DefKind, Edit,
    Element, ExprId, ExprKind, Handler, HeaderRef, Implementation, JobDecl, LibraryEntry,
    LinkTarget, Literal, LiteralKind, LocalId, LocalOrigin, LogicOp, NameRef, Node, OnDecl,
    Otherwise, Parent, PatKind, PatLiteral, Program, ProgramBuilder, ProjectEntry, RecordEntry,
    SiteKind, StmtId, StmtKind, Target, Template, TemplateKind, TemplatePart, TestDecl, Text,
    UnaryOp, Verb, WalkEvent,
};
use ryo_sema::ty::{
    Contents, DefId, EntryRef, Field, LibraryPart, Name, Param, ParamDefault, ParamForm,
    ParamOwner, Presence, ResultType, Signature, Ty, TyKind, TypeParam, TypeParamDecl, TypeRef,
    Types,
};
use ryo_sema::web::routes::{self, Routes};
use ryo_sema::web::{links, results};
use ryo_syntax::ast::{self, AstElement, AstNode};
use ryo_syntax::kinds::SyntaxKind;
use ryo_syntax::parse;
use ryo_syntax::tree::{SyntaxElement, SyntaxNode, SyntaxToken};
use std::collections::HashMap;

/// A program with its source.
#[derive(Debug, Clone)]
pub struct World {
    pub program: Program,
    pub routes: Routes,
    /// Without the marks.
    pub text: String,
    /// Where the marks stood.
    pub marks: Vec<u32>,
}

/// The entries of the library that bodies can call: the part, the name, which
/// of those with that name, the type parameter, the parameters and the result.
const ENTRIES: &[(&str, &str, u32, &str, &str, &str)] = &[
    (
        "web_response",
        "respond",
        0,
        "T",
        "value: T, status: int = 200",
        "Response",
    ),
    (
        "web_response",
        "created",
        0,
        "T",
        "value: T, location: Path? = null",
        "Response",
    ),
    ("web_response", "no_content", 0, "", "", "Response"),
    (
        "web_response",
        "redirect",
        0,
        "",
        "to: Path, status: int = 303",
        "Response",
    ),
    (
        "web_response",
        "redirect",
        1,
        "",
        "to: Url, status: int = 303",
        "Response",
    ),
    (
        "web_response",
        "text",
        0,
        "",
        "body: str, status: int = 200",
        "Response",
    ),
    (
        "web_response",
        "text",
        1,
        "",
        "source: stream<str>, status: int = 200",
        "Response",
    ),
    ("web_response", "absolute", 0, "", "p: Path", "Url"),
    ("web_response", "Path.parse", 0, "", "text: str", "Path"),
    ("bytes", "from_hex", 0, "", "s: str", "bytes"),
    ("coll", "min", 1, "T", "xs: [T]", "T?"),
    (
        "forms",
        "field_errors",
        0,
        "T",
        "f: Form<T>",
        "[FieldError]",
    ),
    (
        "std.log",
        "info",
        0,
        "T",
        "message: str, data: T? = null",
        "void",
    ),
];

/// What is known of a program before its bodies are written.
#[derive(Default)]
struct Known {
    file: Option<FileId>,
    functions: HashMap<String, (DefId, Signature)>,
    lets: HashMap<String, (DefId, Ty)>,
    tables: HashMap<String, DefId>,
    errors: HashMap<String, DefId>,
    entries: HashMap<String, Vec<(EntryRef, Signature)>>,
    path: Option<Ty>,
    url: Option<Ty>,
    response: Option<Ty>,
    error: Option<Ty>,
}

/// Reads a program of one file, whose bodies are all checked. A `^` is a mark
/// and no part of the text.
pub fn world(source: &str) -> World {
    world_despite(source, &[])
}

/// [`world`] of a program that is refused by these rules before its bodies
/// are looked at.
pub fn world_despite(source: &str, rules: &[&str]) -> World {
    let draft = draft(source);
    assert_eq!(draft.earlier.len(), rules.len(), "{:?}", draft.earlier);
    for (report, rule) in draft.earlier.iter().zip(rules) {
        assert!(report.contains(rule), "{report}");
    }
    let text = source.replace('^', "");
    let mut builder = draft.builder.clone();
    let mut known = Known::default();
    let mine: Vec<(DefId, Span)> = {
        let all = builder.program().defs().iter();
        let own = all.filter(|(_, def)| !matches!(def.parent, Parent::Library(_)));
        own.map(|(id, def)| (id, def.span)).collect()
    };
    let file = mine.first().expect("it has a definition").1.file;
    known.file = Some(file);
    let tree = SyntaxNode::new_root(parse::decl::parse(&text, file).tree);
    let nodes = all_nodes(tree);
    let decls: HashMap<TextRange, ast::Declaration> = nodes
        .iter()
        .filter_map(|node| ast::Declaration::cast_element(node.clone()))
        .map(|decl| (decl.syntax_element().text_range(), decl))
        .collect();
    let decl = |span: Span| decls.get(&span.range).cloned();
    // What is declared without a body until the others have one: `finish` of
    // `routes_support` would give it one that does not fit.
    let nothing = || {
        DefKind::Client(ClientDecl {
            options: Vec::new(),
            functions: Vec::new(),
        })
    };
    let mut generic = Vec::new();
    let mut handlers = Vec::new();
    for &(id, span) in &mine {
        let Some(decl) = decl(span) else { continue };
        if let Some(kind) = late_kind(&mut builder, id, &decl, span, &mine) {
            let kind = match kind {
                DefKind::On(own) => {
                    handlers.push((id, own));
                    nothing()
                }
                kind => kind,
            };
            builder.set_kind(id, kind);
        }
        if let ast::Declaration::FnDecl(own) = &decl
            && own.type_params().is_some()
        {
            // Its bodies come when their type arguments are known, so for now
            // it is something without a body.
            let DefKind::Function(function) = builder.program().def(id).kind.clone() else {
                panic!("a function is declared as one");
            };
            generic.push((id, function));
            builder.set_kind(id, nothing());
        }
    }
    entries(&mut builder, &mut known);
    let program = draft.finish(builder.clone());
    let mut program = program.unwrap_or_else(|errors| panic!("{errors:#?}\n{source}"));
    let mut builder = program.reopen();
    for (id, mut function) in generic.clone() {
        let own = Name {
            symbol: builder.name("T"),
            span: Span::new(file, TextRange::at(0, 0)),
        };
        function.signature.type_params = vec![TypeParamDecl {
            name: own,
            bound: None,
        }];
        builder.set_kind(id, DefKind::Function(function));
    }
    for (id, own) in handlers {
        let span = builder.program().def(id).span;
        let owner = BodyOwner::Def(id);
        let mut body = BodyBuilder::new(owner, BodyKind::Handler, span);
        let (event, name) = match (own.event.target, own.param) {
            (Target::Def(event), Some(name)) => (event, name),
            _ => panic!("the event and its name are known"),
        };
        let ty = builder.types_mut().declared(event, &[]);
        body.param(name.symbol, ty, name.span, LocalOrigin::Param(0));
        let root = body.expr(Ty::ERROR, span, ExprKind::Error(Vec::new()));
        let body = body.finish(root, Ty::VOID, builder.types());
        builder.set_kind(id, DefKind::On(own));
        builder.body(body.expect("it is one node"));
    }
    program = builder.finish_unchecked();
    known.read(&program);

    let exprs: HashMap<TextRange, ast::Expr> = nodes
        .iter()
        .filter_map(|node| ast::Expr::cast_element(node.clone()))
        .map(|expr| (expr.syntax_element().text_range(), expr))
        .rev()
        .collect();
    let ids: Vec<BodyId> = program.bodies().ids().collect();
    let mut needed = Needed::default();
    for id in ids {
        let body = program.body(id);
        let (owner, kind, span) = (body.owner, body.kind, body.span);
        let is_mine = span.file == file;
        if !is_mine || matches!(body.expr(body.root).kind, ExprKind::Literal(_)) {
            continue;
        }
        let (value, want) = match owner {
            BodyOwner::Def(def) => {
                let Some(decl) = decl(program.def(def).span) else {
                    continue;
                };
                (value_of(&decl), wanted(&program.def(def).kind))
            }
            BodyOwner::Site(site) => {
                let site = program.sites()[site];
                let mut range = site.span.range;
                if site.kind == SiteKind::Guard {
                    let guards = nodes.iter().cloned();
                    let mut guards = guards.filter_map(ast::RequireStmt::cast_element);
                    let guard = guards.find(|one| one.syntax().text_range() == range);
                    let cond = guard.and_then(|one| one.condition()).expect("it has one");
                    range = cond.syntax_element().text_range();
                }
                let types = &program.types;
                let want = match (site.kind, &program.def(site.owner).kind) {
                    (SiteKind::ParamDefault(n), DefKind::Function(function)) => {
                        function.signature.params[n as usize].ty().map(Want::Of)
                    }
                    (SiteKind::ParamDefault(n), DefKind::Route(route)) => {
                        Some(Want::Of(route.params[n as usize].ty.ty))
                    }
                    (SiteKind::FieldDefault { case, field }, _) => {
                        let own = types.contents(site.owner).expect("it holds fields");
                        let fields = match own {
                            Contents::Record(record) => record.fields,
                            Contents::Error(error) => error.fields,
                            Contents::Enum(cases) => {
                                cases[case.expect("a case has it") as usize].payload
                            }
                            Contents::Table(table) => {
                                table.column(field).expect("it is a column").ty
                            }
                            _ => panic!("nothing else has fields"),
                        };
                        let field = types.field(fields, field).map_or(fields, |field| field.ty);
                        Some(Want::Of(field))
                    }
                    (SiteKind::Guard | SiteKind::Policy(_) | SiteKind::Invariant, _) => {
                        Some(Want::Of(Ty::BOOL))
                    }
                    _ => Some(Want::Any),
                };
                (exprs.get(&range).cloned(), want)
            }
            BodyOwner::EntryDefault { .. } => continue,
        };
        // What `routes_support` could read is there.
        let is_known = match &body.expr(body.root).kind {
            ExprKind::Error(_) => false,
            ExprKind::Block(block) => {
                let StmtKind::Require { cond, .. } = body.stmt(block.stmts[0]).kind else {
                    panic!("only a guard has a block so far");
                };
                !matches!(body.expr(cond).kind, ExprKind::Error(_))
            }
            _ => true,
        };
        let handler = match owner {
            BodyOwner::Def(def) => match &program.def(def).kind {
                DefKind::Route(route) => route.handler,
                _ => None,
            },
            _ => None,
        };
        let params: Vec<_> = body.params.iter().map(|&id| *body.local(id)).collect();
        if let Some(handler) = handler {
            let mut write = Write::new(&mut program.types, &known, &mut needed, owner, kind, span);
            for param in params {
                write.param(param.name, param.ty, param.span, param.origin);
            }
            let body = write.behind(handler);
            *program.body_mut(id) = body;
            continue;
        }
        let (Some(value), Some(want), false) = (value, want, is_known) else {
            continue;
        };
        let mut write = Write::new(&mut program.types, &known, &mut needed, owner, kind, span);
        for param in params {
            write.param(param.name, param.ty, param.span, param.origin);
        }
        let body = write.finish(&value, want);
        *program.body_mut(id) = body;
    }

    // The instances of functions, and what they need in turn.
    let mut done = 0;
    let mut builder = program.reopen();
    while done < needed.instances.len() {
        let (def, args) = needed.instances[done].clone();
        done += 1;
        let (_, function) = generic
            .iter()
            .find(|(id, _)| *id == def)
            .expect("only these have type arguments");
        let owner = ParamOwner::Def(def);
        let span = builder.program().def(def).span;
        let value = decl(span).and_then(|decl| value_of(&decl));
        let value = value.expect("it has a body");
        let types = builder.types_mut();
        let result = function.signature.result.ty().expect("it is written");
        let result = types.substitute(result, owner, &args);
        let params: Vec<(Name, Ty)> = {
            let params = function.signature.params.iter();
            let params = params.map(|param| (param.name, param.ty().expect("it takes a value")));
            params
                .map(|(name, ty)| (name, types.substitute(ty, owner, &args)))
                .collect()
        };
        let own = BodyOwner::Def(def);
        let mut write = Write::new(types, &known, &mut needed, own, BodyKind::Function, span);
        write.args = args;
        for (n, (name, ty)) in params.into_iter().enumerate() {
            write.param(name.symbol, ty, name.span, LocalOrigin::Param(n as u32));
        }
        let want = if result == Ty::VOID {
            Want::Nothing
        } else {
            Want::Of(result)
        };
        let body = write.finish(&value, want);
        builder.body(body);
    }
    for ((entry, param, args), (ty, kind)) in needed.defaults {
        let owner = BodyOwner::EntryDefault { entry, param };
        let span = Span::new(file, TextRange::at(0, 0));
        let mut body = BodyBuilder::new(owner, BodyKind::Default, span).with_type_args(args);
        let literal = body.expr(
            if kind == LiteralKind::Null {
                Ty::NULL
            } else {
                ty
            },
            span,
            {
                ExprKind::Literal(Literal {
                    kind,
                    text: if kind == LiteralKind::Null {
                        "null"
                    } else {
                        "200"
                    }
                    .into(),
                    value: None,
                })
            },
        );
        let root = if kind == LiteralKind::Null {
            let conversion = Conversion::Nullable;
            let operand = literal;
            body.expr(
                ty,
                span,
                ExprKind::Convert {
                    operand,
                    conversion,
                },
            )
        } else {
            literal
        };
        let body = body.finish(root, ty, builder.types());
        builder.body(body.expect("it is a tree"));
    }
    let program = builder.finish();
    let mut program = program.unwrap_or_else(|errors| panic!("{errors:#?}\n{source}"));
    routes::fill_origins(&mut program);
    let (routes, _) = routes::check(&program);
    World {
        program,
        routes,
        text,
        marks: draft.marks.iter().map(|(_, at)| *at).collect(),
    }
}

/// Every node and token, each before what is in it.
fn all_nodes(root: SyntaxNode) -> Vec<SyntaxElement> {
    let mut all = Vec::new();
    let mut open = vec![SyntaxElement::Node(root)];
    while let Some(one) = open.pop() {
        if let SyntaxElement::Node(node) = &one {
            open.extend(node.children_with_tokens());
        }
        all.push(one);
    }
    all
}

/// A declaration that `routes_support` leaves open.
fn late_kind(
    builder: &mut ProgramBuilder,
    id: DefId,
    decl: &ast::Declaration,
    span: Span,
    mine: &[(DefId, Span)],
) -> Option<DefKind> {
    Some(match decl {
        ast::Declaration::TestDecl(_) => DefKind::Test(TestDecl {
            title: "a title".into(),
        }),
        ast::Declaration::JobDecl(_) => DefKind::Job(JobDecl {
            signature: Signature {
                type_params: Vec::new(),
                params: Vec::new(),
                result: ResultType::Inferred(Some(Ty::VOID)),
            },
            options: Vec::new(),
        }),
        ast::Declaration::ContextDecl(own) => {
            let written = own.ty().expect("its type is written");
            let text = written.to_string();
            let ty = named_type(builder, text.trim(), None);
            let range = written.syntax_element().text_range();
            let span = Span::new(span.file, range);
            DefKind::Context(ContextDecl {
                ty: TypeRef { ty, span },
            })
        }
        ast::Declaration::OnDecl(own) => {
            let event = own.event().expect("it names an event");
            let text = event.to_string();
            let text = text.trim();
            let program = builder.program();
            let types = &program.types;
            let of = |id: DefId| program.def(id).name.map(|name| types.text(name.symbol));
            let (target, _) = *mine
                .iter()
                .find(|(other, _)| *other != id && of(*other) == Some(text))
                .expect("the event is declared");
            let span = Span::new(span.file, event.syntax_element().text_range());
            let binding = own.binding().expect("it has a parameter");
            let binding = (binding.text().to_owned(), binding.text_range());
            DefKind::On(OnDecl {
                event: HeaderRef {
                    name: Name {
                        symbol: builder.name(text),
                        span,
                    },
                    target: Target::Def(target),
                },
                param: Some(Name {
                    symbol: builder.name(&binding.0),
                    span: Span::new(span.file, binding.1),
                }),
                options: Vec::new(),
                handler: None,
            })
        }
        _ => return None,
    })
}

/// What a declaration does, if it is written with it.
fn value_of(decl: &ast::Declaration) -> Option<ast::Expr> {
    let block = match decl {
        ast::Declaration::LetDecl(own) => return own.value(),
        ast::Declaration::FnDecl(own) => own.body(),
        ast::Declaration::RouteDecl(own) => own.body(),
        ast::Declaration::TestDecl(own) => own.body(),
        ast::Declaration::JobDecl(own) => own.body(),
        ast::Declaration::ContextDecl(own) => own.body(),
        ast::Declaration::OnDecl(own) => own.body(),
        _ => None,
    };
    block.map(ast::Expr::Block)
}

/// What a body of a definition has to yield.
fn wanted(kind: &DefKind) -> Option<Want> {
    let of = |ty| {
        Some(if ty == Ty::VOID {
            Want::Nothing
        } else {
            Want::Of(ty)
        })
    };
    match kind {
        DefKind::Let(own) => of(own.ty?),
        DefKind::Function(own) => of(own.signature.result.ty()?),
        DefKind::Context(own) => of(own.ty.ty),
        DefKind::Route(own) if own.verb != Verb::Ws => Some(Want::Result),
        DefKind::Route(_) | DefKind::Test(_) | DefKind::Job(_) | DefKind::On(_) => {
            Some(Want::Nothing)
        }
        _ => None,
    }
}

/// A type as the table of entries writes it. `own` is what `T` stands for.
fn named_type(builder: &mut ProgramBuilder, text: &str, own: Option<Ty>) -> Ty {
    if let Some(some) = text.strip_suffix('?') {
        let some = named_type(builder, some, own);
        return builder.types_mut().nullable(some);
    }
    if let Some(item) = text.strip_prefix('[') {
        let item = named_type(builder, item.trim_end_matches(']'), own);
        return builder.types_mut().list(item);
    }
    if let Some((name, arg)) = text.split_once('<') {
        let arg = named_type(builder, arg.trim_end_matches('>'), own);
        if name == "stream" {
            return builder.types_mut().stream(arg);
        }
        let def = library_def(builder.program(), name).expect("the library has it");
        return builder.types_mut().declared(def, &[arg]);
    }
    match text {
        "T" => own.expect("the entry has a type parameter"),
        "int" => Ty::INT,
        "str" => Ty::STR,
        "bytes" => Ty::BYTES,
        "html" => Ty::HTML,
        "bool" => Ty::BOOL,
        "void" => Ty::VOID,
        name => {
            let def = library_def(builder.program(), name).expect("the library has it");
            builder.types_mut().declared(def, &[])
        }
    }
}

/// Adds the entries.
fn entries(builder: &mut ProgramBuilder, known: &mut Known) {
    let span = Span::new(known.file.expect("it is set"), TextRange::at(0, 0));
    for &(part, name, overload, own, params, result) in ENTRIES {
        let label = builder.name(part);
        let entry = EntryRef {
            part: match part.starts_with("std.") {
                true => LibraryPart::Module(label),
                false => LibraryPart::Prelude(label),
            },
            name: builder.name(name),
            overload,
        };
        let symbol = builder.name("T");
        let own = (!own.is_empty()).then(|| {
            builder.types_mut().param(TypeParam {
                owner: ParamOwner::Entry(entry),
                index: 0,
                name: symbol,
            })
        });
        let params = params.split(", ").filter(|param| !param.is_empty());
        let params = params.map(|param| {
            let (param, default) = match param.split_once(" = ") {
                Some((param, _)) => (param, ParamDefault::Entry),
                None => (param, ParamDefault::None),
            };
            let (name, ty) = param.split_once(": ").expect("its type is written");
            Param {
                name: Name {
                    symbol: builder.name(name),
                    span,
                },
                form: ParamForm::Value(named_type(builder, ty, own)),
                type_span: span,
                default,
            }
        });
        let params = params.collect();
        let result = named_type(builder, result, own);
        let signature = Signature {
            type_params: own
                .map(|_| TypeParamDecl {
                    name: Name { symbol, span },
                    bound: None,
                })
                .into_iter()
                .collect(),
            params,
            result: ResultType::Written(TypeRef { ty: result, span }),
        };
        builder.entry(
            entry,
            LibraryEntry {
                signature: signature.clone(),
                implementation: Implementation::Native,
            },
        );
        let all = known.entries.entry(name.to_owned()).or_default();
        all.push((entry, signature));
    }
    let mut library = |name| Some(named_type(builder, name, None));
    known.path = library("Path");
    known.url = library("Url");
    known.response = library("Response");
    known.error = library("Error");
}

impl Known {
    fn read(&mut self, program: &Program) {
        for (id, def) in program.defs().iter() {
            let Some(name) = def.name else { continue };
            let name = program.types.text(name.symbol).to_owned();
            match &def.kind {
                DefKind::Function(own) => {
                    self.functions.insert(name, (id, own.signature.clone()));
                }
                DefKind::Let(own) => {
                    self.lets.insert(name, (id, own.ty.expect("it is known")));
                }
                DefKind::Table(_) => _ = self.tables.insert(name, id),
                DefKind::Error(_) => _ = self.errors.insert(name, id),
                _ => {}
            }
        }
    }
}

/// The default of a parameter of an entry, for these type arguments.
type DefaultOf = (EntryRef, u32, Vec<Ty>);

/// What the bodies that are written ask for.
#[derive(Default)]
struct Needed {
    instances: Vec<(DefId, Vec<Ty>)>,
    defaults: Vec<(DefaultOf, (Ty, LiteralKind))>,
}

/// What is expected of an expression.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Want {
    /// Nothing is said.
    Any,
    /// It is the result of a route.
    Result,
    /// Its value is not used.
    Nothing,
    Of(Ty),
}

/// A call as its signature reads it.
struct Signed {
    /// In the order written.
    args: Vec<Arg>,
    /// The parameters that are left out, with their types.
    left_out: Vec<(u32, Ty)>,
    type_args: Vec<Ty>,
    result: Ty,
}

/// A body that is being written.
struct Write<'w> {
    types: &'w mut Types,
    known: &'w Known,
    needed: &'w mut Needed,
    body: BodyBuilder,
    owner: BodyOwner,
    kind: BodyKind,
    span: Span,
    args: Vec<Ty>,
    scope: Vec<(String, LocalId)>,
    /// What a `return` gives: in the body, and in each lambda around it.
    returns: Vec<Want>,
    /// The types of the results of a route.
    results: Vec<Ty>,
    /// Those of each `return` in its lambdas. The verifier holds them against
    /// the result of the route, as if they were some of its own.
    others: Vec<Ty>,
}

impl<'w> Write<'w> {
    fn new(
        types: &'w mut Types,
        known: &'w Known,
        needed: &'w mut Needed,
        owner: BodyOwner,
        kind: BodyKind,
        span: Span,
    ) -> Write<'w> {
        Write {
            types,
            known,
            needed,
            body: BodyBuilder::new(owner, kind, span),
            owner,
            kind,
            span,
            args: Vec::new(),
            scope: Vec::new(),
            returns: Vec::new(),
            results: Vec::new(),
            others: Vec::new(),
        }
    }

    fn param(&mut self, name: Symbol, ty: Ty, span: Span, origin: LocalOrigin) {
        let local = self.body.param(name, ty, span, origin);
        self.scope.push((self.types.text(name).to_owned(), local));
    }

    /// The body of a route behind `=> f`.
    fn behind(mut self, handler: HeaderRef) -> Body {
        let Name { symbol, span } = handler.name;
        let (def, signature) = self.known.functions[self.types.text(symbol)].clone();
        let locals: Vec<LocalId> = self.scope.iter().map(|(_, local)| *local).collect();
        let args = (0..).zip(locals).map(|(n, local)| Arg {
            param: ArgParam::Param(n),
            label: None,
            value: ArgValue::Expr({
                let ty = self.body.locals()[local].ty;
                self.body.expr(ty, span, ExprKind::Local(local))
            }),
        });
        let args = args.collect();
        let ty = signature.result.ty().expect("it is written");
        let call = Call {
            callee: Callee::Function {
                def,
                type_args: Vec::new(),
            },
            args,
            defaults: Vec::new(),
            form: CallForm::Plain,
            name: span,
        };
        let root = self.body.expr(ty, span, ExprKind::Call(call));
        let body = self.body.finish(root, ty, self.types);
        body.expect("the nodes are a tree")
    }

    fn finish(mut self, value: &ast::Expr, want: Want) -> Body {
        self.returns.push(want);
        let mut root = self.expr(value, want);
        let own = self.of(root);
        let result = match want {
            Want::Any => own,
            Want::Nothing => Ty::VOID,
            Want::Of(ty) => ty,
            Want::Result => {
                self.results.push(own);
                let results = std::mem::take(&mut self.results);
                let shared = self.shared(&results);
                match self.others.iter().all(|&ty| self.types.same(ty, shared)) {
                    true => shared,
                    false => self.known.response.expect("it is known"),
                }
            }
        };
        let mut result = result;
        if self.kind == BodyKind::Guard {
            let kind = StmtKind::Require {
                cond: root,
                otherwise: Otherwise::Bare,
            };
            let stmts = vec![self.body.stmt(self.span, kind)];
            let block = ExprKind::Block(Block { stmts, value: None });
            root = self.body.expr(Ty::VOID, self.span, block);
            result = Ty::VOID;
        }
        let body = std::mem::replace(
            &mut self.body,
            BodyBuilder::new(self.owner, self.kind, self.span),
        );
        let body = body
            .with_type_args(self.args)
            .finish(root, result, self.types);
        body.expect("the nodes are a tree")
    }

    fn of(&self, id: ExprId) -> Ty {
        self.body.exprs()[id].ty
    }

    /// The type that values share, or `Response`; `never` if there are none.
    fn shared(&self, all: &[Ty]) -> Ty {
        let mut some = all.iter().copied().filter(|&ty| ty != Ty::NEVER);
        let Some(first) = some.next() else {
            return Ty::NEVER;
        };
        match some.all(|ty| self.types.same(ty, first)) {
            true => first,
            false => self.known.response.expect("it is known"),
        }
    }

    fn at(&self, range: TextRange) -> Span {
        Span::new(self.span.file, range)
    }

    fn name(&mut self, token: &SyntaxToken) -> Name {
        Name {
            symbol: self.types.name(token.text()),
            span: self.at(token.text_range()),
        }
    }

    /// The type of the library that a string has here, if it is not `str`.
    fn text_type(&self, want: Want) -> Option<Ty> {
        let Want::Of(ty) = want else { return None };
        let ty = self.types.resolve(self.types.without_null(ty));
        [self.known.path, self.known.url]
            .into_iter()
            .flatten()
            .find(|&one| one == ty)
    }

    /// Makes a value what is expected, by the only conversion that the tests
    /// need.
    fn fit(&mut self, id: ExprId, want: Want) -> ExprId {
        let (own, Want::Of(ty)) = (self.of(id), want) else {
            return id;
        };
        let is_some = own == Ty::NULL || self.types.same(self.types.without_null(ty), own);
        if own == Ty::NEVER || !self.types.is_nullable(ty) || !is_some {
            return id;
        }
        let span = self.body.exprs()[id].span;
        let conversion = Conversion::Nullable;
        let operand = id;
        self.body.expr(
            ty,
            span,
            ExprKind::Convert {
                operand,
                conversion,
            },
        )
    }

    /// Gives what is written with a type of its own the type `ty?`, where its
    /// values are.
    fn make_nullable(&mut self, id: ExprId, ty: Ty) -> ExprId {
        if self.of(id) == Ty::NEVER {
            return id;
        }
        let mut kind = self.body.exprs()[id].kind.clone();
        match &mut kind {
            ExprKind::Block(Block {
                value: Some(value), ..
            }) => *value = self.make_nullable(*value, ty),
            ExprKind::If {
                then,
                otherwise: Some(otherwise),
                ..
            } => {
                *then = self.make_nullable(*then, ty);
                *otherwise = self.make_nullable(*otherwise, ty);
            }
            ExprKind::Match { arms, .. } => {
                for arm in arms {
                    arm.body = self.make_nullable(arm.body, ty);
                }
            }
            ExprKind::Catch { operand, handler } => {
                *operand = self.make_nullable(*operand, ty);
                match handler {
                    Handler::All { body, .. } => *body = self.make_nullable(*body, ty),
                    Handler::Arms(arms) => {
                        for arm in arms {
                            arm.body = self.make_nullable(arm.body, ty);
                        }
                    }
                }
            }
            _ => return self.fit(id, Want::Of(ty)),
        }
        let expr = self.body.expr_mut(id);
        (expr.kind, expr.ty) = (kind, ty);
        id
    }

    fn expr(&mut self, value: &ast::Expr, want: Want) -> ExprId {
        let span = self.at(value.syntax_element().text_range());
        let (ty, kind) = match value {
            ast::Expr::Primary(own) => {
                return self.expr(&own.inner().expect("something is inside"), want);
            }
            ast::Expr::Literal(own) => self.literal(own, want),
            ast::Expr::Lower(name) => self.lower(name, want),
            ast::Expr::Upper(name) => {
                let &def = self.known.tables.get(name.text()).expect("it is a table");
                let row = self.types.declared(def, &[]);
                (self.types.query(row), ExprKind::Name(NameRef::Table(def)))
            }
            ast::Expr::Unary(own) => {
                let operand = own.operand().expect("it has an operand");
                match own.op().expect("it is written").kind() {
                    SyntaxKind::THROW_KW => {
                        let thrown = self.expr(&operand, Want::Any);
                        (Ty::NEVER, ExprKind::Throw(thrown))
                    }
                    SyntaxKind::BANG => {
                        let operand = self.expr(&operand, Want::Of(Ty::BOOL));
                        let op = UnaryOp::Not;
                        (Ty::BOOL, ExprKind::Unary { op, operand })
                    }
                    kind => panic!("no operator {kind:?} is known here"),
                }
            }
            ast::Expr::Compare(own) => {
                let left = self.expr(&own.lhs().expect("it has two sides"), Want::Any);
                let want = Want::Of(self.of(left));
                let right = self.expr(&own.rhs().expect("it has two sides"), want);
                let op = match own.op().expect("it is written").kind() {
                    SyntaxKind::GT => BinaryOp::Gt,
                    SyntaxKind::LT => BinaryOp::Lt,
                    _ => BinaryOp::Eq,
                };
                (Ty::BOOL, ExprKind::Binary { op, left, right })
            }
            ast::Expr::Coalesce(own) => {
                let left = self.expr(&own.lhs().expect("it has two sides"), Want::Any);
                let ty = self.types.without_null(self.of(left));
                let right = self.expr(&own.rhs().expect("it has two sides"), Want::Of(ty));
                let op = LogicOp::Coalesce;
                (ty, ExprKind::Logic { op, left, right })
            }
            ast::Expr::CatchExpr(own) => self.catch(own, want),
            ast::Expr::Lambda(own) => self.lambda(own, want),
            ast::Expr::ListLit(own) => {
                let item = match want {
                    Want::Of(ty) => match self.types.kind(self.types.resolve(ty)) {
                        TyKind::List(item) => Some(item),
                        _ => None,
                    },
                    _ => None,
                };
                let want = item.map_or(Want::Any, Want::Of);
                let items: Vec<ExprId> = own.elements().map(|one| self.expr(&one, want)).collect();
                let item = item.unwrap_or_else(|| self.of(items[0]));
                (self.types.list(item), ExprKind::List(items))
            }
            ast::Expr::MapLit(own) => {
                let Want::Of(ty) = want else {
                    panic!("the type of a map is expected");
                };
                let TyKind::Map(key, item) = self.types.kind(ty) else {
                    panic!("a map is expected");
                };
                let entries = own.entries().map(|one| {
                    let own = one.key().expect("it has a key");
                    let given = one.value().expect("it has a value");
                    (
                        self.expr(&own, Want::Of(key)),
                        self.expr(&given, Want::Of(item)),
                    )
                });
                let entries = entries.collect();
                (ty, ExprKind::Map(entries))
            }
            ast::Expr::RecordLit(own) => self.record(own, want),
            ast::Expr::Block(own) => return self.block(own, want),
            ast::Expr::IfExpr(own) => return self.branch(own, 0, want),
            ast::Expr::MatchExpr(own) => self.choose(own, want),
            ast::Expr::Markup(own) => self.markup(own),
            ast::Expr::Postfix(own) => self.postfix(own, want),
            other => panic!("{other:?} is not known here"),
        };
        let id = self.body.expr(ty, span, kind);
        self.fit(id, want)
    }

    fn record(&mut self, own: &ast::RecordLit, want: Want) -> (Ty, ExprKind) {
        let expected = match want {
            Want::Of(ty) if self.types.fields(ty).is_some() => Some(ty),
            _ => None,
        };
        let mut entries = Vec::new();
        let mut fields = Vec::new();
        for entry in own.entries() {
            let (token, value) = match entry {
                ast::RecEntry::Node(node) => {
                    let label = node.label().expect("it has a name").syntax_element();
                    (label.into_token().expect("it is one name"), node.value())
                }
                entry => {
                    let token = entry.syntax_element().into_token().expect("it is a name");
                    (token.clone(), Some(ast::Expr::Lower(token)))
                }
            };
            let name = self.name(&token);
            let ty = expected
                .and_then(|ty| self.types.field(ty, name.symbol))
                .map(|own| own.ty);
            let want = ty.map_or(Want::Any, Want::Of);
            let value = self.expr(&value.expect("it has a value"), want);
            fields.push(Field::new(name.symbol, self.of(value), Presence::Required));
            entries.push(RecordEntry::Field { name, value });
        }
        let ty = expected.unwrap_or_else(|| self.types.record(&fields));
        let defaults = Vec::new();
        (ty, ExprKind::Record { entries, defaults })
    }

    fn literal(&mut self, value: &ast::Literal, want: Want) -> (Ty, ExprKind) {
        if let ast::Literal::Template(own) = value {
            let ty = self.text_type(want).unwrap_or(Ty::STR);
            return (ty, self.template(own));
        }
        let token = value.syntax_element().into_token().expect("it is a token");
        let text = |write: &Self| write.text_type(want).unwrap_or(Ty::STR);
        let (kind, ty) = match token.kind() {
            SyntaxKind::TRUE_KW => (LiteralKind::True, Ty::BOOL),
            SyntaxKind::FALSE_KW => (LiteralKind::False, Ty::BOOL),
            SyntaxKind::NULL_KW => (LiteralKind::Null, Ty::NULL),
            SyntaxKind::STRING => (LiteralKind::Str, text(self)),
            SyntaxKind::RAW_STRING => (LiteralKind::RawStr, text(self)),
            SyntaxKind::INT => (LiteralKind::Int, Ty::INT),
            SyntaxKind::DURATION => (LiteralKind::Duration, Ty::DURATION),
            kind => panic!("no literal {kind:?} is known here"),
        };
        (ty, ExprKind::Literal(literal(kind, &token)))
    }

    fn template(&mut self, own: &ast::Template) -> ExprKind {
        let parts = own.parts().map(|part| match part {
            ast::TemplatePart::Text(token) => TemplatePart::Text(Text {
                text: token.text().into(),
                value: None,
                span: self.at(token.text_range()),
            }),
            ast::TemplatePart::Hole(hole) => {
                let value = hole.expr().expect("something is in the hole");
                TemplatePart::Hole(self.expr(&value, Want::Any))
            }
        });
        let parts = parts.collect();
        ExprKind::Template(Template {
            kind: TemplateKind::Str,
            parts,
        })
    }

    fn lower(&mut self, name: &SyntaxToken, want: Want) -> (Ty, ExprKind) {
        let text = name.text();
        if let Some(&(_, local)) = self.scope.iter().rev().find(|(own, _)| own == text) {
            return (self.body.locals()[local].ty, ExprKind::Local(local));
        }
        if let Some(&(def, ty)) = self.known.lets.get(text) {
            return (ty, ExprKind::Name(NameRef::Let(def)));
        }
        if let Some((def, signature)) = self.known.functions.get(text) {
            let params: Vec<Ty> = signature.params.iter().filter_map(Param::ty).collect();
            let result = signature.result.ty().expect("it is known");
            let kind = NameRef::Function {
                def: *def,
                type_args: Vec::new(),
            };
            return (self.types.function(&params, result), ExprKind::Name(kind));
        }
        // An entry as a value has the type that is expected of it.
        let all = self.known.entries.get(text);
        let (entry, signature) = &all.unwrap_or_else(|| panic!("{text} is not known here"))[0];
        let Want::Of(ty) = want else {
            panic!("the type of {text} is expected");
        };
        let TyKind::Function(params, _) = self.types.kind(ty) else {
            panic!("a function is expected");
        };
        let type_args = signature.type_params.iter().map(|_| params[0]).collect();
        let entry = *entry;
        (ty, ExprKind::Name(NameRef::Entry { entry, type_args }))
    }

    /// The local that a name in a pattern or a header declares.
    fn local(&mut self, token: &SyntaxToken, ty: Ty, origin: LocalOrigin) -> LocalId {
        let Name { symbol, span } = self.name(token);
        let local = self.body.local(symbol, ty, span, origin);
        self.scope.push((token.text().to_owned(), local));
        local
    }

    fn catch(&mut self, own: &ast::CatchExprNode, want: Want) -> (Ty, ExprKind) {
        let operand = self.expr(&own.operand().expect("it has an operand"), want);
        let error = self.known.error.expect("it is known");
        let given = own.handler().expect("it has a handler");
        let scope = self.scope.len();
        let mut ends = vec![operand];
        let handler = if let Some(body) = given.body() {
            let binding = given
                .binding()
                .filter(|one| one.kind() == SyntaxKind::LOWER);
            let error = binding.map(|one| self.local(&one, error, LocalOrigin::Catch));
            let body = self.expr(&body, want);
            ends.push(body);
            Handler::All { error, body }
        } else {
            let arms = self.arms(given.arms(), error, want);
            ends.extend(arms.iter().map(|arm| arm.body));
            Handler::Arms(arms)
        };
        self.scope.truncate(scope);
        (
            self.whole(&ends, want),
            ExprKind::Catch { operand, handler },
        )
    }

    fn arms(&mut self, given: impl Iterator<Item = ast::Arm>, subject: Ty, want: Want) -> Vec<Arm> {
        let mut arms = Vec::new();
        for arm in given {
            let scope = self.scope.len();
            let pattern = arm.pattern().expect("it has a pattern");
            let mut alts = pattern.alts();
            let alt = alts.next().expect("it has one");
            let span = self.at(alt.syntax_element().text_range());
            let number = |token: &SyntaxToken| {
                PatKind::Literal(PatLiteral {
                    negative: false,
                    literal: literal(LiteralKind::Int, token),
                })
            };
            let kind = match &alt {
                ast::Alt::Underscore(_) => PatKind::Wildcard,
                ast::Alt::Lower(name) => {
                    PatKind::Bind(self.local(name, subject, LocalOrigin::Pattern))
                }
                ast::Alt::Number(_) => {
                    number(&alt.syntax_element().into_token().expect("it is a token"))
                }
                ast::Alt::Node(own) => {
                    let name = own.constructor().expect("it names an error");
                    let text = name.to_string();
                    PatKind::ErrorType {
                        error: self.known.errors[text.trim()],
                        name: self.at(name.syntax_element().text_range()),
                        fields: Vec::new(),
                    }
                }
                other => panic!("{other:?} is not known here"),
            };
            let pat = self.body.pat(subject, span, kind);
            let guard = arm
                .guard()
                .map(|guard| self.expr(&guard, Want::Of(Ty::BOOL)));
            let body = self.expr(&arm.body().expect("it has a body"), want);
            arms.push(Arm {
                pat,
                guard,
                body,
                span: self.at(arm.syntax().text_range()),
            });
            self.scope.truncate(scope);
        }
        arms
    }

    /// The type of what has these branches.
    fn whole(&self, ends: &[ExprId], want: Want) -> Ty {
        let types: Vec<Ty> = ends.iter().map(|&end| self.of(end)).collect();
        if types.iter().all(|&ty| ty == Ty::NEVER) {
            return Ty::NEVER;
        }
        match want {
            Want::Any | Want::Result => self.shared(&types),
            Want::Nothing => Ty::VOID,
            Want::Of(ty) => ty,
        }
    }

    fn choose(&mut self, own: &ast::MatchExpr, want: Want) -> (Ty, ExprKind) {
        let subject = own.scrutinee().and_then(|head| head.expr());
        let subject = self.expr(&subject.expect("it looks at something"), Want::Any);
        let arms = self.arms(own.arms(), self.of(subject), want);
        let ends: Vec<ExprId> = arms.iter().map(|arm| arm.body).collect();
        (self.whole(&ends, want), ExprKind::Match { subject, arms })
    }

    /// The branch `n` of an `if` with those behind it, for `else if` is an
    /// `if` in an `else`.
    fn branch(&mut self, own: &ast::IfExpr, n: usize, want: Want) -> ExprId {
        let branches: Vec<_> = own.branches().collect();
        let (head, then) = &branches[n];
        let cond = self.expr(
            &head.expr().expect("it has a condition"),
            Want::Of(Ty::BOOL),
        );
        let then = then.clone().expect("it has a block");
        let range = own.syntax().text_range();
        let start = match n {
            0 => range.start(),
            _ => head.syntax().text_range().start(),
        };
        let span = self.at(TextRange::new(start, range.end()));
        let otherwise = match own.else_block() {
            _ if n + 1 < branches.len() => None,
            Some(block) => Some(block),
            None => return self.half(cond, &then, span, want),
        };
        let then = self.block(&then, want);
        let otherwise = match otherwise {
            Some(block) => self.block(&block, want),
            None => self.branch(own, n + 1, want),
        };
        let ty = self.whole(&[then, otherwise], want);
        let otherwise = Some(otherwise);
        let kind = ExprKind::If {
            cond,
            then,
            otherwise,
        };
        self.body.expr(ty, span, kind)
    }

    /// An `if` without `else`.
    fn half(&mut self, cond: ExprId, then: &ast::Block, span: Span, want: Want) -> ExprId {
        let inside = match want {
            Want::Result => Want::Any,
            want => want,
        };
        let mut then = self.block(then, inside);
        let own = self.of(then);
        let ty = if want == Want::Nothing || [Ty::VOID, Ty::NEVER].contains(&own) {
            Ty::VOID
        } else if let Want::Of(ty) = want {
            ty
        } else {
            let ty = self.types.nullable(own);
            then = self.make_nullable(then, ty);
            ty
        };
        let kind = ExprKind::If {
            cond,
            then,
            otherwise: None,
        };
        self.body.expr(ty, span, kind)
    }

    fn block(&mut self, own: &ast::Block, want: Want) -> ExprId {
        let scope = self.scope.len();
        let all: Vec<ast::Statement> = own.statements().collect();
        let mut stmts = Vec::new();
        let mut value = None;
        for (n, one) in all.iter().enumerate() {
            match one {
                ast::Statement::Expr(last) if n + 1 == all.len() => {
                    value = Some(self.expr(last, want));
                }
                one => stmts.push(self.stmt(one)),
            }
        }
        self.scope.truncate(scope);
        let ends = matches!(all.last(), Some(ast::Statement::ReturnStmt(_)));
        let ty = match value {
            Some(value) if want == Want::Nothing && self.of(value) != Ty::NEVER => Ty::VOID,
            Some(value) => self.of(value),
            None if ends => Ty::NEVER,
            None => Ty::VOID,
        };
        let span = self.at(own.syntax().text_range());
        self.body
            .expr(ty, span, ExprKind::Block(Block { stmts, value }))
    }

    fn stmt(&mut self, own: &ast::Statement) -> StmtId {
        let span = self.at(own.syntax_element().text_range());
        let kind = match own {
            ast::Statement::Expr(value) => StmtKind::Expr(self.expr(value, Want::Nothing)),
            ast::Statement::LetStmt(own) => {
                let value = self.expr(&own.value().expect("it has a value"), Want::Any);
                let ty = self.of(value);
                let name = own.binding().expect("it has a name").syntax_element();
                let name = name.into_token().expect("it is one name");
                let local = self.local(&name, ty, LocalOrigin::Let);
                let span = self.at(name.text_range());
                let pat = self.body.pat(ty, span, PatKind::Bind(local));
                StmtKind::Let {
                    pat,
                    ty: None,
                    value,
                }
            }
            ast::Statement::ReturnStmt(own) => {
                let want = *self.returns.last().expect("there is a body");
                let value = own.value().map(|value| self.expr(&value, want));
                let ty = value.map_or(Ty::VOID, |value| self.of(value));
                if want == Want::Result {
                    self.results.push(ty);
                } else if self.returns[0] == Want::Result {
                    self.others.push(ty);
                }
                StmtKind::Return(value)
            }
            ast::Statement::RequireStmt(own) => {
                let cond = own.condition().expect("it has a condition");
                StmtKind::Require {
                    cond: self.expr(&cond, Want::Of(Ty::BOOL)),
                    otherwise: Otherwise::Bare,
                }
            }
            other => panic!("{other:?} is not known here"),
        };
        self.body.stmt(span, kind)
    }

    fn lambda(&mut self, own: &ast::Lambda, want: Want) -> (Ty, ExprKind) {
        let Want::Of(ty) = want else {
            panic!("the type of a lambda is expected");
        };
        let TyKind::Function(params, result) = self.types.kind(ty) else {
            panic!("a function is expected");
        };
        let params = params.to_vec();
        let scope = self.scope.len();
        let names: Vec<SyntaxToken> = match own.head().expect("it has a head") {
            ast::LambdaHead::Lower(name) => vec![name],
            ast::LambdaHead::Node(node) => node
                .params()
                .filter_map(|param| param.syntax_element().into_token())
                .collect(),
            ast::LambdaHead::Underscore(_) => panic!("name it"),
        };
        let locals = names.iter().zip(params).enumerate();
        let locals =
            locals.map(|(n, (name, ty))| self.local(name, ty, LocalOrigin::Lambda(n as u32)));
        let locals = locals.collect();
        let inside = if result == Ty::VOID {
            Want::Nothing
        } else {
            Want::Of(result)
        };
        self.returns.push(inside);
        let body = self.expr(&own.body().expect("it has a body"), inside);
        self.returns.pop();
        self.scope.truncate(scope);
        let span = self.at(own.syntax().text_range());
        let lambda = self.body.lambda(locals, body, result, span);
        (ty, ExprKind::Lambda(lambda))
    }

    fn markup(&mut self, own: &ast::Markup) -> (Ty, ExprKind) {
        let (name, attributes, children) = match own {
            ast::Markup::Fragment(own) => (None, Vec::new(), own.children().collect::<Vec<_>>()),
            ast::Markup::Element(own) => {
                let Some(ast::TagName::HtmlName(name)) = own.name() else {
                    panic!("only elements are known here");
                };
                (
                    Some(self.name(&name)),
                    own.attributes().collect(),
                    own.children().collect(),
                )
            }
        };
        let mut attrs = Vec::new();
        for attribute in attributes {
            let ast::Attribute::Node(own) = attribute else {
                panic!("each attribute has a value here");
            };
            let name = self.name(&own.name().expect("it has a name"));
            let is_address = matches!(self.types.text(name.symbol), "href" | "src" | "action");
            let (span, ty, kind) = if let Some(hole) = own.hole() {
                let value = hole.expr().expect("something is in it");
                let value = self.expr(&value, Want::Any);
                attrs.push(Attr {
                    name,
                    value: Some(value),
                });
                continue;
            } else if let Some(own) = own.template() {
                let range = own.syntax().text_range();
                let ty = self.address(&own.to_string());
                (range, ty, self.template(&own))
            } else {
                let raw = own.raw_string();
                let kind = match raw {
                    Some(_) => LiteralKind::RawStr,
                    None => LiteralKind::Str,
                };
                let token = raw.or_else(|| own.string()).expect("it has a value");
                let ty = self.address(token.text());
                (
                    token.text_range(),
                    ty,
                    ExprKind::Literal(literal(kind, &token)),
                )
            };
            let ty = if is_address { ty } else { Ty::STR };
            let span = self.at(span);
            let value = Some(self.body.expr(ty, span, kind));
            attrs.push(Attr { name, value });
        }
        let mut inside = Vec::new();
        for child in children {
            inside.push(match child {
                ast::Child::Text(token) => Child::Text(Text {
                    text: token.text().into(),
                    value: None,
                    span: self.at(token.text_range()),
                }),
                ast::Child::Hole(hole) => {
                    let value = hole.expr().expect("something is in it");
                    Child::Hole(self.expr(&value, Want::Any))
                }
                ast::Child::Markup(own) => {
                    Child::Markup(self.expr(&ast::Expr::Markup(own), Want::Any))
                }
                ast::Child::Comment(_) => continue,
            });
        }
        let kind = match name {
            Some(name) => ExprKind::Element(Element {
                name,
                attrs,
                children: inside,
            }),
            None => ExprKind::Fragment(inside),
        };
        (Ty::HTML, kind)
    }

    /// `Path` or `Url`, by the first character of what is between the quotes.
    fn address(&self, quoted: &str) -> Ty {
        let is_path = quoted.trim_start()[1..].starts_with('/');
        let ty = if is_path {
            self.known.path
        } else {
            self.known.url
        };
        ty.expect("it is known")
    }

    fn postfix(&mut self, own: &ast::PostfixNode, want: Want) -> (Ty, ExprKind) {
        let operand = own.operand().expect("it has an operand");
        if let Some(projection) = own.projection() {
            return self.project(&operand, &projection);
        }
        let Some(args) = own.call_args() else {
            panic!("only calls and projections are known here");
        };
        let args: Vec<(Option<String>, ast::Expr)> = args
            .args()
            .map(|arg| match arg {
                ast::Arg::Expr(value) => (None, value),
                ast::Arg::Node(node) => {
                    let label = node.label().expect("it has a label");
                    let label = label.to_string().trim().to_owned();
                    (Some(label), node.value().expect("it has a value"))
                }
            })
            .collect();
        match &operand {
            ast::Expr::Upper(name) => {
                let &def = self.known.errors.get(name.text()).expect("it is an error");
                let ty = self.types.declared(def, &[]);
                let fields = self.types.constructor_fields(ty).expect("it has some");
                let field = fields.first().map(|field| (field.ty, field.presence()));
                let given: Vec<Arg> = args
                    .iter()
                    .enumerate()
                    .map(|(n, (_, value))| Arg {
                        param: ArgParam::Param(n as u32),
                        label: None,
                        value: ArgValue::Expr({
                            let want = field.map_or(Want::Any, |(ty, _)| Want::Of(ty));
                            self.expr(value, want)
                        }),
                    })
                    .collect();
                let has_default = matches!(field, Some((_, Presence::Default(_))));
                let call = Call {
                    callee: Callee::Error(def),
                    defaults: (given.is_empty() && has_default)
                        .then_some(0)
                        .into_iter()
                        .collect(),
                    args: given,
                    form: CallForm::Plain,
                    name: self.at(name.text_range()),
                };
                (ty, ExprKind::Call(call))
            }
            ast::Expr::Lower(name) => {
                let span = self.at(name.text_range());
                let text = name.text();
                let is_local = self.scope.iter().any(|(own, _)| own == text);
                if is_local {
                    let callee = self.expr(&operand, Want::Any);
                    let TyKind::Function(params, result) = self.types.kind(self.of(callee)) else {
                        panic!("a function is called");
                    };
                    let params = params.to_vec();
                    let args = args.iter().zip(params).enumerate();
                    let args = args.map(|(n, ((_, value), ty))| Arg {
                        param: ArgParam::Position(n as u32),
                        label: None,
                        value: ArgValue::Expr(self.expr(value, Want::Of(ty))),
                    });
                    let call = Call {
                        args: args.collect(),
                        callee: Callee::Value(callee),
                        defaults: Vec::new(),
                        form: CallForm::Plain,
                        name: span,
                    };
                    return (result, ExprKind::Call(call));
                }
                if let Some((def, signature)) = self.known.functions.get(text).cloned() {
                    let owner = ParamOwner::Def(def);
                    let own = self.signed(&signature, owner, None, &args);
                    let instance = (def, own.type_args.clone());
                    if !own.type_args.is_empty() && !self.needed.instances.contains(&instance) {
                        self.needed.instances.push(instance);
                    }
                    let call = Call {
                        callee: Callee::Function {
                            def,
                            type_args: own.type_args,
                        },
                        args: own.args,
                        defaults: own.left_out.into_iter().map(|(n, _)| n).collect(),
                        form: CallForm::Plain,
                        name: span,
                    };
                    return (own.result, ExprKind::Call(call));
                }
                self.library(text, span, CallForm::Plain, None, &args)
            }
            // `log.info(…)`, `Path.parse(…)`, `xs.min()`.
            ast::Expr::Postfix(inner) => {
                let subject = inner.operand().expect("it has an operand");
                let member = inner.member().expect("it has a member");
                let span = self.at(member.syntax_element().text_range());
                let member = member.to_string().trim().to_owned();
                let (name, form, first) = match &subject {
                    ast::Expr::Upper(ty) => {
                        (format!("{}.{member}", ty.text()), CallForm::Plain, None)
                    }
                    ast::Expr::Lower(module) if module.text() == "log" => {
                        (member, CallForm::Plain, None)
                    }
                    _ => {
                        let subject = self.expr(&subject, Want::Any);
                        (member, CallForm::Dot, Some(subject))
                    }
                };
                self.library(&name, span, form, first, &args)
            }
            other => panic!("{other:?} is not called here ({want:?})"),
        }
    }

    fn library(
        &mut self,
        name: &str,
        span: Span,
        form: CallForm,
        first: Option<ExprId>,
        args: &[(Option<String>, ast::Expr)],
    ) -> (Ty, ExprKind) {
        let all = self.known.entries.get(name);
        let all = all.unwrap_or_else(|| panic!("the entry {name} is not known here"));
        // Which one is meant is said by the first character of a string, or
        // by the type of the first value.
        let mut n = 0;
        if all.len() > 1 {
            let (_, value) = &args[0];
            n = match value {
                ast::Expr::Literal(own) => {
                    let quoted = own.to_string();
                    let is_url = self.address(&quoted) == self.known.url.expect("it is known");
                    usize::from(is_url && name == "redirect")
                }
                ast::Expr::Lower(name) => {
                    let (ty, _) = self.lower(name, Want::Any);
                    let is = |(_, signature): &(EntryRef, Signature)| {
                        signature.params[0]
                            .ty()
                            .is_some_and(|own| self.types.same(own, ty))
                    };
                    all.iter().position(is).expect("one of them takes it")
                }
                _ => 0,
            };
        }
        let (entry, signature) = all[n].clone();
        let owner = ParamOwner::Entry(entry);
        let own = self.signed(&signature, owner, first, args);
        let type_args = own.type_args;
        let mut defaults = Vec::new();
        for (param, ty) in own.left_out {
            defaults.push(param);
            let key = (entry, param, type_args.clone());
            let kind = match self.types.is_nullable(ty) {
                true => LiteralKind::Null,
                false => LiteralKind::Int,
            };
            if self.needed.defaults.iter().all(|(own, _)| *own != key) {
                self.needed.defaults.push((key, (ty, kind)));
            }
        }
        let call = Call {
            callee: Callee::Library {
                entry,
                type_args,
                job: None,
                choices: Vec::new(),
            },
            args: own.args,
            defaults,
            form,
            name: span,
        };
        (own.result, ExprKind::Call(call))
    }

    /// Reads the arguments of a call, of which the first may be known already.
    fn signed(
        &mut self,
        signature: &Signature,
        owner: ParamOwner,
        first: Option<ExprId>,
        args: &[(Option<String>, ast::Expr)],
    ) -> Signed {
        let mut own: Option<Ty> = None;
        let mut given = Vec::new();
        if let Some(first) = first {
            self.solve(signature.params[0].ty(), self.of(first), &mut own);
            given.push(Arg {
                param: ArgParam::Param(0),
                label: None,
                value: ArgValue::Expr(first),
            });
        }
        let before = given.len();
        for (n, (label, value)) in args.iter().enumerate() {
            let place = match label {
                None => n + before,
                Some(label) => {
                    let mut params = signature.params.iter();
                    let is = |param: &Param| self.types.text(param.name.symbol) == label;
                    params.position(is).expect("a parameter has this name")
                }
            };
            let ty = signature.params[place].ty().expect("it takes a value");
            let has_param = self.types.has_param(ty);
            let value = if has_param {
                let value = self.expr(value, Want::Any);
                self.solve(Some(ty), self.of(value), &mut own);
                value
            } else {
                self.expr(value, Want::Of(ty))
            };
            let label = label.as_ref().map(|label| Name {
                symbol: self.types.name(label),
                span: self.span,
            });
            given.push(Arg {
                param: ArgParam::Param(place as u32),
                label,
                value: ArgValue::Expr(value),
            });
        }
        // `T` of `log.info` is nothing that is given here.
        let type_args: Vec<Ty> = signature
            .type_params
            .iter()
            .map(|_| own.unwrap_or(Ty::INT))
            .collect();
        let put = |types: &mut Types, ty| match type_args.is_empty() {
            true => ty,
            false => types.substitute(ty, owner, &type_args),
        };
        let mut left_out = Vec::new();
        for (n, param) in signature.params.iter().enumerate() {
            let is_given = given
                .iter()
                .any(|arg| arg.param == ArgParam::Param(n as u32));
            if !is_given && param.default.is_some() {
                let ty = put(self.types, param.ty().expect("it takes a value"));
                left_out.push((n as u32, ty));
            }
        }
        let result = put(self.types, signature.result.ty().expect("it is written"));
        Signed {
            args: given,
            left_out,
            type_args,
            result,
        }
    }

    /// Finds what the type parameter in `param` stands for.
    fn solve(&self, param: Option<Ty>, given: Ty, own: &mut Option<Ty>) {
        let mut open = vec![(param.expect("it takes a value"), given)];
        while let Some((param, given)) = open.pop() {
            match (self.types.kind(param), self.types.kind(given)) {
                (TyKind::Param(_), _) => *own = own.or(Some(given)),
                (TyKind::List(a), TyKind::List(b))
                | (TyKind::Nullable(a), TyKind::Nullable(b))
                | (TyKind::Stream(a), TyKind::Stream(b)) => open.push((a, b)),
                (TyKind::Declared(a, all), TyKind::Declared(b, others)) if a == b => {
                    open.extend(all.iter().copied().zip(others.iter().copied()));
                }
                _ => {}
            }
        }
    }

    /// `Shelf.{ room, floor }`: some columns of each row.
    fn project(&mut self, operand: &ast::Expr, own: &ast::Projection) -> (Ty, ExprKind) {
        let subject = self.expr(operand, Want::Any);
        let of = self.of(subject);
        let (row, is_query) = match self.types.kind(of) {
            TyKind::Query(row) => (row, true),
            _ => (of, false),
        };
        let it = self.types.name("it");
        let origin = LocalOrigin::It(ryo_sema::hir::ItRole::Subject);
        let span = self.at(own.syntax().text_range());
        let it = self.body.local(it, row, span, origin);
        let mut entries = Vec::new();
        let mut fields = Vec::new();
        for entry in own.entries() {
            let token = entry.syntax_element();
            let token = token.into_node().map_or_else(
                || entry.syntax_element().into_token(),
                |node| node.first_child_or_token().and_then(|one| one.into_token()),
            );
            let name = self.name(&token.expect("only columns are known here"));
            let ty = self
                .types
                .field(row, name.symbol)
                .expect("it has the column")
                .ty;
            let subject = self.body.expr(row, name.span, ExprKind::Local(it));
            let read = ExprKind::Field {
                subject,
                name: name.symbol,
            };
            let value = self.body.expr(ty, name.span, read);
            entries.push(ProjectEntry::Field { name, value });
            fields.push(Field::new(name.symbol, ty, Presence::Required));
        }
        let made = self.types.record(&fields);
        let ty = if is_query {
            self.types.query(made)
        } else {
            made
        };
        let kind = ExprKind::Project {
            subject,
            it,
            entries,
        };
        (ty, kind)
    }
}

fn literal(kind: LiteralKind, token: &SyntaxToken) -> Literal {
    Literal {
        kind,
        text: token.text().into(),
        value: None,
    }
}

// ── What the tests ask ─────────────────────────────────────────────────────

/// The first report that is too long to be read, together with its hints.
fn too_long(reports: &[Diagnostic]) -> Option<&Diagnostic> {
    reports.iter().find(|one| {
        let hints: usize = one.hints().iter().map(|hint| hint.len()).sum();
        one.message().len() + hints >= 1200
    })
}

impl World {
    /// Runs `convert`, twice: the second time nothing happens.
    pub fn convert(&mut self) -> Vec<Diagnostic> {
        let reports = results::convert(&mut self.program);
        self.is_whole();
        let before = self.program.clone();
        assert_eq!(results::convert(&mut self.program), []);
        assert_eq!(self.program.bodies(), before.bodies());
        assert_eq!(too_long(&reports), None);
        reports
    }

    /// Runs `check` with every route known, twice: the second time it says the
    /// same and changes nothing.
    pub fn check(&mut self, assets: &[&str]) -> Vec<Diagnostic> {
        let is_asset = |file: &str| assets.contains(&file);
        self.check_with(true, &is_asset)
    }

    pub fn check_with(
        &mut self,
        knows_all_routes: bool,
        is_asset: &dyn Fn(&str) -> bool,
    ) -> Vec<Diagnostic> {
        let run = |world: &mut World| {
            links::check(
                &mut world.program,
                &world.routes,
                knows_all_routes,
                is_asset,
            )
        };
        let reports = run(self);
        self.is_whole();
        let before = self.program.clone();
        assert_eq!(run(self), reports);
        assert_eq!(self.program.bodies(), before.bodies());
        assert_eq!(too_long(&reports), None);
        reports
    }

    fn is_whole(&self) {
        if let Err(errors) = self.program.verify() {
            panic!("{errors:#?}\n{}", self.text);
        }
    }

    pub fn at(&self, span: Span) -> &str {
        &self.text[span.start() as usize..span.end() as usize]
    }

    /// Each report: the rule, and what stands at its place.
    pub fn reports<'w>(&'w self, reports: &[Diagnostic]) -> Vec<(String, &'w str)> {
        let show = |one: &Diagnostic| (one.rule().to_string(), self.at(one.span()));
        reports.iter().map(show).collect()
    }

    /// Writes a body anew: `write` makes the nodes and gives the root. The type
    /// of the result stays.
    pub fn rewrite(&mut self, name: &str, write: impl FnOnce(&mut Edit<'_>, &mut Types) -> ExprId) {
        let id = self.body_id(name);
        let edited = self.program.edit(id, |edit, types| {
            let made = write(edit, types);
            let root = edit.body().root;
            let ty = edit.body().expr(made).ty;
            let kind = ExprKind::Block(Block {
                stmts: Vec::new(),
                value: Some(made),
            });
            edit.replace(root, ty, kind);
        });
        edited.expect("the nodes are a tree");
        self.is_whole();
    }

    /// Requires these reports, in this order, one at each mark.
    pub fn expect(&self, reports: &[Diagnostic], expected: &[(&str, &str)]) {
        let found = self.reports(reports);
        let found: Vec<(&str, &str)> = found.iter().map(|(a, b)| (a.as_str(), *b)).collect();
        assert_eq!(found, expected, "{reports:#?}\n{}", self.text);
        let places: Vec<u32> = reports.iter().map(|one| one.span().start()).collect();
        assert_eq!(places, self.marks, "{}", self.text);
    }

    /// The body of the definition with this name, or of the last route.
    pub fn body(&self, name: &str) -> &Body {
        self.program.body(self.body_id(name))
    }

    pub fn body_id(&self, name: &str) -> BodyId {
        let program = &self.program;
        let is = |id: &DefId| {
            let def = program.def(*id);
            match def.name {
                Some(own) => program.types.text(own.symbol) == name,
                None => matches!(def.kind, DefKind::Route(_)) && name == "route",
            }
        };
        let mut own = program
            .defs()
            .ids()
            .filter(|&id| !matches!(program.def(id).parent, Parent::Library(_)) && is(&id));
        let own = own.next_back().expect("it is there");
        let id = program.bodies_of(BodyOwner::Def(own)).next();
        id.expect("it has a body")
    }

    /// The conversions of a body in the order of the source: the row, what it
    /// does, and what it stands around.
    pub fn conversions(&self, body: &Body) -> Vec<String> {
        let mut all = Vec::new();
        for (_, expr) in walked(body) {
            let ExprKind::ResultConversion(own) = &expr.kind else {
                continue;
            };
            let effects = own.effects.expect("it is known");
            let can_wait = own.can_wait.expect("it is known");
            let mut text = format!("{:?}", own.row);
            if effects.contains(ryo_sig::Effect::DbRead) {
                text += " reads";
            }
            if can_wait {
                text += " waits";
            }
            match own.operand {
                Some(value) => {
                    assert_eq!(body.expr(value).span, expr.span);
                    text += &format!(" `{}`", self.at(expr.span));
                }
                None => text += &format!(" at `{}`", self.at(expr.span)),
            }
            all.push(text);
        }
        all
    }

    /// The links of all bodies: what stands there, and where it leads.
    pub fn links(&self) -> Vec<(String, String)> {
        let mut all = Vec::new();
        for (_, body) in self.program.bodies().iter() {
            for (_, expr) in walked(body) {
                let ExprKind::Link { literal, target } = &expr.kind else {
                    continue;
                };
                let inside = body.expr(*literal);
                assert_eq!((inside.span, inside.ty), (expr.span, expr.ty));
                let target = match target {
                    LinkTarget::Route(def) => self.route(*def),
                    LinkTarget::Asset(file) => format!("asset {file}"),
                };
                all.push((self.at(expr.span).to_owned(), target));
            }
        }
        all
    }

    /// The verb and the path of a route as it is written, without its groups.
    pub fn route(&self, def: DefId) -> String {
        let DefKind::Route(route) = &self.program.def(def).kind else {
            panic!("it is no route");
        };
        let start = self.program.def(def).span.start() as usize;
        self.text[start..route.path.span.end() as usize].replace('"', "")
    }
}

/// The expressions that are entered, in order.
pub fn walked(body: &Body) -> Vec<(ExprId, &ryo_sema::hir::Expr)> {
    let entered = body.walk().filter_map(|event| match event {
        WalkEvent::Enter(Node::Expr(id)) => Some((id, body.expr(id))),
        _ => None,
    });
    entered.collect()
}

/// The bodies of a small program are what is written.
#[test]
fn a_program_with_bodies_is_whole() {
    use std::collections::BTreeMap;
    let world = world(
        "use std.log\n\
         table Shelf { room: str, floor: int }\n\
         fn there(n: int) -> Path? { if n > 2 { \"/a/{n}\" } }\n\
         fn show<T>(value: T) -> Response { respond(status: 201, value: value) }\n\
         get \"/a/{n}\" (n: int, f: () -> int) {\n\
           if n > 9 { return \"big\" }\n\
           match n { 0 => redirect(\"/\"), 1 => { log.info(\"one\") }\n\
             2 => Shelf.{ room }, 3 => show(n), 4 => show(<p title=\"x\">{n}</p>)\n\
             _ => throw NotFound(\"n\") }\n\
         }\n\
         test \"it\" { respond([1, 2]) catch e => throw e }\n",
    );
    let route = world.body("route");
    assert_eq!(
        world.program.types.show(route.result).to_string(),
        "Response"
    );
    let types: BTreeMap<String, usize> =
        walked(route)
            .iter()
            .fold(BTreeMap::new(), |mut all, (_, expr)| {
                *all.entry(world.program.types.show(expr.ty).to_string())
                    .or_default() += 1;
                all
            });
    assert_eq!(types["query<{ room: str }>"], 1, "{types:?}");
    let show = world.program.defs().iter().filter(|(_, def)| {
        matches!(def.kind, DefKind::Function(_)) && !matches!(def.parent, Parent::Library(_))
    });
    let bodies = show.map(|(id, _)| world.program.bodies_of(BodyOwner::Def(id)).count());
    assert_eq!(bodies.collect::<Vec<_>>(), [1, 2]);
}
