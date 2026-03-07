# Phase 5 — Type System & Validation

> **Status:** Not started  
> **Priority:** P1 (high value, build after Phase 3)  
> **Depends on:** Phase 3 (req.body parsing ❌ — must be implemented first, POST routes ✅)

Types in Ryo are **not** for compiler type-checking. They're runtime **validation schemas** for HTTP request bodies. Declare a type, attach it to a route, and Ryo auto-validates incoming JSON and returns 400 on failure — zero boilerplate.

---

## 5.1 — `type` Declarations

### What's Missing

No way to define structured data shapes.

### Target Syntax

```ryo
type User {
  name: string
  email: string
  age: number
}

type CreatePost {
  title: string
  body: string
  tags: [string]
  published: bool
}
```

### Implementation

**Token** — add `KwType`, `KwString` (type), `KwNumber` (type), `KwBool` (type) keywords.

> **Note:** `KwString`, `KwNumber`, `KwBool` are type annotation keywords, distinct from `KwTrue`/`KwFalse`. In expression context, they are regular identifiers ("string" is not a keyword outside type declarations).

**AST:**

```rust
// ast.rs
#[derive(Debug, Clone)]
pub struct TypeDecl {
    pub span: Span,
    pub name: String,
    pub fields: Vec<TypeField>,
}

#[derive(Debug, Clone)]
pub struct TypeField {
    pub name: String,
    pub type_expr: TypeExpr,
}

#[derive(Debug, Clone)]
pub enum TypeExpr {
    String,                     // string
    Number,                     // number
    Bool,                       // bool
    Optional(Box<TypeExpr>),    // type?
    Array(Box<TypeExpr>),       // [type]
    Named(String),              // User, Address (reference to another type)
}
```

**Program** — add type declarations to the program AST:

```rust
pub struct Program {
    pub functions: Vec<FnDecl>,
    pub types: Vec<TypeDecl>,     // NEW
    pub server: ServerDecl,
}
```

**Parser** — parse `type Name { field: type_expr, ... }`:

```rust
fn parse_type_decl(&mut self) -> TypeDecl {
    self.expect(KwType);
    let name = self.expect_ident();
    self.expect(LBrace);
    
    let mut fields = Vec::new();
    while !self.check(RBrace) {
        let field_name = self.expect_ident();
        self.expect(Colon);
        let type_expr = self.parse_type_expr();
        fields.push(TypeField { name: field_name, type_expr });
    }
    self.expect(RBrace);
    
    TypeDecl { span, name, fields }
}

fn parse_type_expr(&mut self) -> TypeExpr {
    // Check for array type: [type]
    if self.check(LBracket) {
        self.advance();
        let inner = self.parse_type_expr();
        self.expect(RBracket);
        return TypeExpr::Array(Box::new(inner));
    }
    
    let base = match self.current().kind {
        Ident("string") => TypeExpr::String,
        Ident("number") => TypeExpr::Number,
        Ident("bool") => TypeExpr::Bool,
        Ident(name) => TypeExpr::Named(name),
        _ => panic!("expected type"),
    };
    self.advance();
    
    // Check for optional: type?
    if self.check(Question) {
        self.advance();
        return TypeExpr::Optional(Box::new(base));
    }
    
    base
}
```

### Test File

```ryo
type User {
  name: string
  email: string
  age: number
}

server {
  get "/types" {
    return text("types defined")
  }
}
```

---

## 5.2 — `body: Type` on Routes

Implemented: routes can now declare request body shapes with `body: TypeName`, and the runtime validates incoming data before handler execution.

### Syntax

```ryo
type User {
  name: string
  email: string
}

server {
  post "/users" body: User {
    // `body` is auto-validated and available as a variable
    return json({ created: body.name })
  }
}
```

### Implementation

**AST** — extend `RouteDecl`:

```rust
pub struct RouteDecl {
    pub span: Span,
    pub method: HttpMethod,
    pub path: String,
    pub body_type: Option<String>,  // NEW: "User" — references a TypeDecl
    pub handler: FnExpr,
}
```

**Parser** — after the path string, check for `body: Ident`:

```rust
fn parse_route(&mut self) -> RouteDecl {
    let method = self.parse_http_method();
    let path = self.expect_string();
    
    // Check for body type annotation
    let body_type = if self.check_ident("body") {
        self.advance();
        self.expect(Colon);
        Some(self.expect_ident())
    } else {
        None
    };
    
    let handler = self.parse_route_body();
    RouteDecl { span, method, path, body_type, handler }
}
```

**Runtime** — when executing a route with `body_type`, validate the parsed body against the type before running the handler:

```rust
if let Some(type_name) = &route.body_type {
    let type_decl = find_type(type_name, &program.types)?;
    let body_value = parse_json_value(&raw_body)?;
    validate(&body_value, type_decl)?; // returns Err on mismatch
    exec.env.define("body".to_string(), body_value);
}
```

### Test File

```ryo
type CreateUser {
  name: string
  email: string
}

server {
  post "/users" body: CreateUser {
    return json({ name: body.name, email: body.email }, 201)
  }
}
```

