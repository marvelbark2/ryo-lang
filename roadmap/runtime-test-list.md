# Ryo Runtime Test Checklist (Executor + JIT)

> Based on codebase audit — all items reflect **implemented** features.
> **(JIT)** = needs dedicated JIT-path test. **(E+J)** = needs both executor and JIT coverage.

## 1) Core values & type representation

* number literal evaluates correctly (E+J)
* float literal preserves decimal precision (E+J)
* negative number literal evaluates correctly (E+J)
* string literal evaluates correctly (E+J)
* empty string literal evaluates correctly
* bool true evaluates correctly (E+J)
* bool false evaluates correctly (E+J)
* null literal evaluates correctly (E+J)
* list literal evaluates correctly (E+J)
* empty list evaluates correctly (E+J)
* map literal evaluates correctly (E+J)
* empty map evaluates correctly (E+J)
* nested list inside list evaluates correctly
* nested map inside map evaluates correctly
* list inside map evaluates correctly
* map inside list evaluates correctly
* value stringification is stable for print/debug
* NaN-boxed value round-trips preserve type tag
* struct instance preserves field values
* lambda value preserves captured environment
* response value preserves status + body + content-type
* stream value created from stream block
* resource value preserves handle metadata
* HTML value stores rendered string

---

## 2) Variables & bindings

* let declaration stores value correctly (E+J)
* let with mutable flag allows reassignment
* variable read returns stored value (E+J)
* reassignment updates existing variable (E+J)
* chained reassignments preserve latest value
* reassigning using previous value works (e.g. `x = x + 1`)
* variable shadowing inside nested block works
* outer variable unchanged after inner shadow
* reading undefined variable throws runtime error
* assigning undefined variable throws runtime error
* block-local variables not visible outside block
* function-local variables not visible outside function
* loop variable scoped to loop body (for-in)
* let inside if-branch not visible outside
* variable defined in else-branch not visible outside

---

## 3) Arithmetic (E+J)

* addition: number + number
* subtraction: number - number
* multiplication: number * number
* division: number / number
* modulo: number % number
* operator precedence (* before +)
* parentheses override precedence
* negative number in expression
* unary negate: -x
* division by zero returns Infinity or NaN (defined behavior)
* modulo by zero returns NaN (defined behavior)
* large numeric values remain stable
* decimal arithmetic consistency (0.1 + 0.2)
* string + string concatenation via add
* string + number coercion behavior

---

## 4) Comparisons (E+J)

* equality: number == number (true)
* equality: number == number (false)
* equality: string == string
* equality: bool == bool
* equality: null == null
* inequality: !=
* greater than: >
* less than: <
* greater than or equal: >=
* less than or equal: <=
* cross-type equality behavior (number vs string)
* null equality with non-null returns false
* struct equality behavior

---

## 5) Logical operators & truthiness (E+J)

* logical AND true && true
* logical AND short-circuits on false
* logical OR false || true
* logical OR short-circuits on true
* logical NOT: !true → false
* logical NOT: !false → true
* truthy: non-empty string
* falsy: empty string
* truthy: non-zero number
* falsy: zero
* null is falsy
* list truthiness
* map truthiness
* short-circuit prevents side-effect on skipped branch
* nested logical expressions evaluate correctly

---

## 6) Null coalescing (E+J)

* non-null ?? right returns left
* null ?? right returns right
* chained ?? works left to right
* false ?? right preserves false
* empty string ?? right preserves empty string
* zero ?? right preserves zero
* null ?? null returns null
* expression ?? fallback (function call on left)

---

## 7) Optional chaining

* obj?.field returns field value when obj is non-null
* obj?.field returns null when obj is null
* chained optional access: a?.b?.c
* optional member on non-map/struct returns null
* optional chaining does not throw on null intermediate

---

## 8) Strings

* plain string literal (single and double quotes)
* string concatenation via + operator
* string interpolation: `$"Hello {name}"`
* string interpolation with expression: `$"Sum: {1 + 2}"`
* string interpolation with null produces defined output
* string interpolation with nested interpolation
* escaped quotes inside string work
* unicode strings round-trip correctly
* empty string is falsy

