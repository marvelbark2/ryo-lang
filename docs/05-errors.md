# Error Handling

Ryo makes error handling inline and lightweight. No try/catch blocks. No exception hierarchies.

---

## catch — Inline Error Recovery

### Simple Fallback

When you don't care about the error, provide a default:

```ryo
let result = parse(input) catch => null
let count = to_number(str) catch => 0
let user = db.find("users", id) catch => null
```

### With Error Access (One-liner)

Capture the error with `(e)`:

```ryo
let result = parse(input) catch(e) => "Parse failed: ${e.message}"
let user = db.find("users", id) catch(e) => e.message
```

### With Error Access (Block)

For complex error logic:

```ryo
let user = db.find("users", id) catch(e) {
  if e.code == "NOT_FOUND" {
    return json({ error: "user not found" }, 404)
  }
  log("DB error: ${e.message}")
  return json({ error: "internal error" }, 500)
}
```

---

## ?? — Null Coalesce

Returns the right side if the left side is `null`:

```ryo
let name = req.query.name ?? "anonymous"
let port = config.port ?? 3000
let theme = user.prefs.theme ?? "light"
```

### Chaining

```ryo
let color = user.color ?? team.color ?? "blue"
```

---

## Error Object

When an error is caught with `|e|`, the error object has:

| Field       | Type   | Description                |
| ----------- | ------ | -------------------------- |
| `e.message` | string | Human-readable description |
| `e.code`    | string | Machine-readable code      |

### Common Error Codes

| Code                 | When                                    |
| -------------------- | --------------------------------------- |
| `"RUNTIME_ERROR"`    | Runtime failure (e.g. division by zero) |
| `"NOT_FOUND"`        | Database record not found               |
| `"TYPE_ERROR"`       | Wrong type in operation                 |
| `"PARSE_ERROR"`      | Failed to parse input                   |
| `"VALIDATION_ERROR"` | Body validation failed                  |
| `"NETWORK_ERROR"`    | HTTP/fetch call failed                  |

---

## Patterns

### Route With Graceful Error Handling

```ryo
get "/users/{id}" {
  let user = db.find("users", id) catch(e) {
    return json({ error: e.message }, 404)
  }
  return json(user)
}
```

### Safe Division

```ryo
get "/divide?a&b" {
  let result = (to_number(a) / to_number(b)) catch => null
  if result == null {
    return json({ error: "cannot divide ${a} by ${b}" }, 400)
  }
  return json({ result: result })
}
```

### Chained Operations

```ryo
post "/orders" {
  let order = body

  let user = db.find("users", order.user_id) catch(e) {
    return json({ error: "user not found" }, 404)
  }

  let created = db.insert("orders", order) catch(e) {
    return json({ error: "failed to create order" }, 500)
  }

  return json(created, 201)
}
```

### Fallback With Logging

```ryo
get "/data" {
  let data = fetch("https://api.example.com/data") catch(e) {
    log("API failed: ${e.message}")
    return json({ error: "service unavailable" }, 503)
  }
  return json(data)
}
```
