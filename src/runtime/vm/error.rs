use std::error::Error;
use std::fmt::{Display, Formatter};

use crate::core::span::Span;

#[derive(Debug, Clone)]
pub struct VmError {
    pub message: String,
    pub span: Option<Span>,
}

impl VmError {
    pub fn new(message: impl Into<String>, span: Option<Span>) -> Self {
        Self {
            message: message.into(),
            span,
        }
    }
}

impl Display for VmError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        if let Some(span) = self.span {
            write!(
                f,
                "[VM ERROR] {} (at {}..{})",
                self.message, span.start, span.end
            )
        } else {
            write!(f, "[VM ERROR] {}", self.message)
        }
    }
}

impl Error for VmError {}

#[derive(Debug, Clone)]
pub struct VmCompileError {
    pub message: String,
    pub span: Option<Span>,
}

impl VmCompileError {
    pub fn new(message: impl Into<String>, span: Option<Span>) -> Self {
        Self {
            message: message.into(),
            span,
        }
    }
}

impl Display for VmCompileError {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        if let Some(span) = self.span {
            write!(f, "{} (at {}..{})", self.message, span.start, span.end)
        } else {
            write!(f, "{}", self.message)
        }
    }
}

impl Error for VmCompileError {}