---

## 5.3 — Auto 400 on Validation Failure

### What's Missing

When a request body doesn't match the declared type, Ryo should automatically return a 400 Bad Request with a descriptive error.

### Target Syntax

```ryo
type User {
  name: string
  email: string
  age: number
}

server {
  post "/users" body: User {
    return json(body, 201)
  }
}

// POST /users with { "name": "Ada" }
// → 400: { "error": "validation_failed", "details": [
//     { "field": "email", "message": "required field missing" },
//     { "field": "age", "message": "required field missing" }
//   ]}
//
// POST /users with { "name": "Ada", "email": "ada@test.com", "age": "thirty" }
// → 400: { "error": "validation_failed", "details": [
//     { "field": "age", "message": "expected number, got string" }
//   ]}
```

### Implementation

**Validation engine** — create a `validate` function in a new `runtime/validate.rs`:

```rust
pub struct ValidationError {
    pub field: String,
    pub message: String,
}

pub fn validate(value: &Value, type_decl: &TypeDecl, all_types: &[TypeDecl]) -> Vec<ValidationError> {
    let mut errors = Vec::new();
    
    let map = match value {
        Value::Map(m) => m,
        _ => {
            errors.push(ValidationError {
                field: "(root)".into(),
                message: "expected object".into(),
            });
            return errors;
        }
    };
    
    for field in &type_decl.fields {
        match map.get(&field.name) {
            None => {
                // Check if field is optional
                if !matches!(field.type_expr, TypeExpr::Optional(_)) {
                    errors.push(ValidationError {
                        field: field.name.clone(),
                        message: "required field missing".into(),
                    });
                }
            }
            Some(val) => {
                // Validate type match
                if let Some(err) = validate_type(val, &field.type_expr, all_types) {
                    errors.push(ValidationError {
                        field: field.name.clone(),
                        message: err,
                    });
                }
            }
        }
    }
    
    errors
}

fn validate_type(val: &Value, expected: &TypeExpr, all_types: &[TypeDecl]) -> Option<String> {
    match (val, expected) {
        (_, TypeExpr::Optional(inner)) => {
            if matches!(val, Value::Null) { return None }
            validate_type(val, inner, all_types)
        }
        (Value::Str(_), TypeExpr::String) => None,
        (Value::Number(_), TypeExpr::Number) => None,
        (Value::Bool(_), TypeExpr::Bool) => None,
        (Value::List(items), TypeExpr::Array(inner)) => {
            for (i, item) in items.iter().enumerate() {
                if let Some(err) = validate_type(item, inner, all_types) {
                    return Some(format!("[{}]: {}", i, err));
                }
            }
            None
        }
        (Value::Map(_), TypeExpr::Named(name)) => {
            let decl = all_types.iter().find(|t| t.name == *name)?;
            let errs = validate(val, decl, all_types);
            if errs.is_empty() { None } else {
                Some(errs.iter().map(|e| format!("{}: {}", e.field, e.message)).collect::<Vec<_>>().join(", "))
            }
        }
        (val, expected) => Some(format!("expected {}, got {}", type_name(expected), value_type_name(val))),
    }
}
```

**HTTP Server** — intercept validation errors before running the handler:

```rust
// In execute_route:
if let Some(type_name) = &route.body_type {
    let type_decl = find_type(type_name, &program.types)?;
    let body_val = parse_json_value(&raw_body)?;
    let errors = validate(&body_val, type_decl, &program.types);
    if !errors.is_empty() {
        // Return 400 automatically
        return Ok(Value::Response(Response {
            status: 400,
            body: format_validation_errors(&errors),
            content_type: "application/json".into(),
        }));
    }
    exec.env.define("body".to_string(), body_val);
}
```

### Test File

```ryo
type Item {
  name: string
  price: number
}

server {
  post "/items" body: Item {
    return json(body, 201)
  }
}

// Valid:   POST { "name": "Widget", "price": 9.99 } → 201
// Invalid: POST { "name": "Widget" } → 400 (missing price)
// Invalid: POST { "name": 123, "price": "free" } → 400 (type mismatches)
```

---

## 5.4 — Optional Fields `field: type?`

### What's Missing

All fields are required by default. Need optional fields for partial updates and nullable data.

### Target Syntax

```ryo
type UpdateUser {
  name: string?       // optional — can be null or missing
  email: string?
  bio: string?
}

type UserProfile {
  name: string
  nickname: string?   // can be omitted
  age: number?
}

server {
  patch "/users/:id" body: UpdateUser {
    return json({ updated: id })
  }
}
```

### Implementation

Already handled in the `TypeExpr::Optional` variant and the validation engine (5.3). The `?` after a type makes the field nullable:

- If the field is missing from the JSON → `Value::Null` (no error)
- If the field is present but wrong type → validation error
- If the field is `null` → `Value::Null` (no error)

**Parser** — already described in 5.1 (`parse_type_expr` checks for `?` after base type).

### Test File

