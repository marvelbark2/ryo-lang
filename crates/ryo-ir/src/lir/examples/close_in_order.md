`defer` in its three forms: always, on a condition, and in loops.

The code is written by hand, and that of the lowering ([`crate::lower::fail`])
does the same in another way at two places, which are named below. Both have the
same ends: the tests run this code, and what the lowering makes of the source.

- A `defer` is no instruction. Its expression stands here twice: before the
  `return`, for the exits without a failure (`b24` to `b27`), and in a *cleanup*
  handler for the others, which ends in a `rethrow` (`b1` to `b14`). The handlers
  stand one in the other as the registrations were made, so the last one made
  runs first (§9.6(2)). A second `return` would go to the same copy.
- `defer close("extra", …)` is reached or not. Here the `bool` in `r4` remembers
  it. The lowering has one form for whatever is no statement of the outermost
  block: it makes a list before the `if`, which has one entry or none.
- The `defer` in the loops registers as often as it is reached. Each time, an
  entry is appended to the list `r5`, which is there before the outer loop
  begins. The type of the entries is an enum made for it, whose case holds
  `label` and `part`. The list is run from its end.
- The expression sees the values that the variables have at the end (§9.6(3)).
  `part` never changes. `label` changes after the inner loop, so at the end of
  its scope the new value is stored into the entries of this `label`: in `b28`
  on the normal way, in `b30` where something failed. `r20` is where they begin.
  The lowering needs no loop for that. It has a second list, with one item for
  each run of the scope, and each entry has the place of the item. So one store
  at the end of the scope serves them all.
- A loop that lowering adds has a check like any other, which holds a signal
  back: the `defer`s run to their end.
- While a cleanup runs, the failure is in `r29`. If a deferred call fails too,
  a handler inside the first (`h1`, `h3`, `h5`, `h7`) joins the two. The first
  goes on and the second is logged (§9.6(5)).
- If a deferred expression fails on a normal exit, the exit goes on with its
  failure, and what is still registered runs (§9.6(1), §9.6(5)): `s21` fails
  to `h4`, `s12` to `h0`, `s13` to the caller.
- Each handler keeps the registers that its code reads. What a site holds
  beside them is released on the way: `r15` at `s21`, or `r19` at `s15`.

# Source

```ryo
error Stuck(door: str) -> 409

fn close(name: str, stuck: [str]) -> void {
  require !(name in stuck) else Stuck(door: name)
}

fn close_in_order(names: [str], extra: bool, stuck: [str]) -> int {
  defer close("base", stuck)
  var opened = 0
  if extra {
    defer close("extra", stuck)
  }
  for name in names {
    var label = name
    for part in 1..2 {
      defer close("{label}.{part}", stuck)
      opened += 1
    }
    label = label + "!"
  }
  require opened < 4 else Stuck(door: "body")
  opened
}
```

# The code