### String methods
* `.len()` returns character count
* `.is_empty()` detects empty string
* `.to_upper()` converts to uppercase
* `.to_lower()` converts to lowercase
* `.trim()` removes whitespace
* `.split(delim)` returns list of parts
* `.contains(substr)` returns bool
* `.starts_with(prefix)` returns bool
* `.ends_with(suffix)` returns bool
* `.index_of(substr)` returns position or null
* `.replace(from, to)` replaces occurrences
* `.slice(start, end?)` extracts substring
* `.to_int()` parses integer
* `.to_float()` parses float
* `.chars()` returns list of characters
* method on non-string throws clear error

---

## 9) Lists / arrays

* list indexing returns correct element
* list index 0 (first element)
* list negative index behavior
* list index out of bounds returns null or error
* nested list indexing: `a[0][1]`
* heterogeneous list works
* list stored in variable and reused
* empty list iteration produces zero iterations
* index assignment: `list[i] = value`

### List methods
* `.len()` returns element count
* `.is_empty()` detects empty list
* `.first()` returns first or null
* `.last()` returns last or null
* `.push(value)` appends item
* `.pop()` returns [rest, last]
* `.contains(value)` returns bool
* `.index_of(value)` returns position or null
* `.reverse()` returns reversed copy
* `.slice(start, end?)` returns sub-list
* `.join(delim)` returns joined string
* `.flat()` flattens one level
* `.set(index, value)` updates element
* `.remove(value)` removes first occurrence

---

## 10) Maps / objects

* map literal with string keys
* map field dot access: `obj.field`
* map field bracket access: `obj["field"]`
* nested dot access: `obj.a.b`
* missing field access returns null
* map containing lists
* map containing maps
* map returned from function preserves shape
* field assignment: `obj.field = value`

### Map methods
* `.len()` returns key count
* `.is_empty()` detects empty map
* `.keys()` returns list of keys
* `.values()` returns list of values
* `.entries()` returns list of [key, value] pairs
* `.has(key)` returns bool
* `.get_key(key)` returns value or null
* `.get_key(key, default)` returns value or default
* `.insert(key, value)` adds/updates entry

---

## 11) Number methods

* `.abs()` returns absolute value
* `.floor()` rounds down
* `.ceil()` rounds up
* `.round()` rounds to nearest
* `.to_str()` converts to string

---

## 12) Control flow: if / else (E+J)

* if true branch executes
* if false branch skips
* else branch executes when condition false
* nested if/else works
* if without else returns null when false
* return inside if exits function
* side effects only in taken branch
* condition using comparison expression
* condition using truthy value
* if/else as statement (not expression)

---

## 13) While loops (E+J)

* while executes until condition false
* while zero iterations (condition starts false)
* while single iteration
* while accumulation (counter pattern)
* variable mutation updates condition correctly
* break exits immediately
* continue skips rest of current iteration
* nested while loops
* return inside while exits enclosing function
* while with complex condition (logical operators)

---

## 14) For-in loops (E+J)

* iterates list in order
* empty list produces zero iterations
* single-element list iterates once
* loop variable bound to current item
* outer variable with same name shadowed/restored correctly
* break exits for-in
* continue skips to next item
* nested for-in loops
* for-in over range() works
* for-in over non-iterable throws clear error
* for-in with index access inside body

---

## 15) Loop (infinite loop) (E+J)

* loop executes until break
* break with no value exits loop
* loop with continue works
* nested loop with break exits inner only
* return inside loop exits function

---

## 16) Match expressions (E+J)

* match on number literal
* match on string literal
* match on bool literal
* match on null literal
* match wildcard `_` catches all
* first matching arm wins
* match as expression returns arm value
* match with no matching arm behavior
* match case-insensitive string (IStr pattern)
* match inside function body
* match inside route handler

---

## 17) Functions (E+J)

* function declaration and call
* function with zero args
* function with single arg
* function with multiple args
* function returns explicit return value
* function without explicit return returns null
* nested function calls
* function calls another function
* arguments scoped locally (no leak)
* local variables inside function do not leak
* function returns number
* function returns string
* function returns bool
* function returns null
* function returns list
* function returns map
* function returns struct instance
* function arity mismatch behavior
* calling undefined function throws error
* function with typed parameters validates types
* recursive function with base case
* recursive accumulation returns correct value
* recursive call stack isolation (locals per frame)
* deep recursion behavior (stack limit or error)

