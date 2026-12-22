The place of a name in a list: `for` with a place and an element, and every
way out of a loop.

- The parameters are borrowed and `lasting`: whoever called holds them for the
  whole call. So the sequence, evaluated once, is `r0` itself. A sequence that
  a variable holds, which the body could change, is retained first.
- The place starts at -1. `list_next` steps it, reads the element and goes to
  the body, or to the end; the place is the variable `i`.
- `continue` is a jump to the step, `break` one to what follows the loop, and
  `return` is `return`: nothing is full that would have to be released first.
- `&&` and `||` are branches, so their right side runs only where its value is
  needed (§7.1(1)).
- `int?` takes two words, the value and whether there is one.

# Source

```ryo
fn find_name(names: [str], wanted: str, skip: int) -> int? {
  var others = 0
  for i, name in names {
    if i < skip || name == "" {
      continue
    }
    if name == wanted {
      return i
    } else {
      others += 1
    }
    if others == 2 && i > 3 {
      break
    }
  }
  null
}
```

# The code

```text
f0 find_name (r0: [str], r1: str, r2: int) -> int?, direct
b0:
       r3 = const k1                                      ; 0
       r4 = const k0                                      ; -1
       jump b1
b1:
       r5 = list_next r0, r4, b2, b8
b2:
  s0   signal_check deliver
       r6 = lt r4, r2
       branch r6, b1, b3
b3:
       r8 = const k5                                      ; ""
       r6 = eq r5, r8
       branch r6, b1, b4
b4:
       r6 = eq r5, r1
       branch r6, b5, b6
b5:
       r9 = to_nullable r4
       return (r9)
b6:
       r7 = const k2                                      ; 1
  s1   r3 = int_add r3, r7
       r7 = const k3                                      ; 2
       r6 = eq r3, r7
       branch r6, b7, b1
b7:
       r7 = const k4                                      ; 3
       r6 = lt r7, r4
       branch r6, b8, b1
b8:
       r9 = const k6                                      ; null
       return (r9)
```

# The frames

```text
f0 find_name: 15 words
  @0   the caller's frame
  @1   function and site
  @2   result 0: int?
  @4   r0   [str] lasting
  @5   r1   str lasting
  @6   r2   int
  @7   r3   int
  @8   r4   int
  @9   r5   str lasting
  @10  r6   bool
  @11  r7   int
  @12  r8   str lasting
  @13  r9   int?
```

# The sites

```text
f0 find_name
  s0  signal_check      3:3   fails to caller; full nothing
  s1  int_add           10:7  fails to caller; full nothing
```

# One run

```text
returns from the loop

f0 b0   r3 = const k1                                 r3 = 0
        r4 = const k0                                 r4 = -1
        jump b1
f0 b1   r5 = list_next r0, r4, b2, b8                 r4 = 0, r5 = ""
f0 b2   signal_check deliver
        r6 = lt r4, r2                                r6 = true
        branch r6, b1, b3
f0 b1   r5 = list_next r0, r4, b2, b8                 r4 = 1, r5 = "ann"
f0 b2   signal_check deliver
        r6 = lt r4, r2                                r6 = false
        branch r6, b1, b3
f0 b3   r8 = const k5                                 r8 = ""
        r6 = eq r5, r8                                r6 = false
        branch r6, b1, b4
f0 b4   r6 = eq r5, r1                                r6 = false
        branch r6, b5, b6
f0 b6   r7 = const k2                                 r7 = 1
        r3 = int_add r3, r7                           r3 = 1
        r7 = const k3                                 r7 = 2
        r6 = eq r3, r7                                r6 = false
        branch r6, b7, b1
f0 b1   r5 = list_next r0, r4, b2, b8                 r4 = 2, r5 = "bob"
f0 b2   signal_check deliver
        r6 = lt r4, r2                                r6 = false
        branch r6, b1, b3
f0 b3   r8 = const k5                                 r8 = ""
        r6 = eq r5, r8                                r6 = false
        branch r6, b1, b4
f0 b4   r6 = eq r5, r1                                r6 = true
        branch r6, b5, b6
f0 b5   r9 = to_nullable r4                           r9 = 2
        return (r9)
```

# In Cranelift

The list is not written while it is borrowed, so its length is read once. The
element is read from the list where it is first needed. The right side of
`others == 2 && i > 3` has no effect that could be seen, so it needs no
branch.

```text
function f0 find_name(task, frame, entry) -> status
block0(v0: i64, v1: i64, v2: i64):
    v3 = load v1[@4]                        ; r0
    v4 = load v1[@5]                        ; r1
    v5 = load v1[@6]                        ; r2
    v6 = load v3[length]
    jump block1(0, -1)
block1(v7: i64, v8: i64):                   ; b1: r3, r4
    v9 = iadd v8, 1                         ; r4
    v10 = icmp slt v9, v6
    brif v10, block2, block9
block2:                                     ; b2
    v11 = count_down v0[budget]
    brif v11, block3, block4
block3: cold
    v12 = call slow_check(v0, deliver, s0)
    brif v12, block11, block4
block4:
    v13 = icmp slt v9, v5
    brif v13, block1(v7, v9), block5
block5:                                     ; b3
    v14 = load v3[element v9]               ; r5
    v15 = load v14[length]                  ; is it ""?
    brif v15, block6, block1(v7, v9)
block6:                                     ; b4
    v16 = call str_eq(v14, v4)
    brif v16, block7, block8
block7:                                     ; b5
    store v9, v1[@2]
    store 1, v1[@3]
    return 0
block8:                                     ; b6, b7
    v17, v18 = sadd_overflow v7, 1          ; r3
    brif v18, block12, block10
block10:
    v19 = icmp ne v17, 2
    v20 = icmp sle v9, 3
    v21 = bor v19, v20
    brif v21, block1(v17, v9), block9
block9:                                     ; b8: null
    store 0, v1[@2]
    store 0, v1[@3]
    return 0
block11: cold
    return 1
block12: cold
    call fault(v0, overflow at s1)
    return 1
```
