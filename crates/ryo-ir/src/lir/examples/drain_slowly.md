An updating call in a loop that waits: the function to look at for what a frame
holds while a task is suspended.

- `left.remove_at(0)` gives back the updated list and the item. The list goes
  in moved. If the call fails, the moved count is gone, and what follows the
  loop still reads `left`: so, and only so, `left` is retained for the call
  and released when the call has ended well. If the arm led to no such read,
  the list would go in alone, with one count, and be changed in place.
- `h0` keeps `r3` for that read, as its line in the site table says.
- `sleep` is a native that waits. Six registers are read after it: the two
  parameters of the loop, the list, the total, two words, the nullable `last`,
  two words, and the item, which is still to be released.
- A wait can end with a signal. The runtime then enters the function as
  *failed at site 3*; no handler covers the site and no `catch` would take it,
  so `r3` and `r9` are released and the call fails to its caller. The run below
  shows it.
- `true` is no condition, so the loop has no test: only the `break` of the arm
  leaves it, and `b3` is the arm and what follows the loop in one.

# Source

```ryo
fn drain_slowly(items: [str], price: decimal, pause: duration) -> str {
  var left = items
  var total = 0.0
  var last: int? = null
  while true {
    let item = left.remove_at(0) catch {
      Fault => { break }
    }
    total += price
    last = item.len()
    sleep(pause)
  }
  "{total} for {last ?? 0}, {left.len()} left"
}
```

# The code

```text
f0 drain_slowly (r0: [str], r1: decimal, r2: duration) -> str, suspending
b0:
       r3 = retain r0
       r4 = const k2                                      ; 0
       r5 = const k3                                      ; null
       jump b1
b1:
  s0   signal_check deliver
       r6 = retain r3
       r7 = const k0                                      ; 0
  s1   r8, r9 = call_native n0, <t4 -> t13 & t4>, (move r6, r7); std_coll_remove_at
       release r3
       r3 = move r8
  s2   r4 = dec_add r4, r1
       r10 = len r9
       r5 = to_nullable r10
  s3   call_native_wait n1, <>, (r2)                      ; std_turns_sleep
       release r9
       jump b1
b2:  entry of h0
       r12 = failure_kind r11
       r7 = const k1                                      ; 2
       r13 = eq r12, r7
       branch r13, b3, b7
b3:
       release r11
       r13 = is_null r5
       branch r13, b4, b5
b4:
       r7 = const k0                                      ; 0
       jump b6
b5:
  s4   r7 = from_nullable r5
       jump b6
b6:
       r10 = len r3
  s5   r14 = text_build [r4, k4, r7, k5, r10, k6]         ; " for ", ", ", " left"
       release r3
       return (r14)
b7:
  s6   rethrow r11
```

# The frames

```text
f0 drain_slowly: 21 words
  @0   the caller's frame
  @1   function and site
  @2   result 0: str
  @3   r0   [str] lasting
  @4   r1   decimal
  @6   r2   duration
  @7   r3   [str] owned
  @8   r4   decimal
  @10  r5   int?
  @12  r6   [str] owned
  @13  r7   int
  @14  r8   [str] owned
  @15  r9   str owned
  @16  r10  int
  @17  r11  failure owned
  @18  r12  int
  @19  r13  bool
  @20  r14  str owned
```

# The sites

```text
f0 drain_slowly
  h0 catches errors and faults at b2, failure in r11, then caller; keeps r3
  s0  signal_check      5:3   fails to caller; full r3; read later r1 r2 r3 r4 r5
  s1  call_native       6:16  fails to h0; full r3
  s2  dec_add           9:5   fails to caller; full r3 r9
  s3  call_native_wait  11:5  fails to caller; full r3 r9; read later r1 r2 r3 r4 r5 r9
  s4  from_nullable     13:17 fails to caller; full r3
  s5  text_build        13:3  fails to caller; full r3
  s6  rethrow           6:16  fails to caller; full r3
```

# One run

```text
is cancelled in its second sleep

f0 b0   r3 = retain r0                                r3 = ["a", "bcd"]
        r4 = const k2                                 r4 = 0
        r5 = const k3                                 r5 = null
        jump b1
f0 b1   signal_check deliver
        r6 = retain r3                                r6 = ["a", "bcd"]
        r7 = const k0                                 r7 = 0
        r8, r9 = call_native n0, <t4 -> t13 & t4>, (move r6, r7)  r8 = ["bcd"], r9 = "a"
        release r3
        r3 = move r8                                  r3 = ["bcd"]
        r4 = dec_add r4, r1                           r4 = 1.5
        r10 = len r9                                  r10 = 1
        r5 = to_nullable r10                          r5 = 1
        call_native_wait n1, <>, (r2)                 waits
        release r9
        jump b1
f0 b1   signal_check deliver
        r6 = retain r3                                r6 = ["bcd"]
        r7 = const k0                                 r7 = 0
        r8, r9 = call_native n0, <t4 -> t13 & t4>, (move r6, r7)  r8 = [], r9 = "bcd"
        release r3
        r3 = move r8                                  r3 = []
        r4 = dec_add r4, r1                           r4 = 3
        r10 = len r9                                  r10 = 3
        r5 = to_nullable r10                          r5 = 3
        call_native_wait n1, <>, (r2)                 waits, drain_slowly fails
```

