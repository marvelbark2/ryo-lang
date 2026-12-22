`parallel` with two branches.

- Each branch is a closure without parameters, whose captures are what the
  branch reads. The body of each is a function that lowering adds.
- `parallel` runs them as tasks of their own and is done when all have ended.
  Their results are its destinations, one for each branch, in the order
  written.
- If one fails, the other is cancelled. When both have ended, the instruction
  fails with the first failure, and a second one is logged.
- It always has the form that waits, and the closures are full during it: the
  map of `s0` names both.
- An interpreter may run the branches one after the other, as the run below
  does. Whether the task is suspended here is the runtime's choice, so the runs
  of this example say nothing of waits.

# Source

```ryo
error Unnamed -> 400

fn load(name: str) -> str {
  require name != "" else Unnamed()
  "<{name}>"
}

fn load_both(a: str, b: str) -> str {
  parallel {
    let first = load(a)
    let second = load(b)
  }
  "{first} and {second}"
}
```

# The code

```text
f0 load (r0: str) -> str, direct
b0:
       r1 = const k0                                      ; ""
       r2 = eq r0, r1
       branch r2, b1, b2
b1:
       r3 = new_object t13, {}                            ; Unnamed
  s0   throw r3
b2:
  s1   r4 = text_build [k1, r0, k2]                       ; "<", ">"
       return (r4)

f1 load_both.first (r0: load_both.first) -> str, direct
b0:
       r1 = field_get r0, .0
  s0   r2 = call f0, (r1)                                 ; load
       return (r2)

f2 load_both.second (r0: load_both.second) -> str, direct
b0:
       r1 = field_get r0, .0
  s0   r2 = call f0, (r1)                                 ; load
       return (r2)

f3 load_both (r0: str, r1: str) -> str, suspending
b0:
       r2 = retain r0
       r3 = new_closure f1, t15, (r2)                     ; load_both.first, load_both.first
       r2 = retain r1
       r4 = new_closure f2, t16, (r2)                     ; load_both.second, load_both.second
  s0   parallel [r5 = r3, r6 = r4]
       release r3
       release r4
  s1   r7 = text_build [r5, k3, r6]                       ; " and "
       release r5
       release r6
       return (r7)
```

# The frames

```text
f0 load: 8 words
  @0   the caller's frame
  @1   function and site
  @2   result 0: str
  @3   r0   str lasting
  @4   r1   str lasting
  @5   r2   bool
  @6   r3   Unnamed owned
  @7   r4   str owned

f1 load_both.first: 6 words
  @0   the caller's frame
  @1   function and site
  @2   result 0: str
  @3   r0   load_both.first lasting
  @4   r1   str lasting
  @5   r2   str owned

f2 load_both.second: 6 words
  @0   the caller's frame
  @1   function and site
  @2   result 0: str
  @3   r0   load_both.second lasting
  @4   r1   str lasting
  @5   r2   str owned

f3 load_both: 11 words
  @0   the caller's frame
  @1   function and site
  @2   result 0: str
  @3   r0   str lasting
  @4   r1   str lasting
  @5   r2   str owned
  @6   r3   load_both.first owned
  @7   r4   load_both.second owned
  @8   r5   str owned
  @9   r6   str owned
  @10  r7   str owned
```

# The sites

```text
f0 load
  s0  throw             4:3   fails to caller; full nothing
  s1  text_build        5:3   fails to caller; full nothing

f1 load_both.first
  s0  call              10:17 fails to caller; full nothing

f2 load_both.second
  s0  call              11:18 fails to caller; full nothing

f3 load_both
  s0  parallel          9:3   fails to caller; full r3 r4; read later r3 r4
  s1  text_build        13:3  fails to caller; full r5 r6
```

# One run

```text
has both

f3 b0   r2 = retain r0                                r2 = "ann"
        r3 = new_closure f1, t15, (r2)                r3 = f1 with (a: "ann")
        r2 = retain r1                                r2 = "bob"
        r4 = new_closure f2, t16, (r2)                r4 = f2 with (b: "bob")
        parallel [r5 = r3, r6 = r4]
f1 b0   r1 = field_get r0, .0                         r1 = "ann"
        r2 = call f0, (r1)
f0 b0   r1 = const k0                                 r1 = ""
        r2 = eq r0, r1                                r2 = false
        branch r2, b1, b2
f0 b2   r4 = text_build [k1, r0, k2]                  r4 = "<ann>"
        return (r4)                                   back, r2 = "<ann>"
f1 b0   return (r2)
f2 b0   r1 = field_get r0, .0                         r1 = "bob"
        r2 = call f0, (r1)
f0 b0   r1 = const k0                                 r1 = ""
        r2 = eq r0, r1                                r2 = false
        branch r2, b1, b2
f0 b2   r4 = text_build [k1, r0, k2]                  r4 = "<bob>"
        return (r4)                                   back, r2 = "<bob>"
f2 b0   return (r2)                                   r5 = "<ann>", r6 = "<bob>"
f3 b0   release r3
        release r4
        r7 = text_build [r5, k3, r6]                  r7 = "<ann> and <bob>"
        release r5
        release r6
        return (r7)
```

