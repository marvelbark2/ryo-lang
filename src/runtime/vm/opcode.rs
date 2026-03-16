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
    /// Pops N values (N = key-set length) from the stack and creates a struct instance.
    /// `name_idx` → intern-string index for the struct type name.
    /// `ki` → `Chunk::map_key_sets` index for the field names (in push order).
    MakeStruct(u32, u32),
    /// Create a closure value from a pre-compiled sub-chunk.
    /// `ci` = index into `Chunk::closures`. `n_upvalues` upvalue `Value`s are
    /// popped from the stack in order (first captured var deepest) and stored
    /// in `VmClosure::upvalues`.
    MakeLambda(u32, u8),
    /// Call the closure (VmClosure) that is on top of the stack.
    /// The compiler emits args first, then `GetLocal` for the closure,
    /// so the stack looks like `[arg0, ..., arg_{n-1}, closure]`.
    /// `n` is the number of user-supplied arguments (upvalues are spliced
    /// in by the VM after popping the closure).
    CallVal(u8),
    /// Pops `value` from the stack, then writes it into the map/struct field
    /// named by the string at `Chunk::strings[si]`.  The receiver object must
    /// be stored in a local (read via `GetLocal`) or a global so the in-place
    /// write propagates through the shared `Arc`.  Leaves `value` on the stack
    /// (assignment is an expression that evaluates to the assigned value).
    SetField(u32),
    /// Pops `value`, `index`, `receiver` (in that order — receiver deepest).
    /// Writes `receiver[index] = value` for lists (numeric index) and maps
    /// (string key).  Leaves `value` on the stack.
    SetIndex,
    /// Pops the top-of-stack value and propagates it as a thrown error.
    /// Caught by the nearest `PushCatch` frame; otherwise surfaces as `VmError`.
    Throw,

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
