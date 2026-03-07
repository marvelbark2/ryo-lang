# Runtime and Performance Architecture

**Ryo — VM Design, Memory Model, Concurrency, I/O, and Compilation Strategy**

---

## 1. Execution Model Evolution

Ryo's execution model evolves in stages across the version roadmap. Each stage improves performance while preserving the language semantics.

```
v0.1–0.2   Tree-Walking Interpreter
    │       AST nodes evaluated directly
    │       Simple, correct, slow

v0.3–0.4   Bytecode Compiler + Stack VM
    │       AST compiled to linear bytecode
    │       Stack-based virtual machine
    │       ~3–5× faster than tree-walker

v0.5–0.7   Optimizing Bytecode VM
    │       Register allocation, constant folding
    │       Inline caches for method dispatch
    │       ~2–3× faster than basic stack VM

v0.8–1.0   Production VM + Optional JIT
            Background JIT for hot functions (Cranelift)
            AOT compilation for builds
            Full performance target achieved
```

---

## 2. Tree-Walking Interpreter (Current: v0.1–0.2)

### Design

The current interpreter walks the AST produced by the parser. Every `Expr` node is evaluated by a Rust `match` on the AST node type. Variables are resolved via a slot-indexed environment (`Vec<Value>`) — not a HashMap — for O(1) access.

### Strengths
- Simple to implement and debug
- Correct by construction — no register allocation complexity
- Easy to add new constructs

### Limitations
- Cache-unfriendly — pointer chasing through AST nodes
- Allocates heavily per evaluation
- No optimization passes

### Retention Plan
The tree-walker will remain as the **debug/development backend** even after the bytecode VM is primary. When `--debug` is passed, the tree-walker runs and provides richer error messages. Production runs use the bytecode VM.

---

## 3. Bytecode Compiler and Stack VM (v0.3–0.4)

### Bytecode Design

Ryo bytecode is a flat sequence of fixed-width instructions designed for a stack-based virtual machine.

```
Instruction format: [Opcode(u8) | Operands(up to 3 bytes)]
```

#### Core Opcodes

| Category    | Opcodes                                                  |
| ----------- | -------------------------------------------------------- |
| Load/Store  | `LOAD_CONST`, `LOAD_LOCAL`, `STORE_LOCAL`, `LOAD_GLOBAL` |
| Arithmetic  | `ADD`, `SUB`, `MUL`, `DIV`, `MOD`, `NEG`                 |
| Comparison  | `EQ`, `NEQ`, `LT`, `GT`, `LTE`, `GTE`                    |
| Logical     | `AND`, `OR`, `NOT`                                       |
| Control     | `JUMP`, `JUMP_IF_FALSE`, `JUMP_IF_TRUE`, `RETURN`        |
| Functions   | `CALL`, `CALL_NATIVE`, `CLOSURE`, `TAIL_CALL`            |
| Collections | `MAKE_ARRAY`, `MAKE_OBJECT`, `INDEX_GET`, `INDEX_SET`    |
| String      | `CONCAT`, `INTERPOLATE(n)`                               |
| Error       | `THROW`, `TRY_BEGIN`, `TRY_END`, `CATCH`                 |
| Null        | `NULL_COALESCE`, `OPTIONAL_CHAIN`                        |
| HTTP        | `MAKE_RESPONSE`, `RENDER_HTML`                           |

### VM Architecture

```
┌─────────────────────────────────────────────┐
│                   Ryo VM                    │
│                                             │
│  ┌──────────┐  ┌──────────┐  ┌──────────┐  │
│  │  Program │  │  Stack   │  │ Globals  │  │
│  │  Counter │  │  (Vec)   │  │  (Vec)   │  │
│  └──────────┘  └──────────┘  └──────────┘  │
│                                             │
│  ┌──────────────────────────────────────┐  │
│  │         Call Frame Stack             │  │
│  │  [ Frame { locals, base_ptr, ... } ] │  │
│  └──────────────────────────────────────┘  │
│                                             │
│  ┌──────────────────────────────────────┐  │
│  │         Constant Pool                │  │
│  │  [ string literals, numbers, ... ]   │  │
│  └──────────────────────────────────────┘  │
└─────────────────────────────────────────────┘
```