---

## 18) Memo functions (JIT)

* memo function caches result for same args
* memo function returns cached value on repeat call
* memo function with different args computes fresh
* memo function works through JIT fast path
* memo function works through tree-walk fallback

---

## 19) First-class functions / lambdas / closures

* lambda expression: `(x) => x + 1`
* lambda with single param: `x => x * 2`
* lambda with multiple params: `(a, b) => a + b`
* lambda assigned to variable
* lambda passed as argument to function
* lambda return value captured by caller
* lambda invoked multiple times
* lambda captures outer variable (closure)
* closure captures latest value (not snapshot)
* nested closure captures multiple scopes
* closure survives after outer function returns
* lambda inside route handler works
* lambda inside loop captures correct binding
* lambda stored in list or map works
* callback passed to helper function
* callback receives arguments correctly
* callback return value used by caller
* callback inside loop
* JIT falls back to executor for functions calling parameter lambdas
* non-function value called as function throws error

---

## 20) Pipe operator

* `value |> fn` pipes value as first argument
* chained pipes: `x |> f |> g`
* pipe with stream operations (lazy chaining)
* pipe with lambda

---

## 21) Error handling: throw / catch

* throw raises value as error
* catch with arrow catches thrown error: `expr catch => fallback`
* catch with block catches thrown error: `expr catch (e) { body }`
* catch returns fallback when expression succeeds (no trigger)
* catch exposes error value in block handler
* nested catch works
* thrown error from builtin caught
* thrown error from function call caught
* thrown error from route handler caught
* catch inside function
* catch inside route handler
* uncaught throw produces runtime error with clear message
* throw with string value
* throw with map value (structured error)

---

## 22) Defer

* defer block executes at end of enclosing scope
* defer executes even when error thrown
* multiple defers execute in reverse order (LIFO)
* defer inside function
* defer inside route handler

---

## 23) Parallel execution

* parallel block with join values: `parallel { x = expr1, y = expr2 }`
* parallel join stores results in variables
* parallel detach fires and forgets: `parallel { _ = expr }`
* parallel with mixed join + detach
* parallel tasks execute concurrently
* parallel block error in one task behavior

---

## 24) Streams

* `stream { emit 1; emit 2 }` creates stream
* stream with conditional emit
* stream with loop and emit
* infinite stream (guard with take)
* `emit_from` flattens nested stream
* stream is lazy (body not executed until consumed)

### Stream pipeline operations
* `take(stream, n)` limits elements
* `map(stream, fn)` transforms each element
* `filter(stream, fn)` keeps matching elements
* `collect(stream)` materializes to list
* `reduce(stream, init, fn)` folds
* `sum(stream)` totals numeric stream
* `count(stream)` counts elements
* `last(stream)` returns final element
* `each(stream, fn)` executes side effect per element
* `sort(list)` returns sorted copy
* chained pipeline: `stream |> map(fn) |> filter(fn) |> collect`

### Parallel streams
* parallel stream processes concurrently
* parallel stream with limit restricts concurrency
* parallel stream keep_order preserves input order
* parallel stream without keep_order may reorder

---

## 25) Structs

* struct declaration with typed fields
* struct declaration with untyped fields
* struct instantiation: `Point { x: 1, y: 2 }`
* field access: `point.x`
* field mutation: `point.x = 10`
* method declaration with `self` receiver
* method invocation: `instance.method()`
* method with parameters
* method accessing `self` fields
* method mutating `self` fields
* multiple methods on same struct
* struct instance passed to function
* struct returned from function
* struct inside list
* struct inside map
* JSON serialization of struct instance
* missing required field on init throws error
* accessing non-existent field behavior

---

## 26) Interfaces

* interface declaration with method signatures
* struct implements interface
* method compliance check (all methods present)
* missing required method throws error
* default method (mixin) inherited by struct
* override default method
* polymorphic parameter accepts implementing struct
* interface method called on struct instance

---

## 27) Events

* event declaration with typed fields
* event declaration with optional fields
* emit event dispatches to handler
* event handler receives payload
* event handler with guard predicate
* multiple handlers for same event
* pipeline handler: `(e) |> pipeline`
* event field validation on emit
* handler executes concurrently

