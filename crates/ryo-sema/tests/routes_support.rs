//! What the tests and the bench of routes share: they write a program in Ryo,
//! and get what the checker would leave of it, with `std` in front.
//!
//! The types, the sites and the names come from the parser, `names` and
//! `decl`. What follows here stands for the checker of bodies: it reads the
//! headers, asks for the type of each site of a route or a group, and writes the
//! smallest body that the verifier accepts. An expression that it does not
//! know becomes an error node, as one that the checker has refused.

#![forbid(unsafe_code)]

#[path = "decl_support.rs"]
mod decl_support;

use decl_support::{Solved, World};
use ryo_base::{FileId, Span, TextRange};
use ryo_sema::decl::Answers;
use ryo_sema::hir::{
    Arg, ArgParam, ArgValue, BinaryOp, Block, BodyBuilder, BodyKind, BodyOwner, Call, CallForm,
    Callee, DefKind, ExprId, ExprKind, FunctionDecl, GroupDecl, GroupMember, HeaderRef, HirError,
    LetDecl, Literal, LiteralKind, LocalId, LocalOrigin, NameRef, OptionDecl, Otherwise, Parent,
    Program, ProgramBuilder, RouteDecl, RouteParam, RoutePath, Segment, SiteKind, StmtKind, Target,
    UnaryOp, Verb,
};
use ryo_sema::names::Declaration;
use ryo_sema::ty::{
    DefId, Name, Param, ParamDefault, ParamForm, ResultType, Signature, SiteId, Ty, TypeRef,
};
use ryo_syntax::ast::{self, AstElement, AstNode, AstToken};
use ryo_syntax::kinds::SyntaxKind;
use ryo_syntax::tree::{SyntaxNode, SyntaxToken};
use std::collections::{BTreeMap, HashMap};

/// A program whose headers are set and whose sites have no bodies.
#[derive(Debug)]
pub struct Draft {
    pub builder: ProgramBuilder,
    /// The places of the marks in the source.
    pub marks: Vec<(FileId, u32)>,
    /// What the steps before have reported.
    pub earlier: Vec<String>,
    values: HashMap<SiteId, ast::Expr>,
    named: HashMap<String, DefId>,
}

/// Reads a program of one file.
pub fn draft(text: &str) -> Draft {
    draft_files(&[("main.ryo", text)])
}

/// Reads a program of these files, each a name and its text.
pub fn draft_files(texts: &[(&str, &str)]) -> Draft {
    let solved = World::new(texts).over_std().solve();
    let earlier = solved.all_reports();
    let Solved {
        marks,
        names,
        program: mut builder,
        answers,
        files,
        ..
    } = solved;
    let mut nodes = HashMap::new();
    for file in files.iter().flat_map(|files| files.files()) {
        let mut todo = vec![SyntaxNode::new_root(file.tree.clone())];
        while let Some(node) = todo.pop() {
            todo.extend(node.children());
            nodes.insert((file.file, node.id()), node);
        }
    }
    let mut named = HashMap::new();
    let mut within: BTreeMap<DefId, Vec<DefId>> = BTreeMap::new();
    for (id, def) in builder.program().defs().iter() {
        if let Parent::Def(parent) = def.parent {
            within.entry(parent).or_default().push(id);
        }
        if let (Some(name), Parent::Module(_)) = (def.name, def.parent) {
            named.insert(builder.types().text(name.symbol).to_owned(), id);
        }
    }
    let mut values = HashMap::new();
    // A route behind `=>` copies the header of its function.
    let is_late = |kind| matches!(kind, SyntaxKind::ROUTE_DECL | SyntaxKind::GROUP_DECL);
    let mut all: Vec<Declaration> = names.declarations().copied().collect();
    all.sort_by_key(|one| is_late(one.kind));
    for one in all {
        let node = nodes[&(one.file, one.node)].clone();
        // No route can name a function with type parameters.
        if ast::FnDecl::cast(node.clone()).is_some_and(|own| own.type_params().is_some()) {
            named.retain(|_, def| *def != one.def);
        }
        let mut head = Head {
            builder: &mut builder,
            answers: &answers,
            file: one.file,
            def: one.def,
            values: &mut values,
        };
        let kind = match one.kind {
            SyntaxKind::FN_DECL => head.function(&cast(node)),
            SyntaxKind::LET_DECL => head.top_let(&cast(node)),
            SyntaxKind::ROUTE_DECL => head.route(&cast(node), &named),
            SyntaxKind::GROUP_DECL => {
                head.group(&cast(node), within.get(&one.def).map_or(&[], |all| all))
            }
            _ => continue,
        };
        builder.set_kind(one.def, kind);
    }
    Draft {
        builder,
        marks,
        earlier,
        values,
        named,
    }
}

