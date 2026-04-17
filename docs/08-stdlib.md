# Ryo Standard Library Reference

Complete list of all built-in functions and value methods available in Ryo.

---

## Global Functions

### I/O

| Function | Signature                   | Description                                                        |
| -------- | --------------------------- | ------------------------------------------------------------------ |
| `print`  | `print(value...)` → `null`  | Prints values to stdout, space-separated, with a trailing newline. |
| `dprint` | `dprint(value...)` → `null` | Debug-prints values (shows internal representation).               |

### Type Conversion

| Function    | Signature                | Description                                                                        |
| ----------- | ------------------------ | ---------------------------------------------------------------------------------- |
| `to_number` | `to_number(str)` → `num` | Parses a string into a number. Errors on invalid input. Returns `null` for `null`. |

### Timing

| Function | Signature            | Description                                             |
| -------- | -------------------- | ------------------------------------------------------- |
| `clock`  | `clock()` → `num`    | Returns the current UNIX epoch time in seconds (float). |
| `sleep`  | `sleep(ms)` → `null` | Sleeps the current thread for `ms` milliseconds.        |

### Collections

| Function | Signature                                                                | Description                                       |
| -------- | ------------------------------------------------------------------------ | ------------------------------------------------- |
| `range`  | `range(end)` / `range(start, end)` / `range(start, end, step)` → `[num]` | Generates a list of integers. Step must not be 0. |

### HTTP Responses

| Function | Signature                  | Description                                              |
| -------- | -------------------------- | -------------------------------------------------------- |
| `text`   | `text(str)` → `Response`   | Creates a plain-text HTTP response.                      |
| `json`   | `json(value)` → `Response` | Serializes a value to JSON and creates an HTTP response. |

### HTML

| Function | Signature             | Description                                              |
| -------- | --------------------- | -------------------------------------------------------- |
| `raw`    | `raw(value)` → `Html` | Wraps a string as trusted HTML (bypasses auto-escaping). |

---

## Pipeline / Stream Functions

These work on **lists**, **streams**, and **lazy streams**. They can be chained with the pipe operator `|>`.

| Function  | Signature                                 | Description                                                              |
| --------- | ----------------------------------------- | ------------------------------------------------------------------------ |
| `map`     | `map(source, fn)` → `list \| lazy_stream` | Transforms each element. Eager on lists, lazy on streams.                |
| `filter`  | `filter(source, fn)` → `lazy_stream`      | Keeps elements where `fn` returns truthy. Always produces a lazy stream. |
| `reduce`  | `reduce(source, fn, init)` → `value`      | Folds elements into a single value using an accumulator.                 |
| `collect` | `collect(source)` → `[value]`             | Materializes a stream or lazy stream into a concrete list.               |
| `take`    | `take(source, n)` → `[value]`             | Takes the first `n` elements from a list, stream, or lazy stream.        |
| `sum`     | `sum(source)` → `num`                     | Sums all numeric elements.                                               |
| `count`   | `count(source)` → `num`                   | Returns the number of elements.                                          |
| `each`    | `each(source, fn)` → `null`               | Executes `fn` for each element (side-effects only).                      |

---

## Value Methods

### String Methods

| Method        | Signature                           | Description                                                   |
| ------------- | ----------------------------------- | ------------------------------------------------------------- |
| `len`         | `str.len()` → `num`                 | Number of characters.                                         |
| `is_empty`    | `str.is_empty()` → `bool`           | True if the string has zero length.                           |
| `contains`    | `str.contains(sub)` → `bool`        | True if `sub` is found in the string.                         |
| `starts_with` | `str.starts_with(prefix)` → `bool`  | True if the string begins with `prefix`.                      |
| `ends_with`   | `str.ends_with(suffix)` → `bool`    | True if the string ends with `suffix`.                        |
| `trim`        | `str.trim()` → `str`                | Removes leading and trailing whitespace.                      |
| `to_upper`    | `str.to_upper()` → `str`            | Converts to uppercase.                                        |
| `to_lower`    | `str.to_lower()` → `str`            | Converts to lowercase.                                        |
| `split`       | `str.split(delim)` → `[str]`        | Splits by delimiter into a list of strings.                   |
| `replace`     | `str.replace(from, to)` → `str`     | Replaces all occurrences of `from` with `to`.                 |
| `slice`       | `str.slice(start, end?)` → `str`    | Returns a substring by character indices.                     |
| `index_of`    | `str.index_of(sub)` → `num \| null` | Returns the character index of `sub`, or `null` if not found. |
| `to_int`      | `str.to_int()` → `num`              | Parses the string as an integer.                              |
| `to_float`    | `str.to_float()` → `num`            | Parses the string as a float.                                 |
| `chars`       | `str.chars()` → `[str]`             | Splits into a list of single-character strings.               |

### List Methods

