A `match` on an enum with payloads.

- The subject is evaluated once (§7.1(5)); `case_index` gives the number of its
  case, and `switch` goes by it. A case that has more than one arm tries them
  in order after the switch.
- `as_type` says that a value of an enum is the object of one of its cases, so
  that its fields can be read. After the switch it cannot fail; it would if the
  lowering were wrong, and is a site for that reason only.
- What is read from a borrowed object is borrowed, from what the object itself
  borrows from. The subject is a parameter, so all of it is `lasting`, and
  matching takes no count.
- `?.` and `??` are tests for null. `by?.nick ?? "nobody"` has two ways to
  `b9`: there is no owner, or an owner without a nick.
- `text_build` takes constants and registers in the order written. `r6:2` is
  a hole whose static type has two places.
- A result is a count that the caller gets, so a constant is retained too. For
  a constant that does nothing, and a compiler leaves it out.

# Source

```ryo
type Owner { name: str, nick: str? }

enum Shape {
  dot,
  circle(radius: decimal(scale: 2)),
  owned(shape: Shape, by: Owner?),
}

fn describe(shape: Shape) -> str {
  match shape {
    .dot => "a dot"
    .circle(radius: r) if r > 100 => "a large circle"
    .circle(radius: r) => "a circle of {r}"
    .owned(shape: .circle(radius: r), by) => "a circle of {r} for {by?.nick ?? "nobody"}"
    .owned(by) => "something of {by?.name ?? "somebody"}"
  }
}
```

# The code

```text
f0 describe (r0: Shape) -> str, direct
b0:
       r1 = case_index r0
       switch r1, [b1, b2], b5
b1:
       r3 = const k0                                      ; "a dot"
       r4 = retain r3
       return (r4)
b2:
  s0   r5 = as_type r0, t16                               ; Shape.circle
       r6 = field_get r5, .0
       r7 = const k7                                      ; 100
       r2 = lt r7, r6
       branch r2, b3, b4
b3:
       r3 = const k1                                      ; "a large circle"
       r4 = retain r3
       return (r4)
b4:
  s1   r4 = text_build [k2, r6:2]                         ; "a circle of "
       return (r4)
b5:
  s2   r8 = as_type r0, t17                               ; Shape.owned
       r9 = field_get r8, .0
       r10 = field_get r8, .1
       r2 = is_type r9, t16                               ; Shape.circle
       branch r2, b6, b11
b6:
  s3   r5 = as_type r9, t16                               ; Shape.circle
       r6 = field_get r5, .0
       r2 = is_null r10
       branch r2, b9, b7
b7:
  s4   r11 = from_nullable r10
       r12 = field_get r11, .1
       r2 = is_null r12
       branch r2, b9, b8
b8:
  s5   r3 = from_nullable r12
       jump b10
b9:
       r3 = const k4                                      ; "nobody"
       jump b10
b10:
  s6   r4 = text_build [k2, r6:2, k3, r3]                 ; "a circle of ", " for "
       return (r4)
b11:
       r2 = is_null r10
       branch r2, b13, b12
b12:
  s7   r11 = from_nullable r10
       r3 = field_get r11, .0
       jump b14
b13:
       r3 = const k6                                      ; "somebody"
       jump b14
b14:
  s8   r4 = text_build [k5, r3]                           ; "something of "
       return (r4)
```

# The frames

```text
f0 describe: 18 words
  @0   the caller's frame
  @1   function and site
  @2   result 0: str
  @3   r0   Shape lasting
  @4   r1   int
  @5   r2   bool
  @6   r3   str lasting
  @7   r4   str owned
  @8   r5   Shape.circle lasting
  @9   r6   decimal
  @11  r7   decimal
  @13  r8   Shape.owned lasting
  @14  r9   Shape lasting
  @15  r10  Owner? lasting
  @16  r11  Owner lasting
  @17  r12  str? lasting
```

# The sites

