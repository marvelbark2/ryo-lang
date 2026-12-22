A call that throws, and a `catch` with arms.

- `T.parse` gives null for a text that does not read; the `throw` is the
  caller's own code. So is `require`: a test, a new error and a `throw`.
- The object of an error takes the count of the text that it holds, so the
  text, which is borrowed, is retained first. The compiler of `share` can put
  that on the way that fails.
- The `catch` is the handler `h0`. No instruction enters it: the site of the
  call names it. It takes faults too, since an arm asks for them (§9.4(3)); a
  signal passes it by.
- Each arm is a test, and the first that holds is taken: `failure_kind` tells an error from a fault,
  `is_type` one error from another. The error is borrowed from the failure,
  which stays in `r2` until an arm has matched.
- If no arm matches, `rethrow` goes on with the same failure and the position
  where it began (§9.4(2)).

# Source

```ryo
error Unreadable(text: str) -> 400
error TooMany(limit: int) -> 422

fn share(text: str) -> int {
  let n = int.parse(text) catch _ => throw Unreadable(text: text)
  require n <= 1000 else TooMany(limit: 1000)
  1000 % n
}

fn parse_or_zero(text: str) -> int {
  share(text) catch {
    Unreadable => 0
    Fault => -1
  }
}
```

# The code

```text
f0 share (r0: str) -> int, direct
b0:
       r1 = parse r0
       r2 = is_null r1
       branch r2, b1, b2
b1:
       r3 = retain r0
       r4 = new_object t13, {r3}                          ; Unreadable
  s0   throw r4
b2:
  s1   r5 = from_nullable r1
       r6 = const k0                                      ; 1000
       r2 = le r5, r6
       branch r2, b4, b3
b3:
       r7 = new_object t14, {r6}                          ; TooMany
  s2   throw r7
b4:
  s3   r8 = int_rem r6, r5
       return (r8)

f1 parse_or_zero (r0: str) -> int, direct
b0:
  s0   r1 = call f0, (r0)                                 ; share
       return (r1)
b1:  entry of h0
       r3 = failure_kind r2
       switch r3, [b5, b2, b4], b5
b2:
  s1   r4 = failure_error r2
       r5 = is_type r4, t13                               ; Unreadable
       branch r5, b3, b5
b3:
       release r2
       r1 = const k1                                      ; 0
       return (r1)
b4:
       release r2
       r1 = const k2                                      ; -1
       return (r1)
b5:
  s2   rethrow r2
```

# The frames

```text
f0 share: 13 words
  @0   the caller's frame
  @1   function and site
  @2   result 0: int
  @3   r0   str lasting
  @4   r1   int?
  @6   r2   bool
  @7   r3   str owned
  @8   r4   Unreadable owned
  @9   r5   int
  @10  r6   int
  @11  r7   TooMany owned
  @12  r8   int

f1 parse_or_zero: 9 words
  @0   the caller's frame
  @1   function and site
  @2   result 0: int
  @3   r0   str lasting
  @4   r1   int
  @5   r2   failure owned
  @6   r3   int
  @7   r4   Error borrows r2
  @8   r5   bool
```

# The sites

```text
f0 share
  s0  throw             5:38  fails to caller; full nothing
  s1  from_nullable     5:11  fails to caller; full nothing
  s2  throw             6:3   fails to caller; full nothing
  s3  int_rem           7:3   fails to caller; full nothing

f1 parse_or_zero
  h0 catches errors and faults at b1, failure in r2, then caller; keeps nothing
  s0  call              11:3  fails to h0; full nothing
  s1  failure_error     11:3  fails to caller; full r2
  s2  rethrow           11:3  fails to caller; full nothing
```

# One run

```text
takes the arm of the error

f1 b0   r1 = call f0, (r0)
f0 b0   r1 = parse r0                                 r1 = null
        r2 = is_null r1                               r2 = true
        branch r2, b1, b2
f0 b1   r3 = retain r0                                r3 = "seven"
        r4 = new_object t13, {r3}                     r4 = Unreadable(text: "seven")
        throw r4                                      share fails, to h0, r2 = Unreadable(text: "seven")
f1 b1   r3 = failure_kind r2                          r3 = 1
        switch r3, [b5, b2, b4], b5
f1 b2   r4 = failure_error r2                         r4 = Unreadable(text: "seven")
        r5 = is_type r4, t13                          r5 = true
        branch r5, b3, b5
f1 b3   release r2
        r1 = const k1                                 r1 = 0
        return (r1)
```

# In Cranelift

This is the page that writes out a direct call. The caller asks for the frame
of the callee, which fails with `stack_overflow` if the task is too deep, puts
the arguments in it, and calls. Then it takes the result and gives the frame
back; or `unwound` gives it back and adds this call to what the log will say of
the failure.

`pending_kind` reads the class of the failure in the channel, so a signal
leaves without having been taken from there. The test of the handler's kind and
the `switch` of `b1` are one.

```text
function f0 share(task, frame, entry) -> status
block0(v0: i64, v1: i64, v2: i64):
    v3 = load v1[@3]                        ; r0
    v4, v5 = call parse_int(v3)             ; r1
    brif v5, block2, block1
block1:                                     ; b1
    call retain(v3)                         ; r3
    v6 = call new_object(v0, t13)           ; r4
    store v3, v6[.0]
    call throw(v0, v6, s0)
    return 1
block2:                                     ; b2; s1
    v7 = icmp sle v4, 1000
    brif v7, block4, block3
block3:                                     ; b3
    v8 = call new_object(v0, t14)           ; r7
    store 1000, v8[.0]
    call throw(v0, v8, s2)
    return 1
block4:                                     ; b4
    brif v4, block5, block6
block5:
    v9 = srem 1000, v4                      ; r8
    store v9, v1[@2]
    return 0
block6: cold
    call fault(v0, division_by_zero at s3)
    return 1

function f1 parse_or_zero(task, frame, entry) -> status
block0(v0: i64, v1: i64, v2: i64):
    v3 = load v1[@3]                        ; r0
    v4 = call enter(v0, v1, f0)             ; its frame, or 0
    brif v4, block1, block4
block1:
    store v3, v4[@3]
    v5 = call f0(v0, v4, 0)
    brif v5, block3, block2
block2:
    v6 = load v4[@2]                        ; r1
    call leave(v0, v4)
    store v6, v1[@2]
    return 0
block3: cold
    call unwound(v0, v4, s0)
    jump block5
block4: cold
    call fault(v0, stack_overflow at s0)
    jump block5
block5: cold                                ; h0, b1
    v7 = call pending_kind(v0)              ; r3
    br_table v7, block10, [block10, block6, block8]
block6: cold                                ; b2; s1
    v8 = call take_failure(v0)              ; r2
    v9 = load v8[error]                     ; r4
    v10 = load v9[descriptor]
    v11 = icmp eq v10, t13
    brif v11, block7, block9
block7: cold                                ; b3
    call release(v8)
    store 0, v1[@2]
    return 0
block8: cold                                ; b4
    v12 = call take_failure(v0)             ; r2
    call release(v12)
    store -1, v1[@2]
    return 0
block9: cold                                ; b5
    call rethrow(v0, v8, s2)
    return 1
block10: cold                               ; a signal passes
    return 1
```