```text
f0 close (r0: str, r1: [str]) -> void, direct
b0:
       r2 = list_contains r1, r0
       branch r2, b1, b2
b1:
       r3 = retain r0
       r4 = new_object t14, {r3}                          ; Stuck
  s0   throw r4
b2:
       return ()

f1 close_in_order (r0: [str], r1: bool, r2: [str]) -> int, direct
b0:
       r6 = const k1                                      ; 0
       r7 = const k2                                      ; 1
       r3 = const k1                                      ; 0
       r4 = const k5                                      ; false
       branch r1, b15, b16
b1:  entry of h0
       r16 = const k7                                     ; "base"
  s0   call f0, (r16, r2)                                 ; close
       jump b2
b2:
  s1   rethrow r29
b3:  entry of h1
       r29 = join_failures r29, r30
       jump b2
b4:  entry of h2
       branch r4, b5, b6
b5:
       r16 = const k8                                     ; "extra"
  s2   call f0, (r16, r2)                                 ; close
       jump b6
b6:
  s3   rethrow r29
b7:  entry of h3
       r29 = join_failures r29, r30
       jump b6
b8:  entry of h4
       jump b9
b9:
       r8 = lt r6, r9
       branch r8, b31, b10
b10:
       release r5
  s4   rethrow r29
b11:  entry of h5
       r29 = join_failures r29, r30
       jump b9
b12:  entry of h6
       r21 = copy r20
       r8 = lt r21, r9
       branch r8, b30, b13
b13:
       release r19
  s5   rethrow r29
b14:  entry of h7
       r29 = join_failures r29, r30
       jump b13
b15:
       r4 = const k6                                      ; true
       jump b16
b16:
       r5 = new_list ()
       r9 = const k1                                      ; 0
       r17 = const k0                                     ; -1
       jump b17
b17:
       r18 = list_next r0, r17, b18, b22
b18:
  s6   signal_check deliver
       r19 = retain r18
       r20 = copy r9
       r22 = const k2                                     ; 1
       r23 = const k3                                     ; 2
       jump b19
b19:
  s7   signal_check deliver
       r24 = retain r19
       r25 = new_object t16, {r24, r22}                   ; deferred.close
  s8   list_append r5, r25
       r9 = len r5
  s9   r3 = int_add r3, r7
       range_next r22, r23, inclusive=true, b19, b20
b20:
       r16 = const k10                                    ; "!"
  s10  r26 = concat r19, r16
       release r19
       r19 = move r26
       r21 = copy r20
       r8 = lt r21, r9
       branch r8, b28, b21
b21:
       release r19
       jump b17
b22:
       r27 = const k4                                     ; 4
       r8 = lt r3, r27
       branch r8, b24, b23
b23:
       r16 = const k9                                     ; "body"
       r24 = retain r16
       r28 = new_object t14, {r24}                        ; Stuck
  s11  throw r28
b24:
       r8 = lt r6, r9
       branch r8, b29, b25
b25:
       release r5
       branch r4, b26, b27
b26:
       r16 = const k8                                     ; "extra"
  s12  call f0, (r16, r2)                                 ; close
       jump b27
b27:
       r16 = const k7                                     ; "base"
  s13  call f0, (r16, r2)                                 ; close
       return (r3)
b28:
  s14  signal_check hold
       r24 = retain r19
  s15  store r5, [r21] as t16.0, r24
       range_next r21, r9, inclusive=false, b28, b21
b29:
  s16  signal_check hold
  s17  r10 = int_sub r9, r7
       r9 = copy r10
  s18  r11 = list_get r5, r9, proved=false
  s19  r12 = as_type r11, t16                             ; deferred.close
       r13 = field_get r12, .0
       r14 = field_get r12, .1
  s20  r15 = text_build [r13, k11, r14]                   ; "."
  s21  call f0, (r15, r2)                                 ; close
       release r15
       jump b24
b30:
  s22  signal_check hold
       r24 = retain r19
  s23  store r5, [r21] as t16.0, r24
       range_next r21, r9, inclusive=false, b30, b13
b31:
  s24  signal_check hold
  s25  r10 = int_sub r9, r7
       r9 = copy r10
  s26  r11 = list_get r5, r9, proved=false
  s27  r12 = as_type r11, t16                             ; deferred.close
       r13 = field_get r12, .0
       r14 = field_get r12, .1
  s28  r15 = text_build [r13, k11, r14]                   ; "."
  s29  call f0, (r15, r2)                                 ; close
       release r15
       jump b9
```

# The frames

```text
f0 close: 7 words
  @0   the caller's frame
  @1   function and site
  @2   r0   str lasting
  @3   r1   [str] lasting
  @4   r2   bool
  @5   r3   str owned
  @6   r4   Stuck owned

f1 close_in_order: 34 words
  @0   the caller's frame
  @1   function and site
  @2   result 0: int
  @3   r0   [str] lasting
  @4   r1   bool
  @5   r2   [str] lasting
  @6   r3   int
  @7   r4   bool
  @8   r5   [deferred] owned
  @9   r6   int
  @10  r7   int
  @11  r8   bool
  @12  r9   int
  @13  r10  int
  @14  r11  deferred borrows r5
  @15  r12  deferred.close borrows r5
  @16  r13  str borrows r5
  @17  r14  int
  @18  r15  str owned
  @19  r16  str lasting
  @20  r17  int
  @21  r18  str lasting
  @22  r19  str owned
  @23  r20  int
  @24  r21  int
  @25  r22  int
  @26  r23  int
  @27  r24  str owned
  @28  r25  deferred.close owned
  @29  r26  str owned
  @30  r27  int
  @31  r28  Stuck owned
  @32  r29  failure owned
  @33  r30  failure owned
```

# The sites

