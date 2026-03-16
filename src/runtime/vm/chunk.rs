use std::collections::HashMap;
use std::sync::Arc;

use crate::core::span::Span;
use crate::runtime::functions::FunctionRegistry;
use crate::runtime::value::Value;

use super::opcode::OpCode;

#[derive(Debug, Clone, Default)]
pub struct Chunk {
    /// Flat opcode stream — each entry is `Copy` and ≈ 8 bytes.
    pub code: Vec<OpCode>,
    /// Debug spans, parallel to `code` (same length / index).
    /// Kept separate so that the hot instruction stream stays small.
    pub spans: Vec<Option<Span>>,
    pub constants: Vec<Value>,
    /// Interned string table for opcode operands (globals, members, …).
    pub strings: Vec<String>,
    /// Reverse index for interned strings (string -> index in `strings`).
    string_index: HashMap<String, u32>,
    /// Key-set table for `MakeMap` instructions.
    pub map_key_sets: Vec<Vec<String>>,
    /// Compiled sub-chunks for closure/lambda bodies.
    pub closures: Vec<Arc<Chunk>>,
    pub local_count: usize,
}

impl Chunk {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_constant(&mut self, value: Value) -> u32 {
        let idx = self.constants.len() as u32;
        self.constants.push(value);
        idx
    }

    /// Intern a string, returning its index in `self.strings`.
    pub fn intern_string(&mut self, s: &str) -> u32 {
        if let Some(idx) = self.string_index.get(s) {
            return *idx;
        }
        let idx = self.strings.len() as u32;
        let owned = s.to_owned();
        self.strings.push(owned.clone());
        self.string_index.insert(owned, idx);
        idx
    }

    /// Store a set of map keys, returning its index in `self.map_key_sets`.
    pub fn add_map_keys(&mut self, keys: Vec<String>) -> u32 {
        let idx = self.map_key_sets.len() as u32;
        self.map_key_sets.push(keys);
        idx
    }

    /// Store a closure (lambda sub-chunk), returning its index in `self.closures`.
    pub fn add_closure(&mut self, chunk: Arc<Chunk>) -> u32 {
        let idx = self.closures.len() as u32;
        self.closures.push(chunk);
        idx
    }

    pub fn write(&mut self, opcode: OpCode, span: Option<Span>) {
        self.code.push(opcode);
        self.spans.push(span);
    }

    pub fn write_jump_if_false(&mut self, span: Option<Span>) -> usize {
        let at = self.code.len();
        self.write(OpCode::JumpIfFalse(u32::MAX), span);
        at
    }

    pub fn write_jump(&mut self, span: Option<Span>) -> usize {
        let at = self.code.len();
        self.write(OpCode::Jump(u32::MAX), span);
        at
    }

    pub fn write_jump_if_true(&mut self, span: Option<Span>) -> usize {
        let at = self.code.len();
        self.write(OpCode::JumpIfTrue(u32::MAX), span);
        at
    }

    pub fn write_jump_if_not_null(&mut self, span: Option<Span>) -> usize {
        let at = self.code.len();
        self.write(OpCode::JumpIfNotNull(u32::MAX), span);
        at
    }

    pub fn patch_jump(&mut self, at: usize, target: usize) {
        let target = target as u32;
        match &mut self.code[at] {
            OpCode::JumpIfFalse(t)
            | OpCode::JumpIfTrue(t)
            | OpCode::JumpIfNotNull(t)
            | OpCode::Jump(t)
            | OpCode::PushCatch(t) => *t = target,
            _ => panic!("patch_jump called on non-jump opcode"),
        }
    }

    pub fn write_push_catch(&mut self, span: Option<Span>) -> usize {
        let at = self.code.len();
        self.write(OpCode::PushCatch(u32::MAX), span);
        at
    }

    /// Resolve `CallName(str_idx, arity)` → `Call(fn_idx, arity)` for known
    /// user functions.  Eliminates all string-based lookups in the hot loop.
    pub fn link(&mut self, registry: &FunctionRegistry) {
        for op in &mut self.code {
            if let OpCode::CallName(str_idx, arity) = *op {
                let name = &self.strings[str_idx as usize];
                if let Some(fn_idx) = registry.get_index(name) {
                    *op = OpCode::Call(fn_idx as u32, arity);
                }
            }
        }
    }

    // ── Peephole Optimizer ────────────────────────────────────────────

