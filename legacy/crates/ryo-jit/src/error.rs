//! JIT compilation errors.

use std::fmt;

#[derive(Debug)]
pub enum JitError {
    /// The expression uses features that can't be JIT-compiled.
    /// The route should fall back to the tree-walk executor.
    Unsupported(String),
    /// Cranelift codegen / module error.
    Codegen(String),
    /// JIT setup error (ISA, flags, etc.).
    Setup(String),
}

impl fmt::Display for JitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JitError::Unsupported(msg) => write!(f, "JIT unsupported: {msg}"),
            JitError::Codegen(msg) => write!(f, "JIT codegen error: {msg}"),
            JitError::Setup(msg) => write!(f, "JIT setup error: {msg}"),
        }
    }
}

impl std::error::Error for JitError {}

impl From<cranelift_module::ModuleError> for JitError {
    fn from(e: cranelift_module::ModuleError) -> Self {
        JitError::Codegen(e.to_string())
    }
}

impl From<cranelift_codegen::CodegenError> for JitError {
    fn from(e: cranelift_codegen::CodegenError) -> Self {
        JitError::Codegen(e.to_string())
    }
}
