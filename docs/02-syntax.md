# Syntax Reference

Complete syntax guide for the Ryo language.

---

## Comments

```ryo
// Single-line comment

/* 
  Multi-line 
  comment 
*/
```

---

## Variables

```ryo
let x = 10                     // declaration
x = 20                         // reassignment
let name = "Ada"               // string
let active = true              // boolean
let empty = null               // null
```

---

## Operators

### Arithmetic
```ryo
a + b       // addition
a - b       // subtraction
a * b       // multiplication
a / b       // division
a % b       // modulo
-a          // negation
```

### Comparison
```ryo
a == b      // equal
a != b      // not equal
a > b       // greater than
a < b       // less than
a >= b      // greater or equal
a <= b      // less or equal
```

### Logical
```ryo
a && b      // and
a || b      // or
!a          // not
```

### Null & Error
```ryo
a ?? b                     // null coalesce — b if a is null
a catch => b               // catch — b if a throws
a catch |e| => e.message   // catch with error access
```

### Ternary
```ryo
let label = active ? "on" : "off"
```

---

## Strings

```ryo
let plain = "hello world"
let interpolated = "Hello ${name}, you are ${age} years old"
let escaped = "she said \"hi\""
```

All strings support `${expr}` interpolation. Expressions inside `${}` are evaluated and converted to strings.

---

## Arrays

```ryo
let nums = [1, 2, 3]
let first = nums[0]           // index access
let len = nums.length          // length

// Iteration
for n in nums {
  log(n)
}
```

---

## Objects

```ryo
let user = {
  name: "Ada",
  age: 30,
  admin: true
}

let name = user.name           // dot access
let field = user["name"]       // bracket access

// Nested
let data = {
  users: [
    { id: 1, name: "Ada" },
    { id: 2, name: "Linus" }
  ]
}

let first_name = data.users[0].name
```

---

## Functions

```ryo
// Named function
fn greet(name) {
  return "Hello ${name}"
}

// Implicit return (last expression)
fn add(a, b) {
  a + b
}

// No parameters
fn ping() {
  return "pong"
}

// Recursive
fn fib(n) {
  if n <= 1 { return n }
  fib(n - 1) + fib(n - 2)
}
```

---

## Control Flow

### if / else if / else
```ryo
if x > 100 {
  "big"
} else if x > 50 {
  "medium"
} else {
  "small"
}
```

### while
```ryo
let i = 0
while i < 10 {
  log(i)
  i = i + 1
}
```

### for..in
```ryo
for user in users {
  log(user.name)
}

for i in range(0, 10) {
  log(i)
}
```

### for (C-style)
```ryo
for i = 0; i < 10; i = i + 1 {
  log(i)
}
```

### match
```ryo
match method {
  "GET"    => handle_get()
  "POST"   => handle_post()
  "DELETE" => handle_delete()
  _        => json({ error: "method not allowed" }, 405)
}
```

### break / continue
```ryo
while true {
  let input = read()
  if input == "quit" { break }
  if input == "" { continue }
  process(input)
}
```

---

## Error Handling

### Simple fallback
```ryo
let result = parse(input) catch => null
```

### With error access (one-liner)
```ryo
let result = parse(input) catch |e| => "Parse failed: ${e.message}"
```

### With error access (block)
```ryo
let result = parse(input) catch |e| {
  log("Error: ${e.message}")
  return json({ error: e.message, code: e.code }, 400)
}
```

### Null coalesce
```ryo
let name = req.query.name ?? "anonymous"
let port = config.port ?? 3000
```

---

## Type Declarations

```ryo
type User {
  name: string
  email: string
  age: number?          // optional (can be null)
  admin: bool
  tags: [string]        // array of strings
}
```

Types are used for **automatic validation** on route bodies. See [HTTP & Server](03-server.md).

---

## Imports

```ryo
import { greet, farewell } from "./utils"
import { User } from "./types"
import { auth, cors } from "./middleware"
```

---

## Keywords

```
fn  let  return  if  else  while  for  in  match  break  continue
type  import  from  server  get  post  put  delete  patch
use  static  headers  html  true  false  null  catch
```