    /// Fuse common instruction sequences into superinstructions, then
    /// compact the code array (remove `Nop` slots, remap jump targets).
    pub fn optimize(&mut self) {
        let len = self.code.len();
        if len < 2 {
            return;
        }

        // 1. Identify jump targets — fusion must not cross these boundaries.
        let mut is_target = vec![false; len + 1]; // +1 for past-end targets
        for op in &self.code {
            if let Some(t) = jump_target(*op) {
                let t = t as usize;
                if t <= len {
                    is_target[t] = true;
                }
            }
        }

        // 2. Fuse sequences, replacing consumed instructions with Nop.
        let mut i = 0;
        while i < len {
            let can_fuse_1 = i + 1 < len && !is_target[i + 1];
            let can_fuse_2 = can_fuse_1 && i + 2 < len && !is_target[i + 2];

            // ── 3-wide: GetLocal + Constant + (Lte|Lt|Sub|Add) ──────
            if can_fuse_2
                && let (OpCode::GetLocal(slot), OpCode::Constant(ci)) =
                    (self.code[i], self.code[i + 1])
            {
                let fused = match self.code[i + 2] {
                    OpCode::Lte => Some(OpCode::GetLocalConstantLte(slot, ci)),
                    OpCode::Lt => Some(OpCode::GetLocalConstantLt(slot, ci)),
                    OpCode::Sub => Some(OpCode::GetLocalConstantSub(slot, ci)),
                    OpCode::Add => Some(OpCode::GetLocalConstantAdd(slot, ci)),
                    _ => None,
                };
                if let Some(op) = fused {
                    self.code[i] = op;
                    self.code[i + 1] = OpCode::Nop;
                    self.code[i + 2] = OpCode::Nop;
                    i += 3;
                    continue;
                }
            }

            if can_fuse_1 {
                // NOTE: JumpIfFalse + Pop → JumpIfFalsePop is UNSAFE in
                // the Ryo VM because JumpIfFalse does NOT pop, and the
                // jump target also starts with Pop (for the false-path).
                // Fusing would cause a double-pop on the false branch.

                // ── GetLocal + Return → ReturnLocal ─────────────────
                if let OpCode::GetLocal(slot) = self.code[i]
                    && matches!(self.code[i + 1], OpCode::Return)
                {
                    self.code[i] = OpCode::ReturnLocal(slot);
                    self.code[i + 1] = OpCode::Nop;
                    i += 2;
                    continue;
                }

                // ── Constant + Return → ReturnConstant ──────────────
                if let OpCode::Constant(ci) = self.code[i]
                    && matches!(self.code[i + 1], OpCode::Return)
                {
                    self.code[i] = OpCode::ReturnConstant(ci);
                    self.code[i + 1] = OpCode::Nop;
                    i += 2;
                    continue;
                }

                // NOTE: Call + Return → TailCall is UNSAFE without a
                // proper tail-call implementation that reuses the frame.
                // Currently `do_call!` pushes a new frame and saves ip+1
                // as the return address, but after fusion the Return is
                // gone, so the caller falls off the code array and
                // returns null.  Disabled until true TCO is implemented.
            }

            i += 1;
        }

        // 3. Compact: remove Nops and remap all jump targets.
        self.compact();
    }

    /// Remove `Nop` instructions, shifting all surviving instructions down
    /// and adjusting every jump / catch target accordingly.
    fn compact(&mut self) {
        let old_len = self.code.len();

        // Build old-index → new-index remap table.
        let mut remap = vec![0u32; old_len + 1]; // +1 for past-end
        let mut new_idx: u32 = 0;
        for i in 0..old_len {
            remap[i] = new_idx;
            if !matches!(self.code[i], OpCode::Nop) {
                new_idx += 1;
            }
        }
        remap[old_len] = new_idx; // past-end sentinel
        let final_len = new_idx as usize;

        if final_len == old_len {
            return; // nothing removed
        }

        // Compact code and spans, remapping jumps.
        let mut new_code = Vec::with_capacity(final_len);
        let mut new_spans = Vec::with_capacity(final_len);

        for i in 0..old_len {
            if matches!(self.code[i], OpCode::Nop) {
                continue;
            }
            let mut op = self.code[i];
            remap_jump_targets(&mut op, &remap, new_idx);
            new_code.push(op);
            new_spans.push(self.spans[i]);
        }

        self.code = new_code;
        self.spans = new_spans;
    }
}

/// Extract the jump target from an opcode (if it has one).
fn jump_target(op: OpCode) -> Option<u32> {
    match op {
        OpCode::Jump(t)
        | OpCode::JumpIfFalse(t)
        | OpCode::JumpIfTrue(t)
        | OpCode::JumpIfNotNull(t)
        | OpCode::PushCatch(t)
        | OpCode::JumpIfFalsePop(t) => Some(t),
        _ => None,
    }
}

/// Remap all jump targets inside an opcode using the old→new index table.
fn remap_jump_targets(op: &mut OpCode, remap: &[u32], final_len: u32) {
    let remap_one = |t: &mut u32| {
        let old = *t as usize;
        *t = if old < remap.len() {
            remap[old]
        } else {
            final_len
        };
    };
    match op {
        OpCode::Jump(t)
        | OpCode::JumpIfFalse(t)
        | OpCode::JumpIfTrue(t)
        | OpCode::JumpIfNotNull(t)
        | OpCode::PushCatch(t)
        | OpCode::JumpIfFalsePop(t) => remap_one(t),
        _ => {}
    }
}
