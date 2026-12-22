Counts into a map inside a record: the two other kinds of `for`, a store
through a path, and a variable with a refined type.

- `1..rounds` includes its end and is not entered if `rounds` is 0, so the
  first test stands before the loop. `range_next` steps and tests at once, and
  never past the last value, so it cannot overflow.
- A map gives its entries in the order of the keys. The cursor, two plain
  words, says how far the loop is; the map stays what it was, held by whoever
  called.
- `tally.words[word] = …` is one `store`. It copies those levels of the value
  that are shared and no others: here the record and the map have one count
  each, so nothing is copied.
- For `??`, `map_get` gives null where there is no such key.
- `total` must stay from 0 to 50. The new value is made in `r14` and checked
  before the variable changes, so a handler or a `defer` that reads `total`
  sees the old one.
- The record is owned and full at every site from `b1` on, so the map of each
  names it: whatever fails there, the unwinding gives it back.

# Source

```ryo
type Tally { words: map<str, int>, total: int }

fn count_words(weights: map<str, int>, rounds: int) -> Tally {
  var tally: Tally = { words: [:], total: 0 }
  var total: int(0..50) = 0
  for round in 1..rounds {
    for word, weight in weights {
      tally.words[word] = (tally.words[word] ?? 0) + weight
      total += weight
    }
  }
  tally.total = total
  tally
}
```

# The code

```text
f0 count_words (r0: map<str, int>, r1: int) -> Tally, direct
b0:
       r2 = new_map {}
       r3 = const k0                                      ; 0
       r4 = new_object t14, {r2, r3}                      ; Tally
       r5 = const k0                                      ; 0
       r6 = const k1                                      ; 1
       r7 = le r6, r1
       branch r7, b1, b8
b1:
  s0   signal_check deliver
       r8 = map_start r0
       jump b2
b2:
       r9, r10 = map_next r0, r8, b3, b7
b3:
  s1   signal_check deliver
       r11 = field_get r4, .0
       r12 = map_get r11, r9
       r7 = is_null r12
       branch r7, b4, b5
b4:
       r13 = const k0                                     ; 0
       jump b6
b5:
  s2   r13 = from_nullable r12
       jump b6
b6:
  s3   r14 = int_add r13, r10
  s4   store r4, .0[key r9], r14
  s5   r14 = int_add r5, r10
       r3 = const k0                                      ; 0
       r7 = le r3, r14
  s6   check r7, k3                                       ; "`total` must be from 0 to 50"
       r3 = const k2                                      ; 50
       r7 = le r14, r3
  s7   check r7, k3                                       ; "`total` must be from 0 to 50"
       r5 = copy r14
       jump b2
b7:
       range_next r6, r1, inclusive=true, b1, b8
b8:
  s8   store r4, .1, r5
       return (r4)
```

# The frames

```text
f0 count_words: 20 words
  @0   the caller's frame
  @1   function and site
  @2   result 0: Tally
  @3   r0   map<str, int> lasting
  @4   r1   int
  @5   r2   map<str, int> owned
  @6   r3   int
  @7   r4   Tally owned
  @8   r5   int
  @9   r6   int
  @10  r7   bool
  @11  r8   cursor
  @13  r9   str lasting
  @14  r10  int
  @15  r11  map<str, int> borrows r4
  @16  r12  int?
  @18  r13  int
  @19  r14  int
```

# The sites

```text
f0 count_words
  s0  signal_check      6:3   fails to caller; full r4
  s1  signal_check      7:5   fails to caller; full r4
  s2  from_nullable     8:28  fails to caller; full r4
  s3  int_add           8:27  fails to caller; full r4
  s4  store             8:7   fails to caller; full r4
  s5  int_add           9:7   fails to caller; full r4
  s6  check             9:7   fails to caller; full r4
  s7  check             9:7   fails to caller; full r4
  s8  store             12:3  fails to caller; full r4
```

# One run

