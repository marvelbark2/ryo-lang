A `catch` whose operand can be taken back when it fails (§9.4(5)).

- `savepoint` gives a mark. If the operand of the `catch` ends well,
  `release_savepoint` ends it. If it fails, `rollback` is the first
  instruction of the handler and takes back what was sent since the mark; then
  the arms are tried. That it does not wait for an arm to match is an interim
  reading.
- `r1`, the variable, is not taken back.
- `store` here sends nothing: a real one would. Lowering writes these three
  instructions only where the operand can, and this function has them so that
  they are shown without a database.
- Each of the three can wait, so each is a site with a map of what is read
  after it. The runs let the first `rollback` wait, or a `savepoint` and a
  `release_savepoint`, and once a signal comes while it waits.
- A failure of one of the three is none of this `catch`: the handler around
  it takes it, which here is the caller (interim). If `rollback` fails, the runtime
  logs the failure that was caught, and its own goes on.
- The `continue` in the arm is a jump to the step of the loop.

# Source

```ryo
error Taken(user: str) -> 409

fn store(name: str) -> void {
  require name != "" else Taken(user: name)
}

fn store_or_skip(names: [str]) -> int {
  var stored = 0
  for name in names {
    store(name) catch {
      Taken => { continue }
    }
    stored += 1
  }
  stored
}
```

# The code

```text
f0 store (r0: str) -> void, direct
b0:
       r1 = const k3                                      ; ""
       r2 = eq r0, r1
       branch r2, b1, b2
b1:
       r3 = retain r0
       r4 = new_object t14, {r3}                          ; Taken
  s0   throw r4
b2:
       return ()

f1 store_or_skip (r0: [str]) -> int, suspending
b0:
       r1 = const k1                                      ; 0
       r2 = const k0                                      ; -1
       jump b1
b1:
       r3 = list_next r0, r2, b2, b6
b2:
  s0   signal_check deliver
  s1   r4 = savepoint
  s2   call f0, (r3)                                      ; store
  s3   release_savepoint r4
       r5 = const k2                                      ; 1
  s4   r1 = int_add r1, r5
       jump b1
b3:  entry of h0
  s5   rollback r4, r6
  s6   r7 = failure_error r6
       r8 = is_type r7, t14                               ; Taken
       branch r8, b4, b5
b4:
       release r6
       jump b1
b5:
  s7   rethrow r6
b6:
       return (r1)
```

# The frames

```text
f0 store: 7 words
  @0   the caller's frame
  @1   function and site
  @2   r0   str lasting
  @3   r1   str lasting
  @4   r2   bool
  @5   r3   str owned
  @6   r4   Taken owned

f1 store_or_skip: 12 words
  @0   the caller's frame
  @1   function and site
  @2   result 0: int
  @3   r0   [str] lasting
  @4   r1   int
  @5   r2   int
  @6   r3   str lasting
  @7   r4   mark
  @8   r5   int
  @9   r6   failure owned
  @10  r7   Error borrows r6
  @11  r8   bool
```

# The sites

```text
f0 store
  s0  throw             4:3   fails to caller; full nothing

f1 store_or_skip
  h0 catches errors at b3, failure in r6, then caller; keeps nothing
  s0  signal_check      9:3   fails to caller; full nothing; read later r0 r1 r2 r3
  s1  savepoint         10:5  fails to caller; full nothing; read later r0 r1 r2 r3
  s2  call              10:5  fails to h0; full nothing
  s3  release_savepoint 10:5  fails to caller; full nothing; read later r0 r1 r2
  s4  int_add           13:5  fails to caller; full nothing
  s5  rollback          10:5  fails to caller; full r6; read later r0 r1 r2 r6
  s6  failure_error     10:5  fails to caller; full r6
  s7  rethrow           10:5  fails to caller; full nothing
```

# One run

```text
waits to roll back

f1 b0   r1 = const k1                                 r1 = 0
        r2 = const k0                                 r2 = -1
        jump b1
f1 b1   r3 = list_next r0, r2, b2, b6                 r2 = 0, r3 = "ann"
f1 b2   signal_check deliver
        r4 = savepoint                                r4 = [1]
        call f0, (r3)
f0 b0   r1 = const k3                                 r1 = ""
        r2 = eq r0, r1                                r2 = false
        branch r2, b1, b2
f0 b2   return ()                                     back
f1 b2   release_savepoint r4
        r5 = const k2                                 r5 = 1
        r1 = int_add r1, r5                           r1 = 1
        jump b1
f1 b1   r3 = list_next r0, r2, b2, b6                 r2 = 1, r3 = ""
f1 b2   signal_check deliver
        r4 = savepoint                                r4 = [2]
        call f0, (r3)
f0 b0   r1 = const k3                                 r1 = ""
        r2 = eq r0, r1                                r2 = true
        branch r2, b1, b2
f0 b1   r3 = retain r0                                r3 = ""
        r4 = new_object t14, {r3}                     r4 = Taken(user: "")
        throw r4                                      store fails, to h0, r6 = Taken(user: "")
f1 b3   rollback r4, r6                               waits
        r7 = failure_error r6                         r7 = Taken(user: "")
        r8 = is_type r7, t14                          r8 = true
        branch r8, b4, b5
f1 b4   release r6
        jump b1
f1 b1   r3 = list_next r0, r2, b2, b6                 r2 = 2, r3 = "bob"
f1 b2   signal_check deliver
        r4 = savepoint                                r4 = [3]
        call f0, (r3)
f0 b0   r1 = const k3                                 r1 = ""
        r2 = eq r0, r1                                r2 = false
        branch r2, b1, b2
f0 b2   return ()                                     back
f1 b2   release_savepoint r4
        r5 = const k2                                 r5 = 1
        r1 = int_add r1, r5                           r1 = 2
        jump b1
f1 b1   r3 = list_next r0, r2, b2, b6
f1 b6   return (r1)
```