# In Cranelift

The branches write their results where they are wanted, in the words of `r5` and
`r6`, whether or not the task had to wait. So both ways into `block3` load them
from the frame. The closures are saved only if it waits.

```text
function f0 load(task, frame, entry) -> status
block0(v0: i64, v1: i64, v2: i64):
    v3 = load v1[@3]                        ; r0
    v4 = load v3[length]                    ; is it ""?
    brif v4, block2, block1
block1:                                     ; b1
    v5 = call new_object(v0, t13)           ; r3
    call throw(v0, v5, s0)
    return 1
block2:                                     ; b2
    v6 = call text(v0, s1, v3)              ; r4
    brif v6, block3, block4
block3:
    store v6, v1[@2]
    return 0
block4: cold
    call fault(v0, overflow at s1)
    return 1

function f1 load_both.first(task, frame, entry) -> status
block0(v0: i64, v1: i64, v2: i64):
    v3 = load v1[@3]                        ; r0
    v4 = load v3[.0]                        ; r1
    v5 = call enter(v0, v1, f0)
    brif v5, block1, block4
block1:
    store v4, v5[@3]
    v6 = call f0(v0, v5, 0)
    brif v6, block3, block2
block2:
    v7 = load v5[@2]                        ; r2, with its count
    call leave(v0, v5)
    store v7, v1[@2]
    return 0
block3: cold
    call unwound(v0, v5, s0)
    return 1
block4: cold
    call fault(v0, stack_overflow at s0)
    return 1

function f2 load_both.second(task, frame, entry) -> status
block0(v0: i64, v1: i64, v2: i64):
    v3 = load v1[@3]                        ; r0
    v4 = load v3[.0]                        ; r1
    v5 = call enter(v0, v1, f0)
    brif v5, block1, block4
block1:
    store v4, v5[@3]
    v6 = call f0(v0, v5, 0)
    brif v6, block3, block2
block2:
    v7 = load v5[@2]                        ; r2, with its count
    call leave(v0, v5)
    store v7, v1[@2]
    return 0
block3: cold
    call unwound(v0, v5, s0)
    return 1
block4: cold
    call fault(v0, stack_overflow at s0)
    return 1

function f3 load_both(task, frame, entry) -> status
block0(v0: i64, v1: i64, v2: i64):
    br_table v2, block2, [block1, block2, block8, block9]
block1:                                     ; b0
    v3 = load v1[@3]                        ; r0
    v4 = load v1[@4]                        ; r1
    call retain(v3)                         ; r2
    v5 = call new_closure(v0, f1, t15)      ; r3
    store v3, v5[.0]
    call retain(v4)                         ; r2
    v6 = call new_closure(v0, f2, t16)      ; r4
    store v4, v6[.0]
    store s0, v1[@1]
    v7 = call parallel(v0, v1, s0, v5, v6)
    br_table v7, block3(v5, v6), [block3(v5, v6), block6(v5, v6), block5]
block2: cold                                ; no entry
    trap
block3(v8: i64, v9: i64):                   ; r3, r4
    v10 = load v1[@8]                       ; r5
    v11 = load v1[@9]                       ; r6
    call release(v8)
    call release(v9)
    v12 = call text(v0, s1, v10, v11)       ; r7
    call release(v10)                       ; on both ways
    call release(v11)
    brif v12, block4, block7
block4:
    store v12, v1[@2]
    return 0
block5: cold                                ; waits: save r3, r4
    store v5, v1[@6]
    store v6, v1[@7]
    return 2
block6(v13: i64, v14: i64): cold            ; failed at s0
    call release(v13)
    call release(v14)
    return 1
block7: cold
    call fault(v0, overflow at s1)
    return 1
block8: cold                                ; done at s0
    v15 = load v1[@6]                       ; r3
    v16 = load v1[@7]                       ; r4
    jump block3(v15, v16)
block9: cold                                ; failed at s0
    v17 = load v1[@6]                       ; r3
    v18 = load v1[@7]                       ; r4
    jump block6(v17, v18)
```
