//! Patterns (§3.8). Owned by T-FE-04 (Parser: statements, expressions and
//! patterns). No other task calls it.
//!
//! The functions here keep the laws of [`super::recover`]. An alternative
//! asks [`super::recover::stood_in`] first: such a name is a binding, or with
//! a `(` or `.` after it a case.
//!
//! At least one field in braces; parentheses and brackets may be empty. In
//! brackets no `,` after the last pattern, and nothing after a `...`.
