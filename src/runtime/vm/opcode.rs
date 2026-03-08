/// Compact bytecode opcode — all variants are `Copy` (no heap allocations).
///
/// String operands are stored as `u32` indices into `Chunk::strings`.
/// Jump targets and constant indices are `u32`.
/// Arity is `u8` (max 255 arguments).
///
/// `size_of::<OpCode>()` ≈ 8 bytes (down from ~40+ bytes with inline Strings).
#[derive(Debug, Clone, Copy)]
pub enum OpCode {
    Constant(u32),
    Null,
    True,
    False,
    Pop,
    /// No-op — placeholder left by the peephole optimizer before compaction.
    Nop,
    GetLocal(u16),
    SetLocal(u16),
    /// Operand: index into `Chunk::strings`.
    GetGlobal(u32),
    DefineGlobal(u32),
    SetGlobal(u32),
    PathParamOrNull(u32),
    MakeList(u16),
    /// Operand: index into `Chunk::map_key_sets`.
    MakeMap(u32),
    Member(u32),
    OptMember(u32),
    Index,
    Len,
    ToString,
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
    Not,
    Neg,
    JumpIfFalse(u32),
    JumpIfTrue(u32),
    JumpIfNotNull(u32),
    Jump(u32),
    /// `(string-table index, arity)` — unlinked call resolved at runtime.
    CallName(u32, u8),
    CallNative(u32, u8),
    /// `(fn-registry index, arity)` — direct call, zero string lookup.
    Call(u32, u8),
    Dup,
    Return,
    PushCatch(u32),
    PopCatch,

    // ── Superinstructions ─────────────────────────────────────────────
    // Fused sequences identified by the peephole optimizer.
    /// `GetLocal(a) ; Constant(b) ; Lte` → push `local <= const`.
    GetLocalConstantLte(u16, u32),
    /// `GetLocal(a) ; Constant(b) ; Lt` → push `local < const`.
    GetLocalConstantLt(u16, u32),
    /// `GetLocal(a) ; Constant(b) ; Sub` → push `local - const`.
    GetLocalConstantSub(u16, u32),
    /// `GetLocal(a) ; Constant(b) ; Add` → push `local + const`.
    GetLocalConstantAdd(u16, u32),
    /// `JumpIfFalse(target) ; Pop` — test, pop, branch in one dispatch.
    JumpIfFalsePop(u32),
    /// `GetLocal(slot) ; Return` — return a local without extra push/pop.
    ReturnLocal(u16),
    /// `Constant(idx) ; Return` — return a constant directly.
    ReturnConstant(u32),
    /// `Call(fn, arity) ; Return` — tail-call: reuse current frame (future).
    TailCall(u32, u8),
}