| Method     | Signature                              | Description                                                         |
| ---------- | -------------------------------------- | ------------------------------------------------------------------- |
| `len`      | `list.len()` → `num`                   | Number of elements.                                                 |
| `is_empty` | `list.is_empty()` → `bool`             | True if the list has zero elements.                                 |
| `first`    | `list.first()` → `value \| null`       | Returns the first element, or `null` if empty.                      |
| `last`     | `list.last()` → `value \| null`        | Returns the last element, or `null` if empty.                       |
| `contains` | `list.contains(value)` → `bool`        | True if the list contains the value.                                |
| `reverse`  | `list.reverse()` → `[value]`           | Returns a new reversed list.                                        |
| `slice`    | `list.slice(start, end?)` → `[value]`  | Returns a sublist by index range.                                   |
| `join`     | `list.join(sep)` → `str`               | Joins elements into a string with `sep` between them.               |
| `index_of` | `list.index_of(value)` → `num \| null` | Returns the index of `value`, or `null` if not found.               |
| `flat`     | `list.flat()` → `[value]`              | Flattens one level of nested lists.                                 |
| `push`     | `list.push(value)` → `null`            | **Mutating.** Appends a value in place.                             |
| `set`      | `list.set(index, value)` → `null`      | **Mutating.** Sets a value at index (extends with nulls if needed). |

### Map Methods

| Method     | Signature                              | Description                                                         |
| ---------- | -------------------------------------- | ------------------------------------------------------------------- |
| `len`      | `map.len()` → `num`                    | Number of key-value pairs.                                          |
| `is_empty` | `map.is_empty()` → `bool`              | True if the map has no entries.                                     |
| `keys`     | `map.keys()` → `[str]`                 | Returns a list of all keys.                                         |
| `values`   | `map.values()` → `[value]`             | Returns a list of all values.                                       |
| `has`      | `map.has(key)` → `bool`                | True if the key exists.                                             |
| `get_key`  | `map.get_key(key, default?)` → `value` | Returns the value for `key`, or `default` / `null`.                 |
| `entries`  | `map.entries()` → `[[key, value]]`     | Returns a list of `[key, value]` pairs.                             |
| `insert`   | `map.insert(key, value)` → `map`       | **Mutating.** Inserts/overwrites in place and returns the same map. |

### Number Methods

| Method   | Signature              | Description                                       |
| -------- | ---------------------- | ------------------------------------------------- |
| `abs`    | `num.abs()` → `num`    | Absolute value.                                   |
| `floor`  | `num.floor()` → `num`  | Rounds down to nearest integer.                   |
| `ceil`   | `num.ceil()` → `num`   | Rounds up to nearest integer.                     |
| `round`  | `num.round()` → `num`  | Rounds to nearest integer.                        |
| `to_str` | `num.to_str()` → `str` | Converts the number to its string representation. |

---

## Language Built-ins (Keywords / Constructs)

These are not functions but built-in language constructs:

| Construct                                              | Description                                                              |
| ------------------------------------------------------ | ------------------------------------------------------------------------ |
| `emit EventName { ... }`                               | Emits a domain event, triggering all registered handlers.                |
| `event Name { ... on (e) { ... } }`                    | Declares a domain event type with inline handlers.                       |
| `server { ... }`                                       | Declares an HTTP server with route handlers.                             |
| `ws "/path" (ctx) { on open ... on text(msg) ... }`    | WebSocket upgrade route with event-handler blocks.                       |
| `get sse "/path" heartbeat Ns events: E { ... }`       | SSE route; streams event payloads to connected clients with a heartbeat. |
| `middleware Name { ... }`                              | Named middleware declaration with implicit `req` and `next`.             |
| `middleware Name(param) { ... }`                       | Parameterized middleware bound at the `use` call site.                   |
| `provide Name { ... return value }`                    | Provider / dependency-injection extractor; resolved per route.           |
| `group "/prefix" { use ...; routes; }`                 | Scoped routing block that inherits and extends middleware.               |
| `store Name { query ... action ... }`                  | Stateful store with read-only queries and mutation actions.              |
| `schedule { every Ns => emit ... cron "…" => emit … }` | Time-driven triggers; fires events at fixed intervals or cron schedules. |
| `test "name" { assert ... }`                           | Named test case with assertions.                                         |
| `fixture Name { ... }`                                 | Reusable test data block, injectable into `test` cases.                  |
| `html { ... }`                                         | First-class HTML template literal with auto-escaping.                    |
| `stream { ... }`                                       | Creates a lazy stream value.                                             |
| `parallel(source, limit: N) { item => emit ... }`      | Concurrent iteration with streamed output.                               |
| `struct Name { ... }`                                  | Declares a struct type with named fields.                                |
| `match value { ... }`                                  | Pattern matching expression.                                             |
| `memo fn name(...) { ... }`                            | Memoized function declaration — result cached after first call.          |
