Function values: a lambda that captures one, two and three words, and a named
function.

- A value is called through its object, which the callee gets before the
  arguments. The body of the lambda, `f2`, reads its captures from there. `next`
  is an ordinary function, so lowering adds `f3`, which leaves the object alone
  and calls it; the value is a constant, for it has no captures.
- `new_closure` takes the captures in the order of the environment's type. All
  three are scalars, so nothing is counted but the closure.
- The type of a function value does not say whether it waits, so `call_value`
  has only the suspending form, and `twice` and `make_and_call` are suspending
  functions. That neither ever waits in these runs is nothing a caller can
  see (§11.4(2)).
- What a value calls may be a direct function, as here. It returns *done* or
  *failed* like any other, and never *would wait*.
- `limit != null && …` tells that `limit` is there on the right side, which
  `from_nullable` says again.

# Source

```ryo
fn twice(f: fn(int) -> int, x: int) -> int {
  f(f(x))
}

fn next(x: int) -> int {
  x + 1
}

fn make_and_call(base: int, rate: decimal, limit: decimal?) -> int {
  let adjust = (x: int) => {
    if limit != null && x * rate > limit { base } else { x + base }
  }
  twice(adjust, 10) + twice(next, 10)
}
```

# The code

```text
f0 twice (r0: fn(int) -> int, r1: int) -> int, suspending
b0:
  s0   r2 = call_value r0, (r1)
  s1   r3 = call_value r0, (r2)
       return (r3)

f1 next (r0: int) -> int, direct
b0:
       r1 = const k0                                      ; 1
  s0   r1 = int_add r0, r1
       return (r1)

f2 make_and_call.lambda (r0: make_and_call.lambda, r1: int) -> int, direct
b0:
       r2 = field_get r0, .2
       r3 = is_null r2
       branch r3, b3, b1
b1:
       r4 = int_to_dec r1
       r6 = field_get r0, .1
  s0   r7 = dec_mul r4, r6
  s1   r5 = from_nullable r2
       r3 = lt r5, r7
       branch r3, b2, b3
b2:
       r8 = field_get r0, .0
       return (r8)
b3:
       r8 = field_get r0, .0
  s2   r9 = int_add r1, r8
       return (r9)

f3 next.value (r0: next.value, r1: int) -> int, direct
b0:
  s0   r2 = call f1, (r1)                                 ; next
       return (r2)

f4 make_and_call (r0: int, r1: decimal, r2: decimal?) -> int, suspending
b0:
       r3 = new_closure f2, t14, (r0, r1, r2)             ; make_and_call.lambda, make_and_call.lambda
       r4 = const k1                                      ; 10
  s0   r5 = call_wait f0, (r3, r4)                        ; twice
       r6 = const k2                                      ; the function f3
       r4 = const k1                                      ; 10
  s1   r7 = call_wait f0, (r6, r4)                        ; twice
  s2   r8 = int_add r5, r7
       release r3
       return (r8)
```

# The frames

```text
f0 twice: 7 words
  @0   the caller's frame
  @1   function and site
  @2   result 0: int
  @3   r0   fn(int) -> int lasting
  @4   r1   int
  @5   r2   int
  @6   r3   int

f1 next: 5 words
  @0   the caller's frame
  @1   function and site
  @2   result 0: int
  @3   r0   int
  @4   r1   int

f2 make_and_call.lambda: 19 words
  @0   the caller's frame
  @1   function and site
  @2   result 0: int
  @3   r0   make_and_call.lambda lasting
  @4   r1   int
  @5   r2   decimal?
  @8   r3   bool
  @9   r4   decimal
  @11  r5   decimal
  @13  r6   decimal
  @15  r7   decimal
  @17  r8   int
  @18  r9   int

f3 next.value: 6 words
  @0   the caller's frame
  @1   function and site
  @2   result 0: int
  @3   r0   next.value lasting
  @4   r1   int
  @5   r2   int

f4 make_and_call: 15 words
  @0   the caller's frame
  @1   function and site
  @2   result 0: int
  @3   r0   int
  @4   r1   decimal
  @6   r2   decimal?
  @9   r3   make_and_call.lambda owned
  @10  r4   int
  @11  r5   int
  @12  r6   next.value lasting
  @13  r7   int
  @14  r8   int
```

# The sites

```text
f0 twice
  s0  call_value        2:5   fails to caller; full nothing; read later r0
  s1  call_value        2:3   fails to caller; full nothing; read later nothing

f1 next
  s0  int_add           6:3   fails to caller; full nothing

f2 make_and_call.lambda
  s0  dec_mul           11:25 fails to caller; full nothing
  s1  from_nullable     11:36 fails to caller; full nothing
  s2  int_add           11:58 fails to caller; full nothing

f3 next.value
  s0  call              5:4   fails to caller; full nothing

f4 make_and_call
  s0  call_wait         13:3  fails to caller; full r3; read later r3
  s1  call_wait         13:23 fails to caller; full r3; read later r3 r5
  s2  int_add           13:3  fails to caller; full r3
```

# One run