fn cast<T: AstNode>(node: SyntaxNode) -> T {
    T::cast(node).expect("the declaration is of this kind")
}

struct Head<'h> {
    builder: &'h mut ProgramBuilder,
    answers: &'h Answers,
    file: FileId,
    def: DefId,
    values: &'h mut HashMap<SiteId, ast::Expr>,
}

impl Head<'_> {
    fn name(&mut self, text: &str, start: u32) -> Name {
        Name {
            symbol: self.builder.name(text),
            span: Span::new(self.file, TextRange::at(start, text.len() as u32)),
        }
    }

    fn token(&mut self, token: Option<SyntaxToken>) -> Name {
        let token = token.expect("the name is written");
        self.name(token.text(), token.text_range().start())
    }

    fn ty(&self, node: Option<ast::Type>) -> TypeRef {
        let range = node.expect("the type is written").syntax_element();
        let range = range.text_range();
        let written = self.answers.written(self.file, range.start());
        written.map_or(
            TypeRef {
                ty: Ty::ERROR,
                span: Span::new(self.file, range),
            },
            |written| written.ty,
        )
    }

    fn site(&mut self, value: Option<ast::Expr>) -> Option<SiteId> {
        let value = value?;
        let start = value.syntax_element().text_range().start();
        let site = self.answers.site(self.def, start)?;
        self.values.insert(site, value);
        Some(site)
    }

    fn function(&mut self, node: &ast::FnDecl) -> DefKind {
        let params = node.params().into_iter().flat_map(|list| list.params());
        let params = params.map(|param| {
            let TypeRef { ty, span } = self.ty(param.ty());
            Param {
                name: self.token(param.name()),
                form: ParamForm::Value(ty),
                type_span: span,
                default: self
                    .site(param.default())
                    .map_or(ParamDefault::None, ParamDefault::Site),
            }
        });
        let params = params.collect();
        let written = node.ret().map(|ty| self.ty(Some(ty)));
        DefKind::Function(FunctionDecl {
            signature: Signature {
                type_params: Vec::new(),
                params,
                result: written.map_or(ResultType::Inferred(Some(Ty::VOID)), ResultType::Written),
            },
            component: false,
        })
    }

    /// Only a literal has a type without its body.
    fn top_let(&mut self, node: &ast::LetDecl) -> DefKind {
        let written = node.ty().map(|ty| self.ty(Some(ty)));
        let value = node.value();
        let ty = written.map(|ty| ty.ty);
        let ty = ty.or_else(|| literal(value.as_ref()?).map(|(_, ty)| ty));
        DefKind::Let(LetDecl {
            written,
            ty: Some(ty.unwrap_or(Ty::ERROR)),
            order: None,
        })
    }

    fn route(&mut self, node: &ast::RouteDecl, named: &HashMap<String, DefId>) -> DefKind {
        let params = node.params().into_iter().flat_map(|list| list.params());
        let mut params: Vec<RouteParam> = params
            .map(|param| RouteParam {
                name: self.token(param.name()),
                ty: self.ty(param.ty()),
                scope: self.site(param.source()),
                default: self.site(param.default()),
                origin: None,
            })
            .collect();
        let handler = node.handler().map(|name| {
            let last = name.segments().last();
            let name = self.token(last.clone());
            let def = last.and_then(|last| named.get(last.text()));
            let kind = def.map(|&def| (def, &self.builder.program().def(def).kind));
            let target = match kind {
                Some((def, DefKind::Function(function))) => {
                    let own = function.signature.params.iter();
                    params = own
                        .map(|param| RouteParam {
                            name: param.name,
                            ty: TypeRef {
                                ty: param.ty().expect("it takes a value"),
                                span: param.type_span,
                            },
                            scope: None,
                            default: None,
                            origin: None,
                        })
                        .collect();
                    Target::Def(def)
                }
                _ => Target::Error,
            };
            HeaderRef { name, target }
        });
        let verb = match node.verb().expect("it has a verb").kind() {
            SyntaxKind::POST_KW => Verb::Post,
            SyntaxKind::PUT_KW => Verb::Put,
            SyntaxKind::PATCH_KW => Verb::Patch,
            SyntaxKind::DELETE_KW => Verb::Delete,
            SyntaxKind::WS_KW => Verb::Ws,
            _ => Verb::Get,
        };
        DefKind::Route(RouteDecl {
            verb,
            path: self.path(&node.path().expect("it has a path")),
            params,
            options: self.options(node.options()),
            handler,
        })
    }

    fn group(&mut self, node: &ast::GroupDecl, inner: &[DefId]) -> DefKind {
        let program = self.builder.program();
        let start = |def: DefId| program.def(def).span.start();
        let mut members: Vec<(u32, GroupMember)> = inner
            .iter()
            .map(|&def| (start(def), GroupMember::Def(def)))
            .collect();
        for one in node.members() {
            if let ast::GroupMember::RequireStmt(guard) = one {
                let start = guard.syntax().text_range().start();
                let site = self.answers.site(self.def, start);
                members.extend(site.map(|site| (start, GroupMember::Guard(site))));
            }
        }
        members.sort_by_key(|(start, _)| *start);
        DefKind::Group(GroupDecl {
            path: node.path().map(|path| self.path(&path)),
            options: self.options(node.options()),
            members: members.into_iter().map(|(_, member)| member).collect(),
        })
    }

    fn path(&mut self, token: &SyntaxToken) -> RoutePath {
        let mut at = token.text_range().start() + 1;
        let mut segments = Vec::new();
        for part in token.text().trim_matches('"').split('/') {
            let start = at;
            at += part.len() as u32 + 1;
            if part.is_empty() {
                continue;
            }
            let braced = part.strip_prefix('{');
            segments.push(match braced.and_then(|part| part.strip_suffix('}')) {
                None => Segment::Literal {
                    text: part.into(),
                    span: Span::new(self.file, TextRange::at(start, part.len() as u32)),
                },
                Some(inner) => match (inner.strip_suffix("..."), inner.split_once('.')) {
                    (Some(rest), _) => Segment::Rest(self.name(rest, start + 1)),
                    (None, Some((name, field))) => Segment::Param {
                        name: self.name(name, start + 1),
                        field: Some(self.name(field, start + 2 + name.len() as u32)),
                    },
                    (None, None) => Segment::Param {
                        name: self.name(inner, start + 1),
                        field: None,
                    },
                },
            });
        }
        RoutePath {
            segments,
            span: Span::new(self.file, token.text_range()),
        }
    }

    fn options(&mut self, node: Option<ast::Options>) -> Vec<OptionDecl> {
        let record = node.and_then(|node| node.record());
        let entries = record.into_iter().flat_map(|record| record.entries());
        let mut options: Vec<OptionDecl> = Vec::new();
        for entry in entries {
            let (name, value) = match entry {
                ast::RecEntry::Lower(token) => (
                    self.token(Some(token.clone())),
                    Some(ast::Expr::Lower(token)),
                ),
                ast::RecEntry::Node(node) => {
                    let Some(label) = node.label() else { continue };
                    let label = label.syntax().clone();
                    (self.token(Some(label)), node.value())
                }
            };
            let is_first = options.iter().all(|one| one.name.symbol != name.symbol);
            if let (Some(site), true) = (self.site(value), is_first) {
                options.push(OptionDecl { name, site });
            }
        }
        options
    }
}