```ryo
type Profile {
  name: string
  bio: string?
  age: number?
}

server {
  post "/profile" body: Profile {
    let bio = body.bio ?? "No bio provided"
    return json({ name: body.name, bio: bio })
  }
}

// POST { "name": "Ada" } → 201 { "name": "Ada", "bio": "No bio provided" }
// POST { "name": "Ada", "bio": "Loves math" } → 201 { "name": "Ada", "bio": "Loves math" }
// POST {} → 400 (missing name)
```

---

## 5.5 — Array Types `[string]`

### What's Missing

Can't declare that a field should be an array of a specific type.

### Target Syntax

```ryo
type CreatePost {
  title: string
  tags: [string]         // array of strings
  scores: [number]       // array of numbers
}

type Team {
  name: string
  members: [User]        // array of User type
}
```

### Implementation

Already handled in `TypeExpr::Array` and the validation engine. The parser reads `[type_expr]` and creates `TypeExpr::Array(Box::new(inner))`.

**Validation** — iterate each element and validate against the inner type:

```rust
(Value::List(items), TypeExpr::Array(inner)) => {
    for (i, item) in items.iter().enumerate() {
        if let Some(err) = validate_type(item, inner, all_types) {
            return Some(format!("element [{}]: {}", i, err));
        }
    }
    None
}
```

### Test File

```ryo
type TodoList {
  title: string
  items: [string]
}

server {
  post "/todos" body: TodoList {
    let count = 0
    for item in body.items {
      count = count + 1
    }
    return json({ title: body.title, count: count })
  }
}

// POST { "title": "Groceries", "items": ["milk", "eggs"] } → { "title": "Groceries", "count": 2 }
// POST { "title": "Bad", "items": [1, 2, 3] } → 400 (expected string in array)
```

---

## 5.6 — Nested Types

### What's Missing

Can't compose types from other types.

### Target Syntax

```ryo
type Address {
  street: string
  city: string
  zip: string
}

type User {
  name: string
  email: string
  address: Address        // nested type reference
  shipping: Address?      // optional nested type
}

type Order {
  user: User
  items: [OrderItem]
  total: number
}

type OrderItem {
  name: string
  quantity: number
  price: number
}
```

### Implementation

**Validation** — when a field references another type by name, recursively validate:

```rust
(Value::Map(m), TypeExpr::Named(type_name)) => {
    let referenced = all_types.iter().find(|t| t.name == *type_name)
        .ok_or_else(|| format!("unknown type: {}", type_name))?;
    let sub_errors = validate(&Value::Map(m.clone()), referenced, all_types);
    if sub_errors.is_empty() {
        None
    } else {
        let msgs: Vec<String> = sub_errors.iter()
            .map(|e| format!("{}: {}", e.field, e.message))
            .collect();
        Some(msgs.join("; "))
    }
}
```

**Error messages** — for nested types, include the path:

```json
{
  "error": "validation_failed",
  "details": [
    { "field": "address.zip", "message": "required field missing" },
    { "field": "items[2].price", "message": "expected number, got string" }
  ]
}
```

### Test File

```ryo
type Address {
  city: string
  zip: string
}

type Person {
  name: string
  address: Address
}

server {
  post "/people" body: Person {
    return json({ name: body.name, city: body.address.city })
  }
}

// POST { "name": "Ada", "address": { "city": "London", "zip": "SW1" } }
// → { "name": "Ada", "city": "London" }
//
// POST { "name": "Ada", "address": { "city": "London" } }
// → 400: address.zip required
```

---

## Runtime Type Registry

At program startup, build a registry of all declared types for fast lookup during validation:

```rust
pub struct TypeRegistry {
    types: HashMap<String, TypeDecl>,
}

impl TypeRegistry {
    pub fn from_program(program: &Program) -> Self {
        let mut types = HashMap::new();
        for t in &program.types {
            types.insert(t.name.clone(), t.clone());
        }
        Self { types }
    }
    
    pub fn get(&self, name: &str) -> Option<&TypeDecl> {
        self.types.get(name)
    }
}
```

Store this in the `Executor` so validation has access during route execution.

---

## Implementation Order

```
5.1  type declarations     — AST + parser foundation
5.4  optional fields ?     — part of type_expr parsing
5.5  array types [T]       — part of type_expr parsing
5.2  body: Type on routes  — wire types to routes
5.3  auto 400 validation   — the payoff — automatic validation
5.6  nested types          — recursive validation
```

---

## Checklist Per Feature

1. [ ] Write test `.ryo` file in `tests/`
2. [ ] Add `KwType` token to `token.rs`
3. [ ] Update `lexer.rs` to recognize `type` keyword
4. [ ] Add `TypeDecl`, `TypeField`, `TypeExpr` to `ast.rs`
5. [ ] Add `parse_type_decl` and `parse_type_expr` to `parser.rs`
6. [ ] Extend `RouteDecl` with `body_type`
7. [ ] Create `runtime/validate.rs`
8. [ ] Wire validation into `http_server.rs` / `exec.rs`
9. [ ] Update `spec/grammar/ryo.ebnf`
10. [ ] Add Makefile test target
11. [ ] Run `make dev`