```text
f0 close
  s0  throw             4:3   fails to caller; full nothing

f1 close_in_order
  h0 cleans up at b1, failure in r29, then caller; keeps nothing
  h1 cleans up at b3, failure in r30, then caller; keeps r29
  h2 cleans up at b4, failure in r29, then h0; keeps nothing
  h3 cleans up at b7, failure in r30, then h0; keeps r29
  h4 cleans up at b8, failure in r29, then h2; keeps r5
  h5 cleans up at b11, failure in r30, then h2; keeps r5 r29
  h6 cleans up at b12, failure in r29, then h4; keeps r5 r19
  h7 cleans up at b14, failure in r30, then h4; keeps r5 r19 r29
  s0  call              8:9   fails to h1; full r29
  s1  rethrow           8:9   fails to caller; full nothing
  s2  call              11:11 fails to h3; full r29
  s3  rethrow           11:11 fails to h0; full nothing
  s4  rethrow           16:13 fails to h2; full nothing
  s5  rethrow           16:7  fails to h4; full r5
  s6  signal_check      13:3  fails to h4; full r5
  s7  signal_check      15:5  fails to h6; full r5 r19
  s8  list_append       16:7  fails to h6; full r5 r19
  s9  int_add           17:7  fails to h6; full r5 r19
  s10 concat            19:13 fails to h6; full r5 r19
  s11 throw             21:3  fails to h4; full r5
  s12 call              11:11 fails to h0; full nothing
  s13 call              8:9   fails to caller; full nothing
  s14 signal_check      16:7  fails to h4; full r5 r19
  s15 store             16:7  fails to h4; full r5 r19
  s16 signal_check      16:7  fails to h4; full r5
  s17 int_sub           16:7  fails to h4; full r5
  s18 list_get          16:7  fails to h4; full r5
  s19 as_type           16:7  fails to h4; full r5
  s20 text_build        16:19 fails to h4; full r5
  s21 call              16:13 fails to h4; full r5 r15
  s22 signal_check      16:7  fails to h7; full r5 r19 r29
  s23 store             16:7  fails to h7; full r5 r19 r29
  s24 signal_check      16:7  fails to h5; full r5 r29
  s25 int_sub           16:7  fails to h5; full r5 r29
  s26 list_get          16:7  fails to h5; full r5 r29
  s27 as_type           16:7  fails to h5; full r5 r29
  s28 text_build        16:19 fails to h5; full r5 r29
  s29 call              16:13 fails to h5; full r5 r15 r29
```

# One run