/// How a literal is written, and its type.
fn literal(value: &ast::Expr) -> Option<(Literal, Ty)> {
    let ast::Expr::Literal(value) = value else {
        return None;
    };
    let token = value.syntax_element().into_token()?;
    let (kind, ty) = match token.kind() {
        SyntaxKind::TRUE_KW => (LiteralKind::True, Ty::BOOL),
        SyntaxKind::FALSE_KW => (LiteralKind::False, Ty::BOOL),
        SyntaxKind::STRING => (LiteralKind::Str, Ty::STR),
        SyntaxKind::RAW_STRING => (LiteralKind::RawStr, Ty::STR),
        SyntaxKind::INT => (LiteralKind::Int, Ty::INT),
        SyntaxKind::DURATION => (LiteralKind::Duration, Ty::DURATION),
        _ => return None,
    };
    let literal = Literal {
        kind,
        text: token.text().into(),
        value: None,
    };
    Some((literal, ty))
}

impl Draft {
    /// The sites of routes and groups.
    pub fn sites(&self) -> Vec<SiteId> {
        let program = self.builder.program();
        let is_own = |def| {
            let kind = &program.def(def).kind;
            matches!(kind, DefKind::Route(_) | DefKind::Group(_))
        };
        let all = program.sites().iter();
        all.filter(|(_, site)| is_own(site.owner))
            .map(|(id, _)| id)
            .collect()
    }