### Call Frame

Each function call creates a `CallFrame`:
- `locals: Vec<Value>` — local variable slots (pre-allocated by resolver)
- `base_ptr: usize` — stack base pointer
- `ip: usize` — instruction pointer saved for return
- `chunk: Arc<Bytecode>` — the compiled function body

### Compilation Pipeline

```
Source (.ryo)
    │
    ▼ Lexer
Tokens
    │
    ▼ Parser
AST + Spans
    │
    ▼ Resolver       (variable slot assignment, scope analysis)
Resolved AST
    │
    ▼ Bytecode Compiler
Bytecode Chunks     (one chunk per function/closure)
    │
    ▼ VM
Values / Side Effects
```

---

## 4. Memory Management

### 4.1 Value Representation

Ryo values use a tagged union strategy optimized for common web workloads:

```rust
// Compact representation — fits in 16 bytes (NaN-boxing alternative)
enum Value {
    Null,
    Bool(bool),
    Int(i64),           // for integer paths (loop counters, indices)
    Float(f64),         // for general numbers
    Str(Arc<String>),   // reference-counted, immutable
    Array(Gc<Vec<Value>>),
    Object(Gc<HashMap<String, Value>>),
    Fn(Arc<Function>),
    Closure(Arc<Closure>),
    Html(Arc<HtmlNode>),
    Response(Arc<Response>),
    // ... etc
}
```

### 4.2 Garbage Collection Strategy

**Phase 0.1–0.3:** Reference counting via `Arc<T>` for heap values. Simple, predictable, no stop-the-world pauses. Weakness: cycles.

**Phase 0.4–0.5:** Add a tracing backup collector for cycle detection. The tracing GC runs periodically as a background thread. Combined approach: RC for common cases + tracing for cycles.

**Phase 0.6+:** Request-scoped arenas for HTTP handlers. Each HTTP request gets an isolated arena allocator:
- All allocations for a request come from the arena
- On request completion, the entire arena is dropped at once
- No per-object RC overhead during request handling
- Near-zero GC pressure for the common web workload

```
Per-Request Lifecycle:
  Request arrives
    │
    ▼
  Arena created (e.g. 2MB block)
    │
    ▼
  Handler runs (all values allocated in arena)
    │
    ▼
  Response sent
    │
    ▼
  Arena dropped (entire block freed in one dealloc)
```

### 4.3 String Interning

All string literals in bytecode are interned — stored once and shared. Runtime-constructed strings (from interpolation/concatenation) are not interned unless they go into an object key.

### 4.4 Memory Budget Per Request

Target (v0.8):
- Arena initial block: 512KB
- Max arena size: 8MB (configurable)
- Exceeding the budget: request fails with `503 Out of memory`
- Shared server state: separate heap, GC-managed

---

## 5. Concurrency Model

### 5.1 Design Philosophy

> **Ryo programs are sequential. The runtime is concurrent.**

A developer writes `get "/users" { ... }` and thinks about one request at a time. The runtime multiplexes thousands of concurrent requests using async I/O without exposing threads to user code.

### 5.2 Async Runtime (Tokio-based)

```
                    ┌──────────────────────────┐
                    │     Tokio Runtime         │
                    │                           │
  HTTP connection   │  ┌──────┐  ┌──────┐      │
  ──────────────►  │  │Task 1│  │Task 2│ ...  │
                    │  └──────┘  └──────┘      │
                    │                           │
                    │  Each task runs one        │
                    │  Ryo handler to completion │
                    │  (no user-visible threads) │
                    └──────────────────────────┘
```

Each incoming HTTP request is dispatched as a Tokio task. The Ryo VM runs synchronously within each task — no user-visible async/await for basic handlers.

### 5.3 User-Level Async (v0.4+)

For I/O-bound operations (outbound HTTP, DB queries, file reads), Ryo exposes `async fn` and `await`:

```ryo
async fn fetch_user(id) {
  let user = await http.get($"https://api.example.com/users/{id}")
  return user.json()
}
```

The `await` points are the only places where control transfers to the Tokio scheduler. Between `await` points, code runs synchronously.

### 5.4 `spawn` for Background Tasks (v0.5+)

```ryo
spawn {
  let report = generate_report(data)
  email.send(admin_email, report)
}
```

`spawn` creates a detached Tokio task. The caller continues immediately. The spawned task runs in the background. There is no way to await a spawned task from the handler (use channels or events for communication).

### 5.5 `channel` for Structured Concurrency (v0.5+)

```ryo
let ch = channel()

spawn {
  let result = slow_computation()
  ch.send(result)
}

let result = await ch.recv()
```

Channels are typed, bounded by default (capacity: 16), and non-blocking on the send side (drops if full, returns a boolean). Unbounded channels are available but require explicit opt-in.

### 5.6 Shared Mutable State Rules

| State Location              | Mutability           | Notes                                                  |
| --------------------------- | -------------------- | ------------------------------------------------------ |
| `server { state { } }`      | Immutable after init | Initialized once before server starts; no locks needed |
| Local variables in handlers | Mutable              | Isolated per request; no sharing                       |
| `spawn` closures            | Capture by value     | No shared mutable state between tasks                  |
| `channel` payloads          | Values (no refs)     | Values cloned on send                                  |

> **No shared mutable state without explicit synchronization. Ever.**

---

## 6. I/O Model

### 6.1 Async I/O Via Tokio

All I/O in Ryo is non-blocking by default:
- HTTP connections use hyper + Tokio
- File I/O uses `tokio::fs`
- SQLite uses `rusqlite` in a blocking thread pool (`tokio::task::spawn_blocking`)
- PostgreSQL uses `sqlx` (native async)

### 6.2 Blocking I/O Policy

Truly blocking operations (SQLite, legacy I/O) are offloaded to a dedicated thread pool so they don't block the async event loop:

```
Async runtime (Tokio workers)
        │
        │ spawn_blocking()
        ▼
Blocking thread pool
  └─ SQLite query
  └─ File read (sync)
  └─ CPU-heavy computation
```

### 6.3 Connection Pooling (v0.4+)

Database connections are expensive. Ryo manages connection pools per data source:

```ryo
server {
  state {
    db = postgres.pool("postgresql://...", { max: 20, min: 2, timeout: 30s })
  }
}
```

Connections are checked out per request and returned to the pool automatically at handler completion.

---

## 7. HTTP and Networking Performance

### 7.1 HTTP Server Architecture

```
Internet
    │
    ▼
Tokio TCP listener
    │
    ▼
hyper HTTP/1.1 + HTTP/2 parser
    │
    ▼
Ryo router (radix trie, O(log n) routing)
    │
    ▼
Middleware chain
    │
    ▼
Route handler (Ryo VM task)
    │
    ▼
Response serializer
    │
    ▼
hyper response writer
```

### 7.2 Router Implementation

The route matcher uses a radix trie for O(log n) routing regardless of route count:

```
Routes:
  GET /users
  GET /users/{id}
  POST /users
  GET /users/{id}/posts

Radix trie:
  /users
  ├── [GET]    → handler
  ├── [POST]   → handler
  └── /{id}
      ├── [GET]  → handler
      └── /posts
          └── [GET] → handler
```

Parameter extraction happens during traversal — no regex matching on every request.

### 7.3 Response Buffering Strategy

| Response Type        | Strategy                                     |
| -------------------- | -------------------------------------------- |
| JSON (small, < 64KB) | In-memory buffer, single write               |
| HTML (SSR)           | Buffered render then flush                   |
| File response        | Zero-copy `sendfile` syscall                 |
| Stream response      | Chunked transfer encoding, incremental write |
| Deferred components  | HTTP body frames, streamed progressively     |

### 7.4 Performance Targets by Version

