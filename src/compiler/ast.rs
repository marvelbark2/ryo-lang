use crate::core::span::Span;

#[derive(Debug, Clone)]
pub struct Program {
    pub functions: Vec<FnDecl>, // NEW
    pub server: ServerDecl,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TypeAnnotation {
    Str,
    Int,
    Float,
    Num,
    Bool,
    List,
    Map,
    Any,
}

impl std::fmt::Display for TypeAnnotation {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TypeAnnotation::Str => write!(f, "str"),
            TypeAnnotation::Int => write!(f, "int"),
            TypeAnnotation::Float => write!(f, "float"),
            TypeAnnotation::Num => write!(f, "num"),
            TypeAnnotation::Bool => write!(f, "bool"),
            TypeAnnotation::List => write!(f, "list"),
            TypeAnnotation::Map => write!(f, "map"),
            TypeAnnotation::Any => write!(f, "any"),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub name: String,
    pub type_ann: Option<TypeAnnotation>,
}

impl Param {
    pub fn untyped(name: String) -> Self {
        Self {
            name,
            type_ann: None,
        }
    }

    pub fn typed(name: String, type_ann: TypeAnnotation) -> Self {
        Self {
            name,
            type_ann: Some(type_ann),
        }
    }
}

#[derive(Debug, Clone)]
pub struct FnDecl {
    pub span: Span,
    pub name: String,
    pub params: Vec<Param>,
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
    pub params: Vec<Param>,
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
    Emit {
        span: Span,
        value: Expr,
    },
    EmitFrom {
        span: Span,
        value: Expr,
    },
    Loop {
        span: Span,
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
    Pipe(Box<Expr>, Box<Expr>),     // expr |> expr (lazy pipeline)
    Stream(Block),                  // stream { ... emit ... }
    Lambda(Vec<String>, Box<Expr>), // x => expr  or  (x, y) => expr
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
    Block(Option<String>, Block),
    Arrow(Option<String>, Box<Expr>),
}

#[derive(Debug, Clone)]
pub enum MapKey {
    Ident(String),
    Str(String),
}
