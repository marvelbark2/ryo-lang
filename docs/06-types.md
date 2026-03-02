# Types & Validation

Ryo has optional type declarations that serve one primary purpose: **automatic request body validation**.

---

## Declaring Types

```ryo
type User {
  name: string
  email: string
  age: number?          // ? = optional (can be null)
  admin: bool
  tags: [string]        // array of strings
}
```

### Base Types

| Type | Values |
|---|---|
| `string` | `"hello"`, `""` |
| `number` | `42`, `3.14` |
| `bool` | `true`, `false` |

### Modifiers

| Syntax | Meaning |
|---|---|
| `field: string` | Required — must be present and non-null |
| `field: string?` | Optional — can be null or missing |
| `field: [string]` | Array of strings |
| `field: [number]` | Array of numbers |
| `field: Address` | Nested type reference |

---

## Auto-Validation on Routes

Attach a type to a route's body with `body: TypeName`:

```ryo
type CreateUser {
  name: string
  email: string
  age: number?
}

server {
  post "/users" body: CreateUser {
    // body is guaranteed to match CreateUser here
    // if it doesn't match, Ryo auto-responds with 400
    let saved = db.insert("users", body)
    return json(saved, 201)
  }
}
```

### What Happens On Mismatch

If the client sends:

```json
{ "name": "Ada" }
```

Ryo automatically responds with:

```json
{
  "error": "validation_failed",
  "details": [
    { "field": "email", "message": "required field missing", "expected": "string" }
  ]
}
```

**Status code: 400. No developer code needed.**

---

## Nested Types

```ryo
type Address {
  street: string
  city: string
  zip: string
}

type CreateUser {
  name: string
  email: string
  address: Address        // nested validation
}

post "/users" body: CreateUser {
  // body.address.city is validated automatically
  return json(db.insert("users", body), 201)
}
```

---

## Array Fields

```ryo
type CreateOrder {
  product_ids: [string]
  quantities: [number]
  note: string?
}

post "/orders" body: CreateOrder {
  // product_ids must be an array of strings
  // quantities must be an array of numbers
  return json(db.insert("orders", body), 201)
}
```

---

## Query Parameter Types (Future)

```ryo
// Planned — not yet implemented
get "/users?page:number&limit:number&sort:string" {
  // page and limit are auto-converted to numbers
  // invalid values → 400
}
```

---

## Example: Full CRUD With Types

```ryo
type User {
  name: string
  email: string
  role: string?
}

type UpdateUser {
  name: string?
  email: string?
  role: string?
}

server {
  get "/users" {
    return json(db.find("users"))
  }

  get "/users/:id" {
    let user = db.find("users", id) catch |e| {
      return json({ error: "not found" }, 404)
    }
    return json(user)
  }

  post "/users" body: User {
    return json(db.insert("users", body), 201)
  }

  put "/users/:id" body: User {
    let updated = db.update("users", id, body) catch |e| {
      return json({ error: "not found" }, 404)
    }
    return json(updated)
  }

  patch "/users/:id" body: UpdateUser {
    let updated = db.update("users", id, body) catch |e| {
      return json({ error: "not found" }, 404)
    }
    return json(updated)
  }

  delete "/users/:id" {
    db.delete("users", id) catch |e| {
      return json({ error: "not found" }, 404)
    }
    return json({ deleted: true })
  }
}
```
