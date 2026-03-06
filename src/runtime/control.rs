use super::value::Value;

#[derive(Debug)]
pub enum RuntimeControl {
    Return(Value),
    Break,
    Continue,
    Error(String),
    Throw(Value),
    Emit(Value),
}
