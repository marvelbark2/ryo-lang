use crate::core::span::Span;

#[derive(Debug, Clone)]
pub struct Program {
    pub functions: Vec<FnDecl>, // NEW
    pub server: ServerDecl,
}

#[derive(Debug, Clone)]
pub struct FnDecl {
    pub span: Span,
    pub name: String,
    pub params: Vec<String>,
    pub body: Block,
    pub local_count: u16,
    pub memo: bool,
}

#[derive(Debug, Clone)]
pub struct ServerDecl {
    pub span: Span,
    pub routes: Vec<RouteDecl>,
}

#[derive(Debug, Clone)]
pub struct RouteDecl {
    pub span: Span,
    pub method: HttpMethod,
    pub path: String,
    pub handler: FnExpr,
    pub path_params: Vec<String>, // NEW
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum HttpMethod {
    Get,
    Post,
    Put,
    Patch,
    Delete,
    Head,
    Options,
}

#[derive(Debug, Clone)]
pub struct FnExpr {
    pub span: Span,
    pub params: Vec<String>,
    pub body: Block,
    pub local_count: u16,
}

#[derive(Debug, Clone)]
pub struct Block {
    pub span: Span,
    pub stmts: Vec<Stmt>,
}

#[derive(Debug, Clone)]
pub enum Stmt {
    Let {
        id: ExprId,
        span: Span,
        mutable: bool,
        name: String,
        init: Expr,
    },
    Return {
        span: Span,
        value: Expr,
    },
    If {
        span: Span,
        cond: Expr,
        then_: Block,
        else_: Option<Block>,
    },
    While {
        span: Span,
        cond: Expr,
        body: Block,
    },
    ForIn {
        span: Span,
        variable: Expr,      // loop variable name
        iterable: Box<Expr>, // expression that produces an array
        body: Block,
    },
    Expr {
        span: Span,
        expr: Expr,
    },

    Block(Block),

    Break {
        span: Span,
    },
    Continue {
        span: Span,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ExprId(pub u32);

#[derive(Clone, Debug)]
pub struct Expr {
    pub id: ExprId,
    pub span: Span,
    pub kind: ExprKind,
}

#[derive(Clone, Debug)]
pub enum ExprKind {
    Null,
    Bool(bool),
    Number(f64),
    Str(String),
    InterpolatedStr(Vec<Expr>),

    Ident(String),
    Index(Box<Expr>, Box<Expr>), // e.g. users[0]

    List(Vec<Expr>),
    Map(Vec<(MapKey, Expr)>),

    Call(Box<Expr>, Vec<Expr>),
    Member(Box<Expr>, String),
    OptMember(Box<Expr>, String),

    Unary(UnOp, Box<Expr>),
    Binary(Box<Expr>, BinOp, Box<Expr>),
    Assign(String, Box<Expr>),

    Coalesce(Box<Expr>, Box<Expr>),
    Catch(Box<Expr>, CatchHandler),
    Match {
        value: Box<Expr>,
        arms: Vec<(Pattern, Expr)>,
    },
}

#[derive(Clone, Debug)]
pub enum Pattern {
    Wildcard,
    Null,
    Bool(bool),
    Number(f64),
    Str(String),
    IStr(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Not, // !
    Neg, // -expr
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Eq,
    Ne,
    Lt,
    Lte,
    Gt,
    Gte,
    And,
    Or,
}

#[derive(Debug, Clone)]
pub enum CatchHandler {
    Block(Block),
    Arrow(Box<Expr>),
}

#[derive(Debug, Clone)]
pub enum MapKey {
    Ident(String),
    Str(String),
}