```text
f0 describe
  s0  as_type           12:5  fails to caller; full nothing
  s1  text_build        13:27 fails to caller; full nothing
  s2  as_type           14:5  fails to caller; full nothing
  s3  as_type           14:19 fails to caller; full nothing
  s4  from_nullable     14:68 fails to caller; full nothing
  s5  from_nullable     14:68 fails to caller; full nothing
  s6  text_build        14:46 fails to caller; full nothing
  s7  from_nullable     15:34 fails to caller; full nothing
  s8  text_build        15:19 fails to caller; full nothing
```

# One run

```text
matches a pattern inside another

f0 b0   r1 = case_index r0                            r1 = 2
        switch r1, [b1, b2], b5
f0 b5   r8 = as_type r0, t17                          r8 = Shape.owned(shape: Shape.circle(radius: 2.5), by: Owner(name: "Ann", nick: "annie"))
        r9 = field_get r8, .0                         r9 = Shape.circle(radius: 2.5)
        r10 = field_get r8, .1                        r10 = Owner(name: "Ann", nick: "annie")
        r2 = is_type r9, t16                          r2 = true
        branch r2, b6, b11
f0 b6   r5 = as_type r9, t16                          r5 = Shape.circle(radius: 2.5)
        r6 = field_get r5, .0                         r6 = 2.5
        r2 = is_null r10                              r2 = false
        branch r2, b9, b7
f0 b7   r11 = from_nullable r10                       r11 = Owner(name: "Ann", nick: "annie")
        r12 = field_get r11, .1                       r12 = "annie"
        r2 = is_null r12                              r2 = false
        branch r2, b9, b8
f0 b8   r3 = from_nullable r12                        r3 = "annie"
        jump b10
f0 b10  r4 = text_build [k2, r6:2, k3, r3]            r4 = "a circle of 2.50 for annie"
        return (r4)
```

# In Cranelift

A `decimal` is an `i128`. `s0`, `s2`, `s3`, `s4`, `s5` and `s7` follow a test
that already answers them, so a compiler that knows the test emits nothing.
The parts of a text are found by its site.

```text
function f0 describe(task, frame, entry) -> status
block0(v0: i64, v1: i64, v2: i64):
    v3 = load v1[@3]                        ; r0
    v4 = load v3[descriptor]
    v5 = load v4[case]                      ; r1
    br_table v5, block4, [block11(k0), block1]  ; b1 is only an edge
block1:                                     ; b2; s0
    v6 = load.i128 v3[.0]                   ; r6
    v7 = icmp slt 100, v6
    brif v7, block11(k1), block2            ; b3 is only an edge
block2:                                     ; b4
    v8 = call text(v0, s1, v6)              ; r4
    brif v8, block11(v8), block12(overflow at s1)
block4:                                     ; b5; s2
    v9 = load v3[.0]                        ; r9
    v10 = load v3[.1]                       ; r10
    v11 = load v9[descriptor]
    v12 = icmp eq v11, t16
    brif v12, block5, block8
block5:                                     ; b6; s3
    v13 = load.i128 v9[.0]                  ; r6
    brif v10, block6, block7(k4)
block6:                                     ; b7; s4
    v14 = load v10[.1]                      ; r12
    brif v14, block7(v14), block7(k4)       ; b8, s5; or b9
block7(v15: i64):                           ; b10: r3
    v16 = call text(v0, s6, v13, v15)       ; r4
    brif v16, block11(v16), block12(overflow at s6)
block8:                                     ; b11
    brif v10, block9, block10(k6)           ; or b13
block9:                                     ; b12; s7
    v17 = load v10[.0]                      ; r3
    jump block10(v17)
block10(v18: i64):                          ; b14: r3
    v19 = call text(v0, s8, v18)            ; r4
    brif v19, block11(v19), block12(overflow at s8)
block11(v20: i64):
    store v20, v1[@2]
    return 0
block12(v21: i64): cold
    call fault(v0, v21)
    return 1
```