```text
has a limit

f4 b0   r3 = new_closure f2, t14, (r0, r1, r2)        r3 = f2 with (base: 3, rate: 1.5, limit: 16)
        r4 = const k1                                 r4 = 10
        r5 = call_wait f0, (r3, r4)
f0 b0   r2 = call_value r0, (r1)
f2 b0   r2 = field_get r0, .2                         r2 = 16
        r3 = is_null r2                               r3 = false
        branch r3, b3, b1
f2 b1   r4 = int_to_dec r1                            r4 = 10
        r6 = field_get r0, .1                         r6 = 1.5
        r7 = dec_mul r4, r6                           r7 = 15
        r5 = from_nullable r2                         r5 = 16
        r3 = lt r5, r7                                r3 = false
        branch r3, b2, b3
f2 b3   r8 = field_get r0, .0                         r8 = 3
        r9 = int_add r1, r8                           r9 = 13
        return (r9)                                   back, r2 = 13
f0 b0   r3 = call_value r0, (r2)
f2 b0   r2 = field_get r0, .2                         r2 = 16
        r3 = is_null r2                               r3 = false
        branch r3, b3, b1
f2 b1   r4 = int_to_dec r1                            r4 = 13
        r6 = field_get r0, .1                         r6 = 1.5
        r7 = dec_mul r4, r6                           r7 = 19.5
        r5 = from_nullable r2                         r5 = 16
        r3 = lt r5, r7                                r3 = true
        branch r3, b2, b3
f2 b2   r8 = field_get r0, .0                         r8 = 3
        return (r8)                                   back, r3 = 3
f0 b0   return (r3)                                   back, r5 = 3
f4 b0   r6 = const k2                                 r6 = f3 with ()
        r4 = const k1                                 r4 = 10
        r7 = call_wait f0, (r6, r4)
f0 b0   r2 = call_value r0, (r1)
f3 b0   r2 = call f1, (r1)
f1 b0   r1 = const k0                                 r1 = 1
        r1 = int_add r0, r1                           r1 = 11
        return (r1)                                   back, r2 = 11
f3 b0   return (r2)                                   back, r2 = 11
f0 b0   r3 = call_value r0, (r2)
f3 b0   r2 = call f1, (r1)
f1 b0   r1 = const k0                                 r1 = 1
        r1 = int_add r0, r1                           r1 = 12
        return (r1)                                   back, r2 = 12
f3 b0   return (r2)                                   back, r3 = 12
f0 b0   return (r3)                                   back, r7 = 12
f4 b0   r8 = int_add r5, r7                           r8 = 15
        release r3
        return (r8)
```

# In Cranelift

The frames of `twice` and of `make_and_call` are written only where a call has
returned that it waits, or where a value stands there already: the parameters
do, and are not written again. The switch of a suspending function goes by the
word of [`Entry`](crate::lir::abi::Entry): 0 is the start, `2n + 2` *done at
site n*, `2n + 3` *failed at site n*. After a wait the runtime has written the
result of the site and given back the callee's frame.

The places of the object and of the arguments in a callee's frame follow from
the function type alone, so `twice` need not know what it calls.