---

## 28) Scheduler

* `every(n, "s")` triggers periodic execution
* `every(n, "ms"|"m"|"h"|"d")` all units work
* `cron("* * * * *")` triggers on schedule
* scheduled event dispatches correctly
* scheduled task with lazy field evaluation

---

## 29) HTTP routing & server

* server starts and registers routes
* GET route matches exact path
* POST route matches only POST
* PUT, PATCH, DELETE, HEAD, OPTIONS match correctly
* wrong method returns 405 or 404 (defined behavior)
* unmatched path returns 404
* multiple routes resolve correctly
* route execution isolated per request
* route-local variables do not leak across requests
* route calls helper function
* route returns text() response
* route returns json() response
* route returns html {} response
* route returns redirect()
* prebuilt route returns cached response bytes
* prebuilt route skips handler execution

---

## 30) Path parameters

* single `:id` path param extracted
* multiple path params: `/users/:id/posts/:pid`
* path param available as local variable in handler
* path param with URL-encoded value decodes correctly
* non-matching segment count does not match route
* literal route vs param route precedence

---

## 31) Query parameters

* query param declared in route extracted
* missing query param is null
* multiple query params extracted
* URL-encoded query param decodes correctly
* empty value query param behavior
* `req.query` contains full query map
* query param with `??` fallback works
* duplicate query key behavior (last-wins)

---

## 32) Request body parsing

* JSON object body parsed into `req.body`
* JSON array body parsed
* invalid JSON body fallback behavior
* empty body behavior
* form-urlencoded body parsed
* raw string body available
* nested JSON structures parse correctly

---

## 33) Typed routes & validation

* typed route body validates correct input
* missing required field returns 400
* wrong type field returns 400 with details
* optional field missing accepted
* automatic JSON→int coercion
* automatic JSON→number coercion
* automatic JSON→bool coercion
* nested type validation
* validation error shape: `{ error, details }`

---

## 34) Response features

* text() sets content-type text/plain
* json() sets content-type application/json
* html {} sets content-type text/html
* default status 200
* custom status code in response
* headers block sets custom response headers
* cookies block sets response cookies
* cookie with httponly option
* cookie with secure option
* cookie with samesite option
* cookie with maxage option
* cookie with path option
* runtime error in route returns 500

---

## 35) Server state

* state block initializes shared values
* state accessible in route via `state.key`
* state preserved across requests
* state mutation in route (if mutable)

---

## 36) Middleware

* middleware block executes before route
* middleware can short-circuit with response
* middleware chain order preserved
* per-route middleware

---

## 37) Static file serving

* `static "/public"` serves directory
* correct MIME type for known extensions
* 404 for missing file
* directory traversal protection

---

## 38) WebSocket routes

* ws route declaration
* on open handler fires on connection
* on message handler receives data
* on text handler receives text frame
* on json handler receives parsed JSON
* on binary handler receives binary
* on close handler fires on disconnect
* on error handler fires on error
* on ping/pong handlers work
* ws config block applied
* upgrade handler
* cleanup handler
* room size tracking

---

## 39) HTML rendering

* `html { <div>text</div> }` renders basic HTML
* nested HTML elements render correctly
* text node inside element
* `${expr}` interpolation renders value
* interpolation auto-escapes HTML special chars
* `raw()` bypasses escaping
* dynamic attribute: `<div class={expr}>`
* static attribute: `<div class="val">`
* boolean attribute rendering
* if/else inside html block
* for-in loop inside html block
* empty loop renders nothing
* component call renders returned HTML
* component with parameters
* component with children
* children not double-escaped
* deferred component: `<@Component />`
* streamed for: `@for var in stream { nodes }`
* multiple sibling nodes render in order

---

## 40) Module system

* `import { fn1 } from "path/file"` works
* `import mod from "std/math"` binds module
* multiple named imports
* relative path resolution
* `.ryo` auto-extension
* missing file throws clear error
* missing symbol throws clear error
* imported function callable from route
* imported struct usable in route
* module namespace: `math.sqrt()`

---

## 41) File I/O