```text
goes round once

f0 b0   r2 = new_map {}                               r2 = {}
        r3 = const k0                                 r3 = 0
        r4 = new_object t14, {r2, r3}                 r4 = Tally(words: {}, total: 0)
        r5 = const k0                                 r5 = 0
        r6 = const k1                                 r6 = 1
        r7 = le r6, r1                                r7 = true
        branch r7, b1, b8
f0 b1   signal_check deliver
        r8 = map_start r0                             r8 = [0, 0]
        jump b2
f0 b2   r9, r10 = map_next r0, r8, b3, b7             r8 = [1, 0], r9 = "a", r10 = 5
f0 b3   signal_check deliver
        r11 = field_get r4, .0                        r11 = {}
        r12 = map_get r11, r9                         r12 = null
        r7 = is_null r12                              r7 = true
        branch r7, b4, b5
f0 b4   r13 = const k0                                r13 = 0
        jump b6
f0 b6   r14 = int_add r13, r10                        r14 = 5
        store r4, .0[key r9], r14                     r4 = Tally(words: {"a": 5}, total: 0)
        r14 = int_add r5, r10                         r14 = 5
        r3 = const k0                                 r3 = 0
        r7 = le r3, r14                               r7 = true
        check r7, k3
        r3 = const k2                                 r3 = 50
        r7 = le r14, r3                               r7 = true
        check r7, k3
        r5 = copy r14                                 r5 = 5
        jump b2
f0 b2   r9, r10 = map_next r0, r8, b3, b7             r8 = [2, 0], r9 = "b", r10 = 2
f0 b3   signal_check deliver
        r11 = field_get r4, .0                        r11 = {"a": 5}
        r12 = map_get r11, r9                         r12 = null
        r7 = is_null r12                              r7 = true
        branch r7, b4, b5
f0 b4   r13 = const k0                                r13 = 0
        jump b6
f0 b6   r14 = int_add r13, r10                        r14 = 2
        store r4, .0[key r9], r14                     r4 = Tally(words: {"a": 5, "b": 2}, total: 0)
        r14 = int_add r5, r10                         r14 = 7
        r3 = const k0                                 r3 = 0
        r7 = le r3, r14                               r7 = true
        check r7, k3
        r3 = const k2                                 r3 = 50
        r7 = le r14, r3                               r7 = true
        check r7, k3
        r5 = copy r14                                 r5 = 7
        jump b2
f0 b2   r9, r10 = map_next r0, r8, b3, b7
f0 b7   range_next r6, r1, inclusive=true, b1, b8
f0 b8   store r4, .1, r5                              r4 = Tally(words: {"a": 5, "b": 2}, total: 7)
        return (r4)
```

# In Cranelift

A store can move an object, so the record is a parameter of the loop's blocks.
`map_get` leaves a zero word where it finds nothing, which is what `?? 0` asks
for, so `b4`, `b5` and `s2` are gone. The two checks of the range are one
compare; they have one position and one message.

```text
function f0 count_words(task, frame, entry) -> status
block0(v0: i64, v1: i64, v2: i64):
    v3 = load v1[@3]                        ; r0
    v4 = load v1[@4]                        ; r1
    v5 = call new_map(v0, 0)                ; r2
    v6 = call new_object(v0, t14)           ; r4
    store v5, v6[.0]
    store 0, v6[.1]
    v7 = icmp sle 1, v4
    brif v7, block1(v6, 0, 1), block13(v6, 0)
block1(v8: i64, v9: i64, v10: i64):         ; b1: r4, r5, r6
    v11 = count_down v0[budget]
    brif v11, block2, block3(v8, v9, 0, 0)
block2: cold
    v12 = call slow_check(v0, deliver, s0)
    brif v12, block14(v8), block3(v8, v9, 0, 0)
block3(v13: i64, v14: i64, v15: i64, v16: i64):  ; b2: r4, r5, r8
    v17, v18, v19 = call map_next(v3, v15, v16)  ; r8, and the entry or 0
    brif v19, block4, block12
block4:                                     ; b3
    v20 = count_down v0[budget]
    brif v20, block5, block6
block5: cold
    v21 = call slow_check(v0, deliver, s1)
    brif v21, block14(v13), block6
block6:
    v22 = load v19[key]                     ; r9
    v23 = load v19[value]                   ; r10
    v24 = load v13[.0]                      ; r11
    v25, v26 = call map_get(v24, v22)       ; r12, whose first word is r13; s2
    v27, v28 = sadd_overflow v25, v23       ; r14
    brif v28, block15(v13, overflow at s3), block7
block7:
    v29, v30 = call store(v0, v13, s4, v22, v27)  ; r4
    brif v30, block15(v29, v30 at s4), block8
block8:
    v31, v32 = sadd_overflow v14, v23       ; r14
    brif v32, block15(v29, overflow at s5), block9
block9:
    v33 = icmp ugt v31, 50                  ; s6 and s7
    brif v33, block10, block3(v29, v31, v17, v18)
block10: cold
    call refused(v0, k3, s6)                ; the fault with its message
    jump block14(v29)
block12:                                    ; b7
    v34 = iadd v10, 1                       ; r6
    v35 = icmp slt v10, v4
    brif v35, block1(v13, v14, v34), block13(v13, v14)
block13(v36: i64, v37: i64):                ; b8: r4, r5
    v38, v39 = call store(v0, v36, s8, v37)  ; r4
    brif v39, block15(v38, v39 at s8), block16
block16:
    store v38, v1[@2]
    return 0
block14(v40: i64): cold                     ; the failure is in the channel
    call release(v40)
    return 1
block15(v41: i64, v42: i64): cold
    call fault(v0, v42)
    jump block14(v41)
```