```text
goes on after one that fails

f1 b0   r6 = const k1                                 r6 = 0
        r7 = const k2                                 r7 = 1
        r3 = const k1                                 r3 = 0
        r4 = const k5                                 r4 = false
        branch r1, b15, b16
f1 b15  r4 = const k6                                 r4 = true
        jump b16
f1 b16  r5 = new_list ()                              r5 = []
        r9 = const k1                                 r9 = 0
        r17 = const k0                                r17 = -1
        jump b17
f1 b17  r18 = list_next r0, r17, b18, b22             r17 = 0, r18 = "a"
f1 b18  signal_check deliver
        r19 = retain r18                              r19 = "a"
        r20 = copy r9                                 r20 = 0
        r22 = const k2                                r22 = 1
        r23 = const k3                                r23 = 2
        jump b19
f1 b19  signal_check deliver
        r24 = retain r19                              r24 = "a"
        r25 = new_object t16, {r24, r22}              r25 = deferred.close(label: "a", part: 1)
        list_append r5, r25                           r5 = [deferred.close(label: "a", part: 1)]
        r9 = len r5                                   r9 = 1
        r3 = int_add r3, r7                           r3 = 1
        range_next r22, r23, inclusive=true, b19, b20  r22 = 2
f1 b19  signal_check deliver
        r24 = retain r19                              r24 = "a"
        r25 = new_object t16, {r24, r22}              r25 = deferred.close(label: "a", part: 2)
        list_append r5, r25                           r5 = [deferred.close(label: "a", part: 1), deferred.close(label: "a", part: 2)]
        r9 = len r5                                   r9 = 2
        r3 = int_add r3, r7                           r3 = 2
        range_next r22, r23, inclusive=true, b19, b20
f1 b20  r16 = const k10                               r16 = "!"
        r26 = concat r19, r16                         r26 = "a!"
        release r19
        r19 = move r26                                r19 = "a!"
        r21 = copy r20                                r21 = 0
        r8 = lt r21, r9                               r8 = true
        branch r8, b28, b21
f1 b28  signal_check hold
        r24 = retain r19                              r24 = "a!"
        store r5, [r21] as t16.0, r24                 r5 = [deferred.close(label: "a!", part: 1), deferred.close(label: "a", part: 2)]
        range_next r21, r9, inclusive=false, b28, b21  r21 = 1
f1 b28  signal_check hold
        r24 = retain r19                              r24 = "a!"
        store r5, [r21] as t16.0, r24                 r5 = [deferred.close(label: "a!", part: 1), deferred.close(label: "a!", part: 2)]
        range_next r21, r9, inclusive=false, b28, b21
f1 b21  release r19
        jump b17
f1 b17  r18 = list_next r0, r17, b18, b22
f1 b22  r27 = const k4                                r27 = 4
        r8 = lt r3, r27                               r8 = true
        branch r8, b24, b23
f1 b24  r8 = lt r6, r9                                r8 = true
        branch r8, b29, b25
f1 b29  signal_check hold
        r10 = int_sub r9, r7                          r10 = 1
        r9 = copy r10                                 r9 = 1
        r11 = list_get r5, r9, proved=false           r11 = deferred.close(label: "a!", part: 2)
        r12 = as_type r11, t16                        r12 = deferred.close(label: "a!", part: 2)
        r13 = field_get r12, .0                       r13 = "a!"
        r14 = field_get r12, .1                       r14 = 2
        r15 = text_build [r13, k11, r14]              r15 = "a!.2"
        call f0, (r15, r2)
f0 b0   r2 = list_contains r1, r0                     r2 = false
        branch r2, b1, b2
f0 b2   return ()                                     back
f1 b29  release r15
        jump b24
f1 b24  r8 = lt r6, r9                                r8 = true
        branch r8, b29, b25
f1 b29  signal_check hold
        r10 = int_sub r9, r7                          r10 = 0
        r9 = copy r10                                 r9 = 0
        r11 = list_get r5, r9, proved=false           r11 = deferred.close(label: "a!", part: 1)
        r12 = as_type r11, t16                        r12 = deferred.close(label: "a!", part: 1)
        r13 = field_get r12, .0                       r13 = "a!"
        r14 = field_get r12, .1                       r14 = 1
        r15 = text_build [r13, k11, r14]              r15 = "a!.1"
        call f0, (r15, r2)
f0 b0   r2 = list_contains r1, r0                     r2 = true
        branch r2, b1, b2
f0 b1   r3 = retain r0                                r3 = "a!.1"
        r4 = new_object t14, {r3}                     r4 = Stuck(door: "a!.1")
        throw r4                                      close fails, to h4, r29 = Stuck(door: "a!.1")
f1 b8   jump b9
f1 b9   r8 = lt r6, r9                                r8 = false
        branch r8, b31, b10
f1 b10  release r5
        rethrow r29                                   to h2, r29 = Stuck(door: "a!.1")
f1 b4   branch r4, b5, b6
f1 b5   r16 = const k8                                r16 = "extra"
        call f0, (r16, r2)
f0 b0   r2 = list_contains r1, r0                     r2 = true
        branch r2, b1, b2
f0 b1   r3 = retain r0                                r3 = "extra"
        r4 = new_object t14, {r3}                     r4 = Stuck(door: "extra")
        throw r4                                      close fails, to h3, r30 = Stuck(door: "extra")
f1 b7   r29 = join_failures r29, r30                  r29 = Stuck(door: "a!.1")
        jump b6
f1 b6   rethrow r29                                   to h0, r29 = Stuck(door: "a!.1")
f1 b1   r16 = const k7                                r16 = "base"
        call f0, (r16, r2)
f0 b0   r2 = list_contains r1, r0                     r2 = false
        branch r2, b1, b2
f0 b2   return ()                                     back
f1 b1   jump b2
f1 b2   rethrow r29                                   close_in_order fails
```

# In Cranelift

Here `call_direct` stands for a direct call as the page of `parse_or_zero`
writes it out: the frame, the arguments, the call, and `leave` or `unwound`. It
gives 0, or 1 with the failure in the channel.

The copies for the exits that fail are cold. A `rethrow` that goes to a handler
of the same function is a jump that passes the failure on: `s3`, `s4` and `s5`
emit nothing. The channel is read (`take_failure`) only where a call or a fault
put something there. A slow check that holds signals back does not fail.