* `open(path, "r")` opens for reading
* `open(path, "w")` opens for writing
* `open(path, "a")` opens for appending
* `read_all()` reads entire file
* `read_line()` reads single line
* `write(data)` writes to file
* `close()` closes file handle
* `read_all_path(path)` one-shot read
* `write_all(path, data)` one-shot write
* `exists(path)` returns bool
* `remove(path)` deletes file
* `copy(from, to)` copies file
* `rename(old, new)` renames file
* `mkdir(path)` creates directory
* `list(path)` returns file list
* `stat(path)` returns metadata
* file operation on missing path throws clear error

---

## 42) TCP sockets

* `connect(host, port)` returns socket resource
* `write(socket, data)` sends data
* `read(socket)` receives data
* `close(socket)` disconnects
* connect to invalid host throws error

---

## 43) Time / datetime

* `current_now()` returns local datetime
* `current_now_utc()` returns UTC datetime
* `parse(str, format)` parses date string
* `format(dt, format)` formats datetime
* `to_iso(dt)` returns ISO8601 string
* `from_epoch(millis)` constructs datetime
* `unix(dt)` returns epoch seconds
* `unix_milli(dt)` returns epoch milliseconds
* `diff_in_ns(a, b)` returns nanosecond difference
* datetime map has year/month/day/hour/minute/second fields

---

## 44) Math builtins

* `sin`, `cos`, `tan` trigonometric functions
* `asin`, `acos`, `atan` inverse trig
* `log`, `log10`, `log2` logarithms
* `sqrt` square root
* `exp` exponential
* `pow(base, exp)` power
* `atan2(y, x)` two-arg arctangent
* `random()` returns 0..1 float
* `is_nan(x)` detects NaN
* `is_finite(x)` detects finite

---

## 45) Database / ORM

### SQLite
* `init_db("sqlite", path)` opens connection
* `init_db("sqlite", ":memory:")` in-memory DB
* model `find(id)` fetches by PK
* model `all()` fetches all rows
* model `exists?(id)` checks existence
* model `delete(id)` removes row
* instance `save()` inserts or updates
* instance `save_many(list)` batch insert
* instance `reload()` refreshes from DB
* instance `delete()` removes self

### Query builder
* `.query().where(field, op, val)` filters
* `.order(field, "asc"|"desc")` sorts
* `.limit(n)` caps results
* `.offset(n)` paginates
* `.fetch()` returns list
* `.first()` returns single row
* `.count()` returns row count
* `.exists()` returns bool
* `.update(fields)` bulk update
* `.delete()` bulk delete
* `.with(relation)` eager loads
* `.cursor()` returns streaming cursor

### PostgreSQL
* `init_db("postgres", url)` opens connection
* connection pooling with max_connections
* basic CRUD operations

### Schema directives
* primary_key with auto_increment
* unique constraint
* foreign_key relation
* default value

### Relations
* has_many eager loading
* belongs_to eager loading
* has_one eager loading

---

## 46) Builtins: core

* `clock()` returns numeric timestamp
* `print(value)` outputs to stdout
* `print(multiple, args)` joins output
* `dprint(value)` debug-formats value
* `text(str)` returns text/plain response
* `text(str, status)` with custom status
* `json(value)` returns JSON response
* `json(value, status)` with custom status
* `redirect(url)` returns 302 response
* `to_number("42")` returns 42
* `to_number("invalid")` returns null or error
* `range(5)` returns [0,1,2,3,4]
* `range(2, 5)` returns [2,3,4]
* `range(0, 10, 2)` returns [0,2,4,6,8]
* `raw(html_string)` marks as trusted HTML
* `gc()` triggers garbage collection
* `gc_count()` returns container count
* `memory_usage()` returns memory stats
* `sleep(ms)` pauses execution (async)

---

## 47) JIT-specific tests

### Compilation gate
* `can_jit_block` accepts supported function body
* `can_jit_block` rejects unsupported features (streams, lambdas, etc.)
* function calling parameter lambda falls back to executor
* JIT cache compiles multiple routes
* JIT cache skips unsupported routes gracefully

### JIT arithmetic (mirrors executor)
* JIT add matches executor result
* JIT sub matches executor result
* JIT mul matches executor result
* JIT div matches executor result
* JIT mod matches executor result

