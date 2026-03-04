use crate::core::span::Span;
use crate::runtime::functions::FunctionRegistry;
use crate::runtime::value::Value;

use super::opcode::OpCode;

#[derive(Debug, Clone)]
pub struct Instruction {
    pub opcode: OpCode,
    pub span: Option<Span>,
}

#[derive(Debug, Clone, Default)]
pub struct Chunk {
    pub code: Vec<Instruction>,
    pub constants: Vec<Value>,
    pub local_count: usize,
}

impl Chunk {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_constant(&mut self, value: Value) -> usize {
        let idx = self.constants.len();
        self.constants.push(value);
        idx
    }

    pub fn write(&mut self, opcode: OpCode, span: Option<Span>) {
        self.code.push(Instruction { opcode, span });
    }

    pub fn write_jump_if_false(&mut self, span: Option<Span>) -> usize {
        let at = self.code.len();
        self.write(OpCode::JumpIfFalse(usize::MAX), span);
        at
    }

    pub fn write_jump(&mut self, span: Option<Span>) -> usize {
        let at = self.code.len();
        self.write(OpCode::Jump(usize::MAX), span);
        at
    }

    pub fn write_jump_if_not_null(&mut self, span: Option<Span>) -> usize {
        let at = self.code.len();
        self.write(OpCode::JumpIfNotNull(usize::MAX), span);
        at
    }

    pub fn patch_jump(&mut self, at: usize, target: usize) {
        match &mut self.code[at].opcode {
            OpCode::JumpIfFalse(t)
            | OpCode::JumpIfNotNull(t)
            | OpCode::Jump(t)
            | OpCode::PushCatch(t) => *t = target,
            _ => panic!("patch_jump called on non-jump opcode"),
        }
    }

    pub fn write_push_catch(&mut self, span: Option<Span>) -> usize {
        let at = self.code.len();
        self.write(OpCode::PushCatch(usize::MAX), span);
        at
    }

    /// Resolve `CallName(name, arity)` → `Call(fn_idx, arity)` for known user
    /// functions.  This eliminates all string-based lookups in the hot loop.
    pub fn link(&mut self, registry: &FunctionRegistry) {
        for ins in &mut self.code {
            if let OpCode::CallName(name, arity) = &ins.opcode {
                if let Some(idx) = registry.get_index(name) {
                    ins.opcode = OpCode::Call(idx, *arity);
                }
            }
        }
    }
}