```text
function f0 twice(task, frame, entry) -> status
block0(v0: i64, v1: i64, v2: i64):
    br_table v2, block13, [block1, block13, block10, block12, block11, block12]
block1:                                     ; b0
    v3 = load v1[@3]                        ; r0
    v4 = load v1[@4]                        ; r1
    v5 = call enter_value(v0, v1, v3)       ; a frame for what the value calls
    brif v5, block2, block9(stack_overflow at s0)
block2:
    store v3, v5[@3]
    store v4, v5[@4]
    store s0, v1[@1]
    v6 = load v3[code]
    v7 = call_indirect v6(v0, v5, 0)
    br_table v7, block3, [block3, block8(v5, s0), block7]
block3:
    v8 = load v5[@2]                        ; r2
    call leave(v0, v5)
    jump block4(v3, v8)
block4(v9: i64, v10: i64):                  ; r0, r2
    v11 = call enter_value(v0, v1, v9)
    brif v11, block5, block9(stack_overflow at s1)
block5:
    store v9, v11[@3]
    store v10, v11[@4]
    store s1, v1[@1]
    v12 = load v9[code]
    v13 = call_indirect v12(v0, v11, 0)
    br_table v13, block6, [block6, block8(v11, s1), block7]
block6:
    v14 = load v11[@2]                      ; r3
    call leave(v0, v11)
    store v14, v1[@2]
    return 0
block7: cold                                ; waits; r0 is in the frame
    return 2
block8(v15: i64, v16: i64): cold
    call unwound(v0, v15, v16)
    return 1
block9(v17: i64): cold
    call fault(v0, v17)
    return 1
block10: cold                               ; done at s0
    v18 = load v1[@3]                       ; r0
    v19 = load v1[@5]                       ; r2
    jump block4(v18, v19)
block11: cold                               ; done at s1
    v20 = load v1[@6]                       ; r3
    store v20, v1[@2]
    return 0
block12: cold                               ; failed at either
    return 1
block13: cold                               ; no entry
    trap

function f1 next(task, frame, entry) -> status
block0(v0: i64, v1: i64, v2: i64):
    v3 = load v1[@3]                        ; r0
    v4, v5 = sadd_overflow v3, 1            ; r1
    brif v5, block2, block1
block1:
    store v4, v1[@2]
    return 0
block2: cold
    call fault(v0, overflow at s0)
    return 1

function f2 make_and_call.lambda(task, frame, entry) -> status
block0(v0: i64, v1: i64, v2: i64):
    v3 = load v1[@3]                        ; r0
    v4 = load v1[@4]                        ; r1
    v5 = load v3[.2 is there]               ; r2, its last word
    brif v5, block1, block3
block1:                                     ; b1
    v6 = call int_to_dec(v4)                ; r4
    v7 = load.i128 v3[.1]                   ; r6
    v8, v9 = call dec_mul(v6, v7)           ; r7
    brif v9, block5(v9 at s0), block2
block2:
    v10 = load.i128 v3[.2]                  ; r5; s1
    v11 = icmp slt v10, v8
    v12 = load v3[.0]                       ; r8
    brif v11, block4(v12), block3           ; b2 is only an edge
block3:                                     ; b3
    v13 = load v3[.0]                       ; r8
    v14, v15 = sadd_overflow v4, v13        ; r9
    brif v15, block5(overflow at s2), block4(v14)
block4(v16: i64):
    store v16, v1[@2]
    return 0
block5(v17: i64): cold
    call fault(v0, v17)
    return 1

function f3 next.value(task, frame, entry) -> status
block0(v0: i64, v1: i64, v2: i64):
    v3 = load v1[@4]                        ; r1
    v4 = call enter(v0, v1, f1)
    brif v4, block1, block4
block1:
    store v3, v4[@3]
    v5 = call f1(v0, v4, 0)
    brif v5, block3, block2
block2:
    v6 = load v4[@2]                        ; r2
    call leave(v0, v4)
    store v6, v1[@2]
    return 0
block3: cold
    call unwound(v0, v4, s0)
    return 1
block4: cold
    call fault(v0, stack_overflow at s0)
    return 1

function f4 make_and_call(task, frame, entry) -> status
block0(v0: i64, v1: i64, v2: i64):
    br_table v2, block15, [block1, block15, block10, block12, block11, block12]
block1:                                     ; b0
    v3 = call new_closure(v0, f2, t14)      ; r3
    v4 = load v1[@3]                        ; r0
    v5 = load.i128 v1[@4]                   ; r1
    v6 = load.i128 v1[@6]                   ; r2, and its last word
    v7 = load v1[@8]
    store v4, v3[.0]
    store v5, v3[.1]
    store v6, v3[.2]
    store v7, v3[.2 is there]
    v8 = call enter(v0, v1, f0)
    brif v8, block2, block9(v3, stack_overflow at s0)
block2:
    store v3, v8[@3]
    store 10, v8[@4]
    store s0, v1[@1]
    v9 = call f0(v0, v8, 0)
    br_table v9, block3, [block3, block8(v3, v8, s0), block7(v3, 0)]
block3:
    v10 = load v8[@2]                       ; r5
    call leave(v0, v8)
    jump block4(v3, v10)
block4(v11: i64, v12: i64):                 ; r3, r5
    v13 = call enter(v0, v1, f0)
    brif v13, block5, block9(v11, stack_overflow at s1)
block5:
    store k2, v13[@3]                       ; r6
    store 10, v13[@4]
    store s1, v1[@1]
    v14 = call f0(v0, v13, 0)
    br_table v14, block6, [block6, block8(v11, v13, s1), block7(v11, v12)]
block6:
    v15 = load v13[@2]                      ; r7
    call leave(v0, v13)
    jump block13(v11, v12, v15)
block13(v16: i64, v17: i64, v18: i64):      ; r3, r5, r7
    v19, v20 = sadd_overflow v17, v18       ; r8
    brif v20, block9(v16, overflow at s2), block14
block14:
    call release(v16)
    store v19, v1[@2]
    return 0
block7(v21: i64, v22: i64): cold            ; waits: save r3, and r5 at s1
    store v21, v1[@9]
    store v22, v1[@11]                      ; at s0 the result will come here
    return 2
block8(v23: i64, v24: i64, v25: i64): cold
    call unwound(v0, v24, v25)
    call release(v23)
    return 1
block9(v26: i64, v27: i64): cold
    call fault(v0, v27)
    call release(v26)
    return 1
block10: cold                               ; done at s0
    v28 = load v1[@9]                       ; r3
    v29 = load v1[@11]                      ; r5
    jump block4(v28, v29)
block11: cold                               ; done at s1
    v30 = load v1[@9]                       ; r3
    v31 = load v1[@11]                      ; r5
    v32 = load v1[@13]                      ; r7
    jump block13(v30, v31, v32)
block12: cold                               ; failed at either: r3 is full
    v33 = load v1[@9]
    call release(v33)
    return 1
block15: cold                               ; no entry
    trap
```