    /// Writes the bodies of a builder, which is this one's or made from it, and
    /// finishes the program if the verifier accepts it.
    pub fn finish(&self, mut builder: ProgramBuilder) -> Result<Program, Vec<HirError>> {
        let (values, named) = (&self.values, &self.named);
        let mut bodies = Vec::new();
        let program = builder.program();
        for (id, def) in program.defs().iter() {
            let Some(kind) = def.kind.body_kind() else {
                continue;
            };
            let mut write = Write::new(program, named, BodyOwner::Def(id), kind, def.span);
            match &def.kind {
                DefKind::Route(route) => {
                    for (n, param) in route.params.iter().enumerate() {
                        write.param(param.name, param.ty.ty, LocalOrigin::Param(n as u32));
                    }
                }
                other => {
                    let signature = other.signature().into_iter();
                    for (n, param) in signature.flat_map(|one| &one.params).enumerate() {
                        let ty = param.ty().expect("it takes a value");
                        write.param(param.name, ty, LocalOrigin::Param(n as u32));
                    }
                }
            }
            bodies.push(write.finish(None));
        }
        for (id, site) in program.sites().iter() {
            let owner = BodyOwner::Site(id);
            let mut write = Write::new(program, named, owner, site.kind.body_kind(), site.span);
            if let (SiteKind::Scope(n), DefKind::Route(route)) =
                (site.kind, &program.def(site.owner).kind)
            {
                let end = route.params.len().min(n as usize);
                write.earlier = &route.params[..end];
            }
            // What a default is worth asks for conversions, which nobody reads here.
            let is_default = matches!(site.kind, SiteKind::ParamDefault(_));
            bodies.push(write.finish(values.get(&id).filter(|_| !is_default)));
        }
        for body in bodies {
            builder.body(body);
        }
        builder.finish()
    }
}

/// A body that is being written.
struct Write<'w> {
    program: &'w Program,
    named: &'w HashMap<String, DefId>,
    body: BodyBuilder,
    kind: BodyKind,
    span: Span,
    earlier: &'w [RouteParam],
    read: HashMap<u32, LocalId>,
}