| Version        | JSON Route  | HTML SSR | DB Read | Cold Start | Idle Memory |
| -------------- | ----------- | -------- | ------- | ---------- | ----------- |
| v0.1 (current) | ~1K req/s   | ~500/s   | ~200/s  | ~800ms     | ~50MB       |
| v0.3           | ~3K req/s   | ~1.5K/s  | ~500/s  | ~600ms     | ~40MB       |
| v0.4           | ~10K req/s  | ~5K/s    | ~2K/s   | ~400ms     | ~30MB       |
| v0.5           | ~50K req/s  | ~20K/s   | ~8K/s   | ~100ms     | ~20MB       |
| v0.8           | ~80K req/s  | ~30K/s   | ~15K/s  | ~50ms      | ~15MB       |
| v1.0           | ~100K req/s | ~40K/s   | ~20K/s  | ~30ms      | ~12MB       |

*All measurements: single core, local loopback, no TLS, M2 MacBook Pro.*

---

## 8. Compilation Strategy

### 8.1 Interpreter → Bytecode → JIT/AOT

The compilation strategy follows a progressive path:

**Phase 1 (v0.1–0.2): Tree-walking interpreter**
- Source → Tokens → AST → Direct evaluation
- No compilation artifacts
- Used for development and debugging forever

**Phase 2 (v0.3–0.4): Bytecode compilation**
- Source → Tokens → AST → Bytecode → Stack VM
- Bytecode cached to `.ryo-build/` directory
- Cache invalidated on file change (content hash)
- `ryo run` uses cached bytecode if available

**Phase 3 (v0.5–0.7): Optimizing VM**
- Bytecode optimizer pass (constant folding, dead code elimination)
- Inline caches for method dispatch
- Specialization for common numeric paths (int vs float)

**Phase 4 (v0.8–1.0): AOT compilation + optional JIT**
- `ryo build` triggers AOT compilation to native binary
- JIT for hot loops in server context (using Cranelift)
- 2× additional speedup for CPU-bound code

### 8.2 AOT Binary Structure

`ryo build --target linux-x64` produces:
```
ryo-app (elf binary)
├── Embedded bytecode (all .ryo files, compiled)
├── Embedded std library (bytecode)
├── Embedded assets (static files, if any)
└── Linked Ryo runtime (Rust static library)
    ├── Tokio event loop
    ├── hyper HTTP stack
    ├── SQLite (optional, --features sqlite)
    └── Postgres driver (optional, --features postgres)
```

The resulting binary is self-contained. No Ryo installation required on the target machine.

### 8.3 Benchmarking Strategy

Every performance claim must be reproducible:

```bash
# Run the official benchmark suite
ryo bench --suite http    # HTTP routing benchmarks
ryo bench --suite vm      # VM microbenchmarks
ryo bench --suite db      # Database access patterns
ryo bench --suite html    # HTML rendering speed
```

Benchmarks are committed to the repository and run in CI on every PR. Any regression > 5% blocks merge.

Comparison benchmarks maintained against:
- Node.js (Express, Fastify)
- Python (Flask, FastAPI)
- Go (net/http)
- PHP (FrankenPHP)

---

## 9. Security Architecture

### 9.1 Memory Safety

Ryo runtime is written in Rust — memory safety guaranteed by the type system. User code runs in the Ryo VM which is also Rust — no buffer overflows, no use-after-free from user code.

### 9.2 Request Isolation

Each HTTP request handler runs in an isolated arena scope. A handler cannot access:
- Memory from another request's arena
- File descriptors owned by other requests
- Another handler's local variables

### 9.3 Output Safety

- All `${expr}` in `html { }` blocks are HTML-escaped by default
- `raw(value)` bypasses escaping — must be explicit
- JSON serialization is always safe (no eval, no prototype pollution)
- SQL parameters are always parameterized — no string interpolation into queries

### 9.4 Resource Limits

Configurable per-server limits:
```ryo
server {
  limits {
    request_timeout: 30s
    max_body_size: 10mb
    max_response_size: 50mb
    max_concurrent: 1000
    arena_size: 8mb
  }
}
```
