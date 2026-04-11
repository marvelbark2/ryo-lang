use crate::core::span::Span;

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
}