### JIT comparisons (mirrors executor)
* JIT == matches executor
* JIT != matches executor
* JIT < matches executor
* JIT > matches executor
* JIT <= matches executor
* JIT >= matches executor

### JIT logical ops
* JIT && works
* JIT || works
* JIT ! works

### JIT values
* JIT returns number correctly
* JIT returns string correctly
* JIT returns bool correctly
* JIT returns null correctly
* JIT returns float correctly
* JIT returns empty string correctly

### JIT control flow
* JIT if/else true branch
* JIT if/else false branch
* JIT if without else
* JIT while loop accumulation
* JIT for-in loop
* JIT conditional with variables

### JIT data structures
* JIT list literal
* JIT list index access
* JIT map literal
* JIT map member access
* JIT nested map
* JIT empty list

### JIT functions
* JIT calls builtin text()
* JIT calls builtin json()
* JIT calls user-defined function
* JIT user function result matches executor
* JIT inlined small function (≤5 stmts)
* JIT memo function caches correctly
* JIT fibonacci recursive

### JIT strings
* JIT string literal
* JIT string concat via add
* JIT interpolated string
* JIT interpolated number in string
* JIT string matches executor result

### JIT coalescing
* JIT null coalescing non-null
* JIT null coalescing null
* JIT coalescing matches executor

### JIT complex scenarios
* JIT complex nested expression
* JIT route with multiple statements
* JIT unsupported feature returns None (graceful fallback)

---

## 48) Executor ↔ JIT parity

* every JIT-compiled expression produces identical result to executor
* JIT-compiled route handler produces identical HTTP response to executor
* JIT fallback to executor is seamless for unsupported features
* function compiled by JIT callable from executor context
* executor function callable from JIT context (via trampoline)

---

## 49) Compiler optimizations (verify semantics preserved)

* constant folding: `2 + 3` → `5` at compile time
* strength reduction: `x * 0` → `0`, `x * 1` → `x`
* constant propagation through let bindings
* dead branch elimination: `if false { ... }` removed
* dead code after return eliminated
* unary folding: `!true` → `false` at compile time
* optimized code produces same result as unoptimized

---

## 50) Garbage collection

* GC cycle reclaims unreachable heap objects
* GC does not reclaim live objects
* gc_count() decreases after collection
* memory_usage() reflects allocations

---

## 51) Index & field assignment (E+J)

* `list[i] = value` updates element in place
* `list[i] = value` with out-of-bounds behavior
* `obj.field = value` updates map field
* `obj.field = value` updates struct field
* nested assignment: `obj.list[0] = value`
* chained field assignment: `a.b.c = value`

---

## 52) Interpolated strings (E+J)

* basic interpolation: `$"hello {name}"`
* interpolation with arithmetic: `$"sum: {a + b}"`
* interpolation with function call: `$"result: {compute()}"`
* interpolation with null
* interpolation with map field access
* multiple interpolations in one string

---

## 53) Prebuilt routes (server + JIT)

* route marked `prebuilt` evaluated once at startup
* prebuilt response cached as raw bytes
* prebuilt route skips handler on every request
* prebuilt route returns correct content-type
* prebuilt route returns correct status code
* non-prebuilt route not cached
* prebuilt with json() body
* prebuilt with text() body

---

## 54) Multi-core reactor (server)

* server spawns N worker threads
* round-robin distributes connections
* all workers serve requests correctly
* workers share state via Arc
* JIT cache shared across workers

---

## 55) Error quality & developer experience

* runtime error includes clear human-readable message
* undefined variable error names the variable
* arity mismatch error states expected vs got
* type mismatch error names the types involved
* invalid operation error describes what went wrong
* missing field error names the field and struct
* import error names the missing file/symbol
* HTTP 500 error output is safe (no stack trace leak to client)
* validation error includes field path and expected type
* catch error value is inspectable (message, code)
* division by zero does not crash (returns defined value)
* stack overflow on deep recursion produces clear error
* calling non-function value produces clear error
* index out of bounds produces clear error or null

---

## 56) Edge cases & regression guards

* empty function body returns null
* empty route handler returns default response
* deeply nested expression evaluates correctly
* very long string handled without truncation
* very large list handled without crash
* concurrent requests don't corrupt shared state
* rapid sequential requests handled correctly
