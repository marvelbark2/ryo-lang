use crate::span::Span;

#[derive(Debug, Clone)]
pub struct LexError {
    pub span: Span,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct ParseError {
    pub span: Span,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct SemanticError {
    pub span: Span,
    pub code: SemanticErrorCode,
    pub message: String,
}

impl std::fmt::Display for SemanticError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?} at {:?}: {}", self.code, self.span, self.message)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SemanticErrorCode {
    UndefinedVariable,
    DuplicateVariable,
    ReturnOutsideFunction,
    InvalidServerShape,
    TooManyLocals,
    InvalidAssignmentTarget,
    IllegalParallelDependency,
    InterfaceComplianceError,
    InvalidBodyOnGet,
    ImmutableState,
    FunctionInMap,
    FunctionInList,
    FunctionInStruct,
    FunctionAsLetBinding,
    StoreRuleViolation,
    UndefinedTypeMember,
    /// Bare state field name used in route handler (e.g. `counter` instead of `state.counter`).
    BareStoreName,
    /// Request data accessed without a `(req)` param declared on the route.
    MissingReqParam,
    /// `emit value` used outside an SSE route context.
    EmitOutsideSse,
    /// A throwable operation can escape without an enclosing `catch`.
    UncaughtThrowable,
    /// A `StructInit` omits a field declared on a sealed struct type.
    MissingStructField,
    /// A `parallel(source){…}` stream mismatches emit and assignment: it either
    /// emits but discards the result, or is assigned but never emits.
    InvalidParallelStream,
    /// More than 65_535 unique compiled SQL queries in a single program —
    /// the `query_id` namespace (u16) overflowed.
    QueryRegistryOverflow,
}
