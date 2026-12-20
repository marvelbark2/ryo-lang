use ryo_core::span::Span;

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
    /// 1-based source line (used by the shell block parser to group commands)
    pub line: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    // literals
    Ident(String),
    Number(f64),
    Duration(f64, String),
    ByteSize(usize),
    Str(String),
    IStr(String), // interpolated string, e.g. $"Hello {name}"
    // keywords
    KwServer,
    KwFn,
    KwMemo,
    KwReturn,
    KwContinue,
    KwBreak,
    KwLet,
    KwMut,
    KwIf,
    KwElse,
    KwCatch,
    KwWhile,
    KwFor,
    KwIn,
    KwMatch,
    KwIs,

    KwGet,
    KwPost,
    KwPut,
    KwPatch,
    KwDelete,
    KwHead,
    KwOptions,

    KwTrue,
    KwFalse,
    KwNull,

    KwStream,
    KwEmit,
    KwLoop,
    KwImport,
    KwFrom,
    KwDefer,
    KwType,
    KwStruct,
    KwEvent,
    KwWhere,
    KwHtml,
    KwState,
    KwThrow,
    KwUse,
    KwStatic,
    KwWs,
    KwUpgrade,
    KwCleanup,
    KwOn,
    KwSubscribe,
    KwReject,
    KwProtocol,
    KwConfig,
    KwParallel,
    KwInterface,
    KwHeaders,
    KwCookies,
    KwClient,

    // Scheduling
    KwSchedule,
    KwEvery,
    KwCron,

    // Testing
    KwTest,
    KwFixture,
    KwAssert,
    KwAssertApprox,

    // Middleware v2
    KwMiddleware,
    KwProvide,
    KwGroup,
    KwWith,
    KwWithout,

    // Store
    KwStore,

    // Telemetry
    KwTelemetry,
    KwTrace,

    // Lifecycle
    KwResource,

    // Shell execution
    KwSh,
    KwShell,

    // punctuation / operators
    LBrace,
    RBrace,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Comma,
    Colon,
    Semi,
    Underscore,

    Dot,
    At,
    QDot, // ?.
    QQ,   // ??
    Bang,
    Minus,
    Plus,
    Star,
    Slash,
    Percent,

    Eq,
    EqEq,
    Neq,
    Lt,
    Lte,
    Gt,
    Gte,

    AndAnd,
    OrOr,

    Arrow,    // =>
    Pipe,     // |>
    PlusEq,   // +=
    Question, // ?
    Dollar,   // $ (used for ${expr} in html blocks)
    Hash,     // # (used for #[test] attributes)
    Eof,
}

impl TokenKind {
    pub fn is_route_method(&self) -> bool {
        matches!(
            self,
            TokenKind::KwGet
                | TokenKind::KwPost
                | TokenKind::KwPut
                | TokenKind::KwPatch
                | TokenKind::KwDelete
                | TokenKind::KwHead
                | TokenKind::KwOptions
        )
    }

    /// Return the string representation if this keyword can also serve as
    /// a plain identifier (contextual keyword).  HTTP verbs, `state`,
    /// `event`, `from`, and `html` are only special inside specific
    /// syntactic positions (server blocks, imports, etc.), so they should
    /// be usable as method / variable / field names elsewhere.
    pub fn as_contextual_ident(&self) -> Option<&'static str> {
        match self {
            TokenKind::KwGet => Some("get"),
            TokenKind::KwPost => Some("post"),
            TokenKind::KwPut => Some("put"),
            TokenKind::KwPatch => Some("patch"),
            TokenKind::KwDelete => Some("delete"),
            TokenKind::KwHead => Some("head"),
            TokenKind::KwOptions => Some("options"),
            TokenKind::KwState => Some("state"),
            TokenKind::KwEvent => Some("event"),
            TokenKind::KwFrom => Some("from"),
            TokenKind::KwHtml => Some("html"),
            TokenKind::KwUse => Some("use"),
            TokenKind::KwStatic => Some("static"),
            TokenKind::KwOn => Some("on"),
            TokenKind::KwSubscribe => Some("subscribe"),
            TokenKind::KwUpgrade => Some("upgrade"),
            TokenKind::KwCleanup => Some("cleanup"),
            TokenKind::KwReject => Some("reject"),
            TokenKind::KwProtocol => Some("protocol"),
            TokenKind::KwConfig => Some("config"),
            TokenKind::KwType => Some("type"),
            TokenKind::KwSchedule => Some("schedule"),
            TokenKind::KwEvery => Some("every"),
            TokenKind::KwCron => Some("cron"),
            TokenKind::KwHeaders => Some("headers"),
            TokenKind::KwCookies => Some("cookies"),
            TokenKind::KwClient => Some("client"),
            TokenKind::KwTest => Some("test"),
            TokenKind::KwFixture => Some("fixture"),
            TokenKind::KwAssert => Some("assert"),
            TokenKind::KwAssertApprox => Some("assert_approx"),
            TokenKind::KwMiddleware => Some("middleware"),
            TokenKind::KwProvide => Some("provide"),
            TokenKind::KwGroup => Some("group"),
            TokenKind::KwWith => Some("with"),
            TokenKind::KwWithout => Some("without"),
            TokenKind::KwTelemetry => Some("telemetry"),
            TokenKind::KwTrace => Some("trace"),
            TokenKind::KwShell => Some("shell"),
            TokenKind::KwSh => Some("sh"),
            TokenKind::KwResource => Some("resource"),
            TokenKind::KwStream => Some("stream"),
            TokenKind::KwEmit => Some("emit"),
            _ => None,
        }
    }
}