# In Cranelift

The list is a parameter that the function never changes, so its word in the
frame holds good, and after a wait it is read again like the others. `r3` is
read after `s0` and `s1` and not after `s3`; one block saves for all three.
`h0` takes errors and no faults, so a fault or a signal goes on to the caller
without a rollback here: the mark is left unused.

```text
function f0 store(task, frame, entry) -> status
block0(v0: i64, v1: i64, v2: i64):
    v3 = load v1[@2]                        ; r0
    v4 = load v3[length]                    ; is it ""?
    brif v4, block2, block1
block1:                                     ; b1
    call retain(v3)                         ; r3
    v5 = call new_object(v0, t14)           ; r4
    store v3, v5[.0]
    call throw(v0, v5, s0)
    return 1
block2:                                     ; b2
    return 0

function f1 store_or_skip(task, frame, entry) -> status
block0(v0: i64, v1: i64, v2: i64):
    br_table v2, block2, [block1, block2, block22, block20, block23, block20, block2, block2, block24, block20, block2, block2, block25, block26]
block1:                                     ; b0
    jump block3(0, -1)
block2: cold                                ; no entry
    trap
block3(v3: i64, v4: i64):                   ; b1: r1, r2
    v5 = load v1[@3]                        ; r0
    v6 = iadd v4, 1                         ; r2
    v7 = load v5[length]
    v8 = icmp slt v6, v7
    brif v8, block4, block18
block4:                                     ; b2
    v9 = load v5[element v6]                ; r3
    v10 = count_down v0[budget]
    brif v10, block5, block6(v3, v6, v9)
block5: cold
    store s0, v1[@1]
    v11 = call slow_check(v0, deliver, s0)  ; may yield
    br_table v11, block6(v3, v6, v9), [block6(v3, v6, v9), block20, block19(v3, v6, v9)]
block6(v12: i64, v13: i64, v14: i64):       ; r1, r2, r3
    store s1, v1[@1]
    v15, v16 = call savepoint(v0)           ; r4
    br_table v15, block7(v12, v13, v14, v16), [block7(v12, v13, v14, v16), block20, block19(v12, v13, v14)]
block7(v17: i64, v18: i64, v19: i64, v20: i64):  ; r1, r2, r3, r4
    v21 = call enter(v0, v1, f0)
    brif v21, block8, block11
block8:
    store v19, v21[@2]
    v22 = call f0(v0, v21, 0)
    brif v22, block10, block9
block9:
    call leave(v0, v21)
    store s3, v1[@1]
    v23 = call release_savepoint(v0, v20)
    br_table v23, block12(v17, v18), [block12(v17, v18), block20, block19(v17, v18, 0)]
block10: cold
    call unwound(v0, v21, s2)
    jump block13
block11: cold
    call fault(v0, stack_overflow at s2)
    jump block13
block12(v24: i64, v25: i64):                ; r1, r2
    v26, v27 = sadd_overflow v24, 1         ; r1
    brif v27, block21, block3(v26, v25)
block13: cold                               ; h0
    v28 = call pending_kind(v0)
    v29 = icmp eq v28, error
    brif v29, block14, block20
block14: cold                               ; b3
    v30 = call take_failure(v0)             ; r6
    store s5, v1[@1]
    v31 = call rollback(v0, v20, v30)
    br_table v31, block15(v17, v18, v30), [block15(v17, v18, v30), block27(v30), block28]
block15(v32: i64, v33: i64, v34: i64): cold  ; r1, r2, r6
    v35 = load v34[error]                   ; r7; s6
    v36 = load v35[descriptor]
    v37 = icmp eq v36, t14
    brif v37, block16, block17
block16: cold                               ; b4
    call release(v34)
    jump block3(v32, v33)
block17: cold                               ; b5
    call rethrow(v0, v34, s7)
    return 1
block18:                                    ; b6
    store v3, v1[@2]
    return 0
block19(v38: i64, v39: i64, v40: i64): cold  ; waits at s0, s1, s3: save r1, r2, r3
    store v38, v1[@4]
    store v39, v1[@5]
    store v40, v1[@6]
    return 2
block20: cold                               ; failed, and nothing is full
    return 1
block21: cold
    call fault(v0, overflow at s4)
    return 1
block22: cold                               ; done at s0
    v41 = load v1[@4]                       ; r1
    v42 = load v1[@5]                       ; r2
    v43 = load v1[@6]                       ; r3
    jump block6(v41, v42, v43)
block23: cold                               ; done at s1
    v44 = load v1[@4]                       ; r1
    v45 = load v1[@5]                       ; r2
    v46 = load v1[@6]                       ; r3
    v47 = load v1[@7]                       ; r4, written by the runtime
    jump block7(v44, v45, v46, v47)
block24: cold                               ; done at s3
    v48 = load v1[@4]                       ; r1
    v49 = load v1[@5]                       ; r2
    jump block12(v48, v49)
block25: cold                               ; done at s5
    v50 = load v1[@4]                       ; r1
    v51 = load v1[@5]                       ; r2
    v52 = load v1[@9]                       ; r6
    jump block15(v50, v51, v52)
block26: cold                               ; failed at s5: r6 is full
    v53 = load v1[@9]
    jump block27(v53)
block27(v54: i64): cold
    call release(v54)
    return 1
block28: cold                               ; waits at s5: save r1, r2, r6
    store v17, v1[@4]
    store v18, v1[@5]
    store v30, v1[@9]
    return 2
```
