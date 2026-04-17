# Types & Validation

Ryo supports declared object-like types and route-level request body validation. The HTTP runtime parses request bodies, validates them against `body: TypeName` when present, and exposes the validated value through `body` and `req.body`.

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

| Type     | Values          | Aliases |
| -------- | --------------- | ------- |
| `string` | `"hello"`, `""` | `str`   |
| `number` | `42`, `3.14`    | `num`   |
| `bool`   | `true`, `false` | —       |

**Canonical names** are `string`, `number`, and `bool`. The short aliases `str` and `num` are accepted and interchangeable. Use the canonical names in new code and documentation for consistency.

### Modifiers

| Syntax            | Meaning                                 |
| ----------------- | --------------------------------------- |
| `field: string`   | Required — must be present and non-null |
| `field: string?`  | Optional — can be null or missing       |
| `field: [string]` | Array of strings                        |
| `field: [number]` | Array of numbers                        |
| `field: Address`  | Nested type reference                   |

---

## Route Validation

Attach a type to a route body with `body: TypeName`:

```ryo
type CreateUser {
  name: string
  email: string
  age: number?
}

server {
  post "/users" body: CreateUser {
    // body now matches CreateUser here
    let saved = db.insert("users", body)
    return json(saved, 201)
  }
}
```

### Validation Failure Response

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

Ryo returns this response with HTTP status `400`.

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

### Coercion Rules

When a route body is typed, Ryo will coerce string inputs into scalar types when possible:

- `"42"` -> `int` or `number`
- `"3.14"` -> `number`
- `"true"` / `"false"` -> `bool`

This is mainly useful for `application/x-www-form-urlencoded` form submissions, where values arrive as strings.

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

  get "/users/{id}" {
    let user = db.find("users", id) catch(e) {
      return json({ error: "not found" }, 404)
    }
    return json(user)
  }

  post "/users" body: User {
    return json(db.insert("users", body), 201)
  }

  put "/users/{id}" body: User {
    let updated = db.update("users", id, body) catch(e) {
      return json({ error: "not found" }, 404)
    }
    return json(updated)
  }

  patch "/users/{id}" body: UpdateUser {
    let updated = db.update("users", id, body) catch(e) {
      return json({ error: "not found" }, 404)
    }
    return json(updated)
  }

  delete "/users/{id}" {
    db.delete("users", id) catch(e) {
      return json({ error: "not found" }, 404)
    }
    return json({ deleted: true })
  }
}
```
