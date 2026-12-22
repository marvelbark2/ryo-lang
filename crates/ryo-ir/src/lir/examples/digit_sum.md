The digits of a number in some base, added: a `while`, and the arithmetic of
`int`.

- The condition of a `while` has a block of its own, `b4`, to which the body
  jumps back. The check begins the body, so an iteration that does not take
  place costs none.
- The value of an `if` is one register that both sides write.
- `sum += digit` evaluates its place once (§7.1(4)); a variable is a register,
  so nothing is left of that.
- `/` of two `int`s is a `decimal`, here in `r8`, two words. `int(…)` faults if
  it is not whole.
- No register is counted, so an instruction that fails leaves nothing to give
  back: every site says `full nothing`.

# Source

```ryo
fn digit_sum(n: int, base: int) -> int {
  var rest = if n < 0 { -n } else { n }
  var sum = 0
  while rest > 0 {
    let digit = rest % base
    sum += digit
    rest = int((rest - digit) / base)
  }
  sum
}
```

# The code

```text
f0 digit_sum (r0: int, r1: int) -> int, direct
b0:
       r2 = const k0                                      ; 0
       r3 = lt r0, r2
       branch r3, b1, b2
b1:
  s0   r4 = int_neg r0
       jump b3
b2:
       r4 = copy r0
       jump b3
b3:
       r5 = const k0                                      ; 0
       jump b4
b4:
       r3 = lt r2, r4
       branch r3, b5, b6
b5:
  s1   signal_check deliver
  s2   r6 = int_rem r4, r1
  s3   r5 = int_add r5, r6
  s4   r7 = int_sub r4, r6
  s5   r8 = int_div r7, r1
  s6   r4 = dec_to_int r8
       jump b4
b6:
       return (r5)
```

# The frames

```text
f0 digit_sum: 13 words
  @0   the caller's frame
  @1   function and site
  @2   result 0: int
  @3   r0   int
  @4   r1   int
  @5   r2   int
  @6   r3   bool
  @7   r4   int
  @8   r5   int
  @9   r6   int
  @10  r7   int
  @11  r8   decimal
```

# The sites

```text
f0 digit_sum
  s0  int_neg           2:25  fails to caller; full nothing
  s1  signal_check      4:3   fails to caller; full nothing
  s2  int_rem           5:17  fails to caller; full nothing
  s3  int_add           6:5   fails to caller; full nothing
  s4  int_sub           7:17  fails to caller; full nothing
  s5  int_div           7:16  fails to caller; full nothing
  s6  dec_to_int        7:12  fails to caller; full nothing
```

# One run

```text
adds the digits

f0 b0   r2 = const k0                                 r2 = 0
        r3 = lt r0, r2                                r3 = false
        branch r3, b1, b2
f0 b2   r4 = copy r0                                  r4 = 34
        jump b3
f0 b3   r5 = const k0                                 r5 = 0
        jump b4
f0 b4   r3 = lt r2, r4                                r3 = true
        branch r3, b5, b6
f0 b5   signal_check deliver
        r6 = int_rem r4, r1                           r6 = 4
        r5 = int_add r5, r6                           r5 = 4
        r7 = int_sub r4, r6                           r7 = 30
        r8 = int_div r7, r1                           r8 = 3
        r4 = dec_to_int r8                            r4 = 3
        jump b4
f0 b4   r3 = lt r2, r4                                r3 = true
        branch r3, b5, b6
f0 b5   signal_check deliver
        r6 = int_rem r4, r1                           r6 = 3
        r5 = int_add r5, r6                           r5 = 7
        r7 = int_sub r4, r6                           r7 = 0
        r8 = int_div r7, r1                           r8 = 0
        r4 = dec_to_int r8                            r4 = 0
        jump b4
f0 b4   r3 = lt r2, r4                                r3 = false
        branch r3, b5, b6
f0 b6   return (r5)
```

# In Cranelift

Every fault goes to one block, since nothing has to be released on the way. The
three lines that count a step down are written out here and shortened to
`count_down` on the other pages.

```text
function f0 digit_sum(task, frame, entry) -> status
block0(v0: i64, v1: i64, v2: i64):
    v3 = load v1[@3]                        ; r0
    v4 = load v1[@4]                        ; r1
    v5 = icmp slt v3, 0
    brif v5, block1, block2(v3, 0)          ; b2 is only an edge
block1:                                     ; b1
    v6 = ineg v3
    v7 = icmp eq v3, MIN
    brif v7, block11(overflow at s0), block2(v6, 0)
block2(v8: i64, v9: i64):                   ; b4: r4, r5
    v10 = icmp slt 0, v8
    brif v10, block3, block10
block3:                                     ; b5
    v11 = load v0[budget]
    v12 = isub v11, 1
    store v12, v0[budget]
    v13 = ishl v12, 1                       ; direct: the lower 63 bits
    brif v13, block5, block4
block4: cold
    v14 = call slow_check(v0, deliver, s1)
    brif v14, block12, block5
block5:
    brif v4, block6, block11(division_by_zero at s2)
block6:
    v15 = srem v8, v4                       ; r6
    v16, v17 = sadd_overflow v9, v15        ; r5
    brif v17, block11(overflow at s3), block7
block7:
    v18, v19 = ssub_overflow v8, v15        ; r7
    brif v19, block11(overflow at s4), block8
block8:
    v20, v21 = call int_div(v18, v4)        ; r8, an i128
    brif v21, block11(v21 at s5), block9
block9:
    v22, v23 = call dec_to_int(v20)         ; r4
    brif v23, block11(v23 at s6), block2(v22, v16)
block10:                                    ; b6
    store v9, v1[@2]
    return 0
block11(v24: i64): cold
    call fault(v0, v24)
    return 1
block12: cold                               ; the signal is in the channel
    return 1
```