# In Cranelift

`ss0` and `ss1` are slots of the machine's stack for the words that a native
takes and gives. The native is called in its direct form at `s1`, so only
`block9` follows if it fails; at `s3` it can also wait.

`r1` and `r2` never change, so their words in the frame hold good, and nothing
saves them. Where the null of `r5` meets `?? 0`, its value word is 0 already:
`b4`, `b5` and `s4` are gone.

```text
function f0 drain_slowly(task, frame, entry) -> status
block0(v0: i64, v1: i64, v2: i64):
    br_table v2, block2, [block1, block2, block17, block19, block2, block2, block2, block2, block18, block20]
block1:                                     ; b0
    v3 = load v1[@3]                        ; r0
    call retain(v3)                         ; r3
    jump block3(v3, 0, 0, 0)
block2: cold                                ; no entry
    trap
block3(v4: i64, v5: i128, v6: i64, v7: i64):  ; b1: r3, r4, r5
    v8 = count_down v0[budget]
    brif v8, block4, block5(v4, v5, v6, v7)
block4: cold
    store s0, v1[@1]
    v9 = call slow_check(v0, deliver, s0)   ; may yield
    br_table v9, block5(v4, v5, v6, v7), [block5(v4, v5, v6, v7), block15(v4), block12(v4, v5, v6, v7, 0)]
block5(v10: i64, v11: i128, v12: i64, v13: i64):  ; r3, r4, r5
    call retain(v10)                        ; r6
    store v10, ss0
    store 0, ss0+8                          ; r7
    v14 = call native(v0, n0, s1, ss0, ss1)
    brif v14, block9, block6
block6:
    v15 = load ss1                          ; r8, which becomes r3
    v16 = load ss1+8                        ; r9
    call release(v10)                       ; r3 as it was
    v17 = load.i128 v1[@4]                  ; r1
    v18, v19 = call dec_add(v11, v17)       ; r4
    brif v19, block14(v15, v16, v19 at s2), block7
block7:
    v20 = call str_len(v16)                 ; r10, and with a 1 it is r5
    v21 = load v1[@6]                       ; r2
    store v21, ss0
    store s3, v1[@1]
    v22 = call native_wait(v0, v1, n1, s3, ss0)
    br_table v22, block8(v15, v18, v20, v16), [block8(v15, v18, v20, v16), block16(v15, v16), block12(v15, v18, v20, 1, v16)]
block8(v23: i64, v24: i128, v25: i64, v26: i64):  ; r3, r4, r5, r9
    call release(v26)
    jump block3(v23, v24, v25, 1)
block9: cold                                ; s1 failed: h0, b2
    v27 = call pending_kind(v0)             ; r12
    br_table v27, block15(v10), [block15(v10), block11, block10]
block10: cold                               ; b3
    v28 = call take_failure(v0)             ; r11
    call release(v28)
    v29 = load v10[length]                  ; r10
    v30 = call text(v0, s5, v11, v12, v29)  ; r14; s4
    call release(v10)                       ; r3, on both ways
    brif v30, block13, block21
block11: cold                               ; b7
    v31 = call take_failure(v0)             ; r11
    call rethrow(v0, v31, s6)
    jump block15(v10)
block12(v32: i64, v33: i128, v34: i64, v35: i64, v36: i64): cold  ; waits
    store v32, v1[@7]                       ; save r3
    store v33, v1[@8]                       ; save r4, two words
    store v34, v1[@10]                      ; save r5
    store v35, v1[@11]
    store v36, v1[@15]                      ; save r9, which is empty at s0
    return 2
block13: cold
    store v30, v1[@2]
    return 0
block14(v37: i64, v38: i64, v39: i64): cold
    call fault(v0, v39)
    jump block16(v37, v38)
block15(v40: i64): cold                     ; the failure is in the channel
    call release(v40)                       ; r3
    return 1
block16(v41: i64, v42: i64): cold           ; the failure is in the channel
    call release(v41)                       ; r3
    call release(v42)                       ; r9
    return 1
block17: cold                               ; done at s0
    v43 = load v1[@7]                       ; r3
    v44 = load.i128 v1[@8]                  ; r4
    v45 = load v1[@10]                      ; r5
    v46 = load v1[@11]
    jump block5(v43, v44, v45, v46)
block18: cold                               ; done at s3
    v47 = load v1[@7]                       ; r3
    v48 = load.i128 v1[@8]                  ; r4
    v49 = load v1[@10]                      ; r5
    v50 = load v1[@15]                      ; r9
    jump block8(v47, v48, v49, v50)
block19: cold                               ; failed at s0
    v51 = load v1[@7]                       ; r3
    jump block15(v51)
block20: cold                               ; failed at s3
    v52 = load v1[@7]                       ; r3
    v53 = load v1[@15]                      ; r9
    jump block16(v52, v53)
block21: cold
    call fault(v0, overflow at s5)
    return 1
```