```text
function f0 close(task, frame, entry) -> status
block0(v0: i64, v1: i64, v2: i64):
    v3 = load v1[@2]                        ; r0
    v4 = load v1[@3]                        ; r1
    v5 = call list_contains(v4, v3)         ; r2
    brif v5, block1, block2
block1:                                     ; b1
    call retain(v3)                         ; r3
    v6 = call new_object(v0, t14)           ; r4
    store v3, v6[.0]
    call throw(v0, v6, s0)
    return 1
block2:                                     ; b2
    return 0

function f1 close_in_order(task, frame, entry) -> status
block0(v0: i64, v1: i64, v2: i64):
    v3 = load v1[@3]                        ; r0
    v4 = load v1[@4]                        ; r1
    v5 = load v1[@5]                        ; r2
    brif v4, block1(1), block1(0)           ; b15 is only an edge
block1(v6: i64):                            ; b16: r4
    v7 = call new_list(v0, 0)               ; r5
    v8 = load v3[length]
    jump block2(0, v7, 0, -1)
block2(v9: i64, v10: i64, v11: i64, v12: i64):  ; b17: r3, r5, r9, r17
    v13 = iadd v12, 1                       ; r17
    v14 = icmp slt v13, v8
    brif v14, block3, block18
block3:                                     ; b18; from here on r20 is v11
    v15 = count_down v0[budget]
    brif v15, block4, block5
block4: cold
    v16 = call slow_check(v0, deliver, s6)
    brif v16, block30(v10, v11), block5
block5:
    v17 = load v3[element v13]              ; r18
    call retain(v17)                        ; r19
    jump block6(v9, v10, v11, 1)
block6(v18: i64, v19: i64, v20: i64, v21: i64):  ; b19: r3, r5, r9, r22
    v22 = count_down v0[budget]
    brif v22, block7, block8
block7: cold
    v23 = call slow_check(v0, deliver, s7)
    brif v23, block47(v19, v20), block8
block8:
    call retain(v17)                        ; r24
    v24 = call new_object(v0, t16)          ; r25
    store v17, v24[.0]
    store v21, v24[.1]
    v25, v26 = call list_append(v0, v19, v24)  ; r5
    brif v26, block46(v25, v20, v26 at s8), block9
block9:
    v27 = load v25[length]                  ; r9
    v28, v29 = sadd_overflow v18, 1         ; r3
    brif v29, block46(v25, v27, overflow at s9), block10
block10:
    v30 = iadd v21, 1                       ; r22
    v31 = icmp slt v21, 2
    brif v31, block6(v28, v25, v27, v30), block11
block11:                                    ; b20
    v32, v33 = call concat(v0, v17, k10)    ; r26
    brif v33, block46(v25, v27, v33 at s10), block12
block12:
    call release(v17)                       ; r19, which is v32 from here on
    v34 = icmp slt v11, v27
    brif v34, block13(v25, v11), block17(v25)
block13(v35: i64, v36: i64):                ; b28: r5, r21
    v37 = count_down v0[budget]
    brif v37, block14, block15
block14: cold
    call slow_check(v0, hold, s14)
    jump block15
block15:
    call retain(v32)                        ; r24
    v38, v39 = call store(v0, v35, s15, v36, v32)  ; r5
    brif v39, block29, block16
block16:
    v40 = iadd v36, 1                       ; r21
    v41 = icmp slt v40, v27
    brif v41, block13(v38, v40), block17(v38)
block17(v42: i64):                          ; b21: r5
    call release(v32)                       ; r19
    jump block2(v28, v42, v27, v13)
block18:                                    ; b22
    v43 = icmp slt v9, 4
    brif v43, block20(v10, v11), block19
block19:                                    ; b23
    v44 = call new_object(v0, t14)          ; r28; r24 is a constant
    store k9, v44[.0]
    call throw(v0, v44, s11)
    jump block30(v10, v11)
block20(v45: i64, v46: i64):                ; b24: r5, r9
    v47 = icmp slt 0, v46
    brif v47, block21, block25
block21:                                    ; b29
    v48 = count_down v0[budget]
    brif v48, block22, block23
block22: cold
    call slow_check(v0, hold, s16)
    jump block23
block23:
    v49 = isub v46, 1                       ; r9; after the test s17 cannot fail
    v50 = load v45[length]
    v51 = icmp ult v49, v50
    brif v51, block24, block28(v49, index at s18)
block24:
    v52 = load v45[element v49]             ; r12; an enum of one case: s19
    v53 = load v52[.0]                      ; r13
    v54 = load v52[.1]                      ; r14
    v55 = call text(v0, s20, v53, v54)      ; r15
    brif v55, block26, block28(v49, overflow at s20)
block26:
    v56 = call_direct f0(v55, v5)           ; s21
    call release(v55)                       ; r15, on both ways
    brif v56, block30(v45, v49), block20(v45, v49)
block25:                                    ; b25
    call release(v45)                       ; r5
    brif v6, block27, block31
block27:                                    ; b26
    v57 = call_direct f0(k8, v5)            ; s12
    brif v57, block45, block31
block31:                                    ; b27
    v58 = call_direct f0(k7, v5)            ; s13
    brif v58, block33, block32
block32:
    store v9, v1[@2]
    return 0
block33: cold
    return 1
block28(v59: i64, v60: i64): cold           ; s18, s20: r9 and the fault
    call fault(v0, v60)
    jump block30(v45, v59)
block29: cold                               ; s15
    call fault(v0, v39 at s15)
    call release(v32)                       ; r19, which h4 does not keep
    jump block30(v38, v27)
block30(v61: i64, v62: i64): cold           ; h4, b8: r5, r9
    v63 = call take_failure(v0)             ; r29
    jump block34(v61, v62, v63)
block34(v64: i64, v65: i64, v66: i64): cold  ; b9: r5, r9, r29
    v67 = icmp slt 0, v65
    brif v67, block35, block41
block35: cold                               ; b31
    v68 = count_down v0[budget]
    brif v68, block36, block37
block36: cold
    call slow_check(v0, hold, s24)
    jump block37
block37: cold
    v69 = isub v65, 1                       ; r9; s25
    v70 = load v64[length]
    v71 = icmp ult v69, v70
    brif v71, block38, block39(index at s26)
block38: cold
    v72 = load v64[element v69]             ; r12; s27
    v73 = load v72[.0]                      ; r13
    v74 = load v72[.1]                      ; r14
    v75 = call text(v0, s28, v73, v74)      ; r15
    brif v75, block40, block39(overflow at s28)
block39(v76: i64): cold
    call fault(v0, v76)
    jump block54
block40: cold
    v77 = call_direct f0(v75, v5)           ; s29
    call release(v75)                       ; r15, on both ways
    brif v77, block54, block34(v64, v69, v66)
block54: cold                               ; h5, b11
    v78 = call take_failure(v0)             ; r30
    v79 = call join_failures(v0, v66, v78)  ; r29
    jump block34(v64, v69, v79)
block41: cold                               ; b10
    call release(v64)                       ; r5
    brif v6, block42, block44(v66)          ; s4, to h2, b4
block42: cold                               ; b5
    v80 = call_direct f0(k8, v5)            ; s2
    brif v80, block43, block44(v66)
block43: cold                               ; h3, b7
    v81 = call take_failure(v0)             ; r30
    v82 = call join_failures(v0, v66, v81)  ; r29
    jump block44(v82)
block45: cold                               ; s12 failed
    v83 = call take_failure(v0)             ; r29
    jump block44(v83)
block44(v84: i64): cold                     ; b6, s3, to h0, b1: r29
    v85 = call_direct f0(k7, v5)            ; s0
    brif v85, block55, block56(v84)
block55: cold                               ; h1, b3
    v86 = call take_failure(v0)             ; r30
    v87 = call join_failures(v0, v84, v86)  ; r29
    jump block56(v87)
block56(v88: i64): cold                     ; b2: r29
    call rethrow(v0, v88, s1)
    return 1
block46(v89: i64, v90: i64, v91: i64): cold  ; s8, s9, s10: r5, r9, the fault
    call fault(v0, v91)
    jump block47(v89, v90)
block47(v92: i64, v93: i64): cold           ; h6, b12: r5, r9
    v94 = call take_failure(v0)             ; r29
    v95 = icmp slt v11, v93
    brif v95, block48(v92, v11), block53(v92, v94)
block48(v96: i64, v97: i64): cold           ; b30: r5, r21
    v98 = count_down v0[budget]
    brif v98, block49, block50
block49: cold
    call slow_check(v0, hold, s22)
    jump block50
block50: cold
    call retain(v17)                        ; r24
    v99, v100 = call store(v0, v96, s23, v97, v17)  ; r5
    brif v100, block52, block51
block51: cold
    v101 = iadd v97, 1                      ; r21
    v102 = icmp slt v101, v93
    brif v102, block48(v99, v101), block53(v99, v94)
block52: cold                               ; h7, b14
    call fault(v0, v100 at s23)
    v103 = call take_failure(v0)            ; r30
    v104 = call join_failures(v0, v94, v103)  ; r29
    jump block53(v99, v104)
block53(v105: i64, v106: i64): cold         ; b13: r5, r29
    call release(v17)                       ; r19
    jump block34(v105, v93, v106)           ; s5, to h4
```