impl<'w> Write<'w> {
    fn new(
        program: &'w Program,
        named: &'w HashMap<String, DefId>,
        owner: BodyOwner,
        kind: BodyKind,
        span: Span,
    ) -> Write<'w> {
        Write {
            program,
            named,
            body: BodyBuilder::new(owner, kind, span),
            kind,
            span,
            earlier: &[],
            read: HashMap::new(),
        }
    }

    fn param(&mut self, name: Name, ty: Ty, origin: LocalOrigin) -> LocalId {
        self.body.param(name.symbol, ty, name.span, origin)
    }

    fn error(&mut self) -> ExprId {
        let kind = ExprKind::Error(Vec::new());
        self.body.expr(Ty::ERROR, self.span, kind)
    }

    fn finish(mut self, value: Option<&ast::Expr>) -> ryo_sema::hir::Body {
        let mut root = match value {
            Some(value) => self.expr(value),
            None => self.error(),
        };
        let mut result = self.body.exprs()[root].ty;
        if self.kind == BodyKind::Guard {
            let error = self.error();
            let otherwise = Otherwise::Error(error);
            let cond = root;
            let kind = StmtKind::Require { cond, otherwise };
            let block = Block {
                stmts: vec![self.body.stmt(self.span, kind)],
                value: None,
            };
            result = Ty::VOID;
            root = self.body.expr(result, self.span, ExprKind::Block(block));
        }
        let body = self.body.finish(root, result, &self.program.types);
        body.expect("the nodes are a tree")
    }

    fn expr(&mut self, value: &ast::Expr) -> ExprId {
        let range = value.syntax_element().text_range();
        let span = Span::new(self.span.file, range);
        let of = |write: &Self, id: ExprId| write.body.exprs()[id].ty;
        let found = match value {
            ast::Expr::Literal(_) => literal(value).map(|(it, ty)| (ty, ExprKind::Literal(it))),
            ast::Expr::Primary(inside) => match inside.inner() {
                Some(inner) => return self.expr(&inner),
                None => None,
            },
            ast::Expr::Lower(name) => self.name(name.text()),
            ast::Expr::Unary(unary) => unary.operand().map(|operand| {
                let operand = self.expr(&operand);
                let op = UnaryOp::Not;
                (Ty::BOOL, ExprKind::Unary { op, operand })
            }),
            ast::Expr::Additive(sum) => sum.lhs().zip(sum.rhs()).map(|(left, right)| {
                let (left, right) = (self.expr(&left), self.expr(&right));
                let op = BinaryOp::Add;
                let ty = of(self, left);
                (ty, ExprKind::Binary { op, left, right })
            }),
            ast::Expr::Postfix(postfix) => self.postfix(postfix, span),
            _ => None,
        };
        match found {
            Some((ty, kind)) => self.body.expr(ty, span, kind),
            None => self.error(),
        }
    }

    /// A parameter before this one, or a top-level `let`.
    fn name(&mut self, name: &str) -> Option<(Ty, ExprKind)> {
        let types = &self.program.types;
        let mut own = self.earlier.iter();
        if let Some(n) = own.position(|param| types.text(param.name.symbol) == name) {
            let (param, n) = (&self.earlier[n], n as u32);
            let known = self.read.get(&n).copied();
            let origin = LocalOrigin::Earlier(n);
            let local = known.unwrap_or_else(|| self.param(param.name, param.ty.ty, origin));
            self.read.insert(n, local);
            return Some((param.ty.ty, ExprKind::Local(local)));
        }
        let &def = self.named.get(name)?;
        let DefKind::Let(decl) = &self.program.def(def).kind else {
            return None;
        };
        Some((decl.ty?, ExprKind::Name(NameRef::Let(def))))
    }

    /// `f(x)` for a function of the program, or a relation to many rows.
    fn postfix(&mut self, node: &ast::PostfixNode, span: Span) -> Option<(Ty, ExprKind)> {
        let operand = node.operand()?;
        if let (Some(args), ast::Expr::Lower(name)) = (node.call_args(), &operand) {
            let &def = self.named.get(name.text())?;
            let DefKind::Function(function) = &self.program.def(def).kind else {
                return None;
            };
            let result = function.signature.result.ty()?;
            let mut given = Vec::new();
            for (n, arg) in args.args().enumerate() {
                let ast::Arg::Expr(value) = arg else {
                    return None;
                };
                given.push(Arg {
                    param: ArgParam::Param(n as u32),
                    label: None,
                    value: ArgValue::Expr(self.expr(&value)),
                });
            }
            let range = name.text_range();
            let call = Call {
                callee: Callee::Function {
                    def,
                    type_args: Vec::new(),
                },
                args: given,
                defaults: Vec::new(),
                form: CallForm::Plain,
                name: Span::new(span.file, range),
            };
            return Some((result, ExprKind::Call(call)));
        }
        None
    }
}

/// A program with one of each thing that is written here comes out whole.
#[test]
fn a_draft_becomes_a_whole_program() {
    let draft = draft(
        "let closed = true\ntable Shelf { room: str unique }\n\
         fn all() -> query<Shelf> { Shelf }\nfn show(shelf: Shelf) -> str { \"\" }\n\
         group \"/a\" with { public: !closed } {\nrequire closed\n\
         get \"/{shelf}\" (shelf: Shelf in all(), n: int = 1) with { host: \"a\" } { \"\" }\n\
         ^post \"/{shelf.room}/{rest...}\" => show }\n",
    );
    assert_eq!(draft.earlier, [""; 0]);
    assert_eq!(draft.marks.len(), 1);
    // Two options, a guard, a scope and a default.
    assert_eq!(draft.sites().len(), 5);
    let program = draft.finish(draft.builder.clone());
    assert!(program.is_ok(), "{:?}", program.err());
}
