# Ryo Standard Library — Full Module Plan

> **Historical planning document.** Feature status listed here may be out of date.
> For the current canonical reference see [docs/00-source-of-truth.md](00-source-of-truth.md),
> [docs/08-stdlib.md](08-stdlib.md), and runnable scenarios in `ryo_test_files/`.

> Comprehensive list of all standard library modules needed for Ryo.
> Modules marked ✅ are already implemented; ❌ are planned.

---

## 1. `std/io` — Input / Output ❌

Console and basic I/O primitives.

| Function   | Signature                             | Description                   |
| ---------- | ------------------------------------- | ----------------------------- |
| ✅ `print`  | `print(value...)` → `null`            | Print to stdout with newline. |
| ✅ `dprint` | `dprint(value...)` → `null`           | Debug-print (internal repr).  |
| ❌ `input`  | `input(prompt?)` → `str`              | Read a line from stdin.       |
| ❌ `eprint` | `eprint(value...)` → `null`           | Print to stderr.              |
| ❌ `format` | `format(template, values...)` → `str` | sprintf-style formatting.     |

---

## 2. `std/math` — Mathematics ❌

Mathematical constants and functions.

| Function / Constant | Signature                      | Description                        |
| ------------------- | ------------------------------ | ---------------------------------- |
| ❌ `math.PI`         | `num`                          | 3.141592653589793                  |
| ❌ `math.E`          | `num`                          | Euler's number (2.718…)            |
| ❌ `math.INF`        | `num`                          | Positive infinity.                 |
| ❌ `math.NAN`        | `num`                          | Not-a-Number.                      |
| ✅ `num.abs()`       | `num → num`                    | Absolute value (exists as method). |
| ✅ `num.floor()`     | `num → num`                    | Floor (exists as method).          |
| ✅ `num.ceil()`      | `num → num`                    | Ceiling (exists as method).        |
| ✅ `num.round()`     | `num → num`                    | Round (exists as method).          |
| ❌ `math.sqrt`       | `sqrt(num)` → `num`            | Square root.                       |
| ❌ `math.pow`        | `pow(base, exp)` → `num`       | Exponentiation.                    |
| ❌ `math.log`        | `log(num)` → `num`             | Natural logarithm.                 |
| ❌ `math.log10`      | `log10(num)` → `num`           | Base-10 logarithm.                 |
| ❌ `math.sin`        | `sin(num)` → `num`             | Sine (radians).                    |
| ❌ `math.cos`        | `cos(num)` → `num`             | Cosine (radians).                  |
| ❌ `math.tan`        | `tan(num)` → `num`             | Tangent (radians).                 |
| ❌ `math.min`        | `min(a, b)` → `num`            | Minimum of two numbers.            |
| ❌ `math.max`        | `max(a, b)` → `num`            | Maximum of two numbers.            |
| ❌ `math.clamp`      | `clamp(val, min, max)` → `num` | Clamp value to range.              |
| ❌ `math.random`     | `random()` → `num`             | Random float in [0, 1).            |
| ❌ `math.random_int` | `random_int(min, max)` → `num` | Random integer in [min, max].      |
| ❌ `math.is_nan`     | `is_nan(num)` → `bool`         | Check if NaN.                      |
| ❌ `math.is_finite`  | `is_finite(num)` → `bool`      | Check if finite.                   |

---

## 3. `std/time` — Date & Time ❌

Time utilities and date manipulation.

| Function                                                        | Signature                         | Description                         |
| --------------------------------------------------------------- | --------------------------------- | ----------------------------------- |
| ✅ `clock`                                                       | `clock()` → `num`                 | UNIX epoch seconds (exists).        |
| ✅ `sleep`                                                       | `sleep(ms)` → `null`              | Sleep thread (exists).              |
| ❌ `time.now`                                                    | `now()` → `DateTime`              | Current local date/time.            |
| ❌ `time.utc`                                                    | `utc()` → `DateTime`              | Current UTC date/time.              |
| ❌ `time.parse`                                                  | `parse(str, format)` → `DateTime` | Parse string to DateTime.           |
| ❌ `time.format`                                                 | `format(dt, pattern)` → `str`     | Format DateTime to string.          |
| ❌ `time.since`                                                  | `since(start)` → `num`            | Milliseconds elapsed since `start`. |
| ❌ `time.to_iso`                                                 | `to_iso(dt)` → `str`              | ISO 8601 string.                    |
| ❌ `time.from_epoch`                                             | `from_epoch(num)` → `DateTime`    | DateTime from UNIX timestamp.       |
| ❌ `time.add`                                                    | `add(dt, duration)` → `DateTime`  | Add duration to a date.             |
| ❌ `time.diff`                                                   | `diff(a, b)` → `num`              | Difference between two dates in ms. |
| ❌ `time.year` / `month` /  `day` / `hour` / `minute` / `second` | `dt → num`                        | Field accessors.                    |

---

## 4. `std/fs` — File System ❌

File and directory operations.

| Function          | Signature                        | Description                          |
| ----------------- | -------------------------------- | ------------------------------------ |
| ❌ `fs.read`       | `read(path)` → `str`             | Read entire file as string.          |
| ❌ `fs.read_bytes` | `read_bytes(path)` → `[num]`     | Read file as byte array.             |
| ❌ `fs.write`      | `write(path, content)` → `null`  | Write string to file.                |
| ❌ `fs.append`     | `append(path, content)` → `null` | Append to file.                      |
| ❌ `fs.exists`     | `exists(path)` → `bool`          | Check if path exists.                |
| ❌ `fs.remove`     | `remove(path)` → `null`          | Delete file.                         |
| ❌ `fs.mkdir`      | `mkdir(path)` → `null`           | Create directory (recursive).        |
| ❌ `fs.rmdir`      | `rmdir(path)` → `null`           | Remove directory.                    |
| ❌ `fs.list`       | `list(path)` → `[str]`           | List directory contents.             |
| ❌ `fs.stat`       | `stat(path)` → `FileStat`        | File metadata (size, modified, etc). |
| ❌ `fs.is_file`    | `is_file(path)` → `bool`         | True if path is a file.              |
| ❌ `fs.is_dir`     | `is_dir(path)` → `bool`          | True if path is a directory.         |
| ❌ `fs.copy`       | `copy(src, dst)` → `null`        | Copy file.                           |
| ❌ `fs.rename`     | `rename(old, new)` → `null`      | Move / rename file.                  |

---

## 5. `std/net` — Networking ❌

Low-level networking (TCP/UDP).

| Function        | Signature                     | Description               |
| --------------- | ----------------------------- | ------------------------- |
| ❌ `net.listen`  | `listen(addr)` → `Listener`   | Bind a TCP listener.      |
| ❌ `net.connect` | `connect(addr)` → `Socket`    | Open a TCP connection.    |
| ❌ `net.send`    | `send(socket, data)` → `null` | Send data over socket.    |
| ❌ `net.recv`    | `recv(socket)` → `str`        | Receive data from socket. |
| ❌ `net.close`   | `close(socket)` → `null`      | Close a connection.       |
| ❌ `net.resolve` | `resolve(hostname)` → `[str]` | DNS resolution.           |

---

## 6. `std/http` — HTTP Client ❌

Outbound HTTP requests (complement to the built-in `server`).

| Function         | Signature                                      | Description          |
| ---------------- | ---------------------------------------------- | -------------------- |
| ❌ `http.get`     | `get(url, opts?)` → `HttpResponse`             | HTTP GET request.    |
| ❌ `http.post`    | `post(url, body, opts?)` → `HttpResponse`      | HTTP POST request.   |
| ❌ `http.put`     | `put(url, body, opts?)` → `HttpResponse`       | HTTP PUT request.    |
| ❌ `http.patch`   | `patch(url, body, opts?)` → `HttpResponse`     | HTTP PATCH request.  |
| ❌ `http.delete`  | `delete(url, opts?)` → `HttpResponse`          | HTTP DELETE request. |
| ❌ `http.request` | `request(method, url, opts?)` → `HttpResponse` | Generic request.     |

**`HttpResponse` shape:** `{ status: num, headers: map, body: str, json: fn }`

---

## 7. `std/json` — JSON Processing ❌

Parse and serialize JSON (beyond the existing `json()` response helper).

| Function           | Signature                        | Description                             |
| ------------------ | -------------------------------- | --------------------------------------- |
| ✅ `json`           | `json(value)` → `Response`       | Serialize to JSON response (exists).    |
| ❌ `json.parse`     | `parse(str)` → `value`           | Parse a JSON string into a Ryo value.   |
| ❌ `json.stringify` | `stringify(value)` → `str`       | Serialize a Ryo value to a JSON string. |
| ❌ `json.pretty`    | `pretty(value, indent?)` → `str` | Pretty-print JSON with indentation.     |

---

## 8. `std/crypto` — Cryptography ❌

Hashing, encoding, and basic crypto operations.

| Function                | Signature                       | Description                          |
| ----------------------- | ------------------------------- | ------------------------------------ |
| ❌ `crypto.sha256`       | `sha256(str)` → `str`           | SHA-256 hex digest.                  |
| ❌ `crypto.sha512`       | `sha512(str)` → `str`           | SHA-512 hex digest.                  |
| ❌ `crypto.md5`          | `md5(str)` → `str`              | MD5 hex digest (non-secure, compat). |
| ❌ `crypto.hmac`         | `hmac(algo, key, data)` → `str` | HMAC signature.                      |
| ❌ `crypto.uuid`         | `uuid()` → `str`                | Random UUID v4.                      |
| ❌ `crypto.random_bytes` | `random_bytes(n)` → `str`       | Cryptographically random hex string. |

---

## 9. `std/encoding` — Encoding / Decoding ❌

Base64, hex, URL encoding, etc.

| Function                   | Signature                    | Description              |
| -------------------------- | ---------------------------- | ------------------------ |
| ❌ `encoding.base64_encode` | `base64_encode(str)` → `str` | Encode string to Base64. |
| ❌ `encoding.base64_decode` | `base64_decode(str)` → `str` | Decode Base64 to string. |
| ❌ `encoding.hex_encode`    | `hex_encode(str)` → `str`    | Encode string to hex.    |
| ❌ `encoding.hex_decode`    | `hex_decode(str)` → `str`    | Decode hex to string.    |
| ❌ `encoding.url_encode`    | `url_encode(str)` → `str`    | Percent-encode for URLs. |
| ❌ `encoding.url_decode`    | `url_decode(str)` → `str`    | Decode percent-encoding. |

---

## 10. `std/regex` — Regular Expressions ❌

Pattern matching on strings.

| Function              | Signature                                        | Description              |
| --------------------- | ------------------------------------------------ | ------------------------ |
| ❌ `regex.match`       | `match(pattern, str)` → `Match \| null`          | First match or null.     |
| ❌ `regex.match_all`   | `match_all(pattern, str)` → `[Match]`            | All matches.             |
| ❌ `regex.test`        | `test(pattern, str)` → `bool`                    | True if pattern matches. |
| ❌ `regex.replace`     | `replace(pattern, str, replacement)` → `str`     | Replace first match.     |
| ❌ `regex.replace_all` | `replace_all(pattern, str, replacement)` → `str` | Replace all matches.     |
| ❌ `regex.split`       | `split(pattern, str)` → `[str]`                  | Split string by pattern. |

---

## 11. `std/env` — Environment ❌

Environment variables and process info.

| Function         | Signature                  | Description                         |
| ---------------- | -------------------------- | ----------------------------------- |
| ❌ `env.get`      | `get(key)` → `str \| null` | Get environment variable.           |
| ❌ `env.set`      | `set(key, value)` → `null` | Set environment variable.           |
| ❌ `env.has`      | `has(key)` → `bool`        | Check if env var exists.            |
| ❌ `env.all`      | `all()` → `map`            | All environment variables as a map. |
| ❌ `env.args`     | `args()` → `[str]`         | Command-line arguments.             |
| ❌ `env.cwd`      | `cwd()` → `str`            | Current working directory.          |
| ❌ `env.platform` | `platform()` → `str`       | OS name (linux, macos, windows).    |

---

## 12. `std/path` — Path Utilities ❌

Cross-platform file path manipulation.

| Function             | Signature                    | Description                   |
| -------------------- | ---------------------------- | ----------------------------- |
| ❌ `path.join`        | `join(parts...)` → `str`     | Join path segments.           |
| ❌ `path.dirname`     | `dirname(path)` → `str`      | Parent directory.             |
| ❌ `path.basename`    | `basename(path)` → `str`     | File name with extension.     |
| ❌ `path.extname`     | `extname(path)` → `str`      | File extension (e.g. `.ryo`). |
| ❌ `path.resolve`     | `resolve(path)` → `str`      | Absolute path resolution.     |
| ❌ `path.is_absolute` | `is_absolute(path)` → `bool` | True if path is absolute.     |

---

## 13. `std/log` — Logging ❌

Leveled logging for applications.

| Function          | Signature                   | Description            |
| ----------------- | --------------------------- | ---------------------- |
| ❌ `log.debug`     | `debug(msg...)` → `null`    | Debug-level log.       |
| ❌ `log.info`      | `info(msg...)` → `null`     | Info-level log.        |
| ❌ `log.warn`      | `warn(msg...)` → `null`     | Warning-level log.     |
| ❌ `log.error`     | `error(msg...)` → `null`    | Error-level log.       |
| ❌ `log.set_level` | `set_level(level)` → `null` | Set minimum log level. |

---

## 14. `std/convert` — Type Conversions ❌

Extended type casting and checking.

| Function           | Signature                  | Description                                                           |
| ------------------ | -------------------------- | --------------------------------------------------------------------- |
| ✅ `to_number`      | `to_number(str)` → `num`   | Parse string to number (exists).                                      |
| ✅ `num.to_str()`   | method                     | Number to string (exists).                                            |
| ✅ `str.to_int()`   | method                     | String to integer (exists).                                           |
| ✅ `str.to_float()` | method                     | String to float (exists).                                             |
| ❌ `to_string`      | `to_string(value)` → `str` | Convert any value to string.                                          |
| ❌ `to_bool`        | `to_bool(value)` → `bool`  | Truthiness conversion.                                                |
| ❌ `type_of`        | `type_of(value)` → `str`   | Returns `"str"`, `"num"`, `"bool"`, `"list"`, `"map"`, `"null"`, etc. |
| ❌ `is_num`         | `is_num(value)` → `bool`   | Type check.                                                           |
| ❌ `is_str`         | `is_str(value)` → `bool`   | Type check.                                                           |
| ❌ `is_list`        | `is_list(value)` → `bool`  | Type check.                                                           |
| ❌ `is_map`         | `is_map(value)` → `bool`   | Type check.                                                           |
| ❌ `is_null`        | `is_null(value)` → `bool`  | Null check.                                                           |

---

## 15. `std/collections` — Extended Collections ❌

Data structures beyond list and map.

| Function      | Signature                            | Description                         |
| ------------- | ------------------------------------ | ----------------------------------- |
| ✅ `range`     | `range(...)` → `[num]`               | Integer range (exists).             |
| ❌ `set`       | `set(list)` → `Set`                  | Unique-value collection.            |
| ❌ `sorted`    | `sorted(list, key?)` → `[value]`     | Sort a list (new copy).             |
| ❌ `reversed`  | `reversed(list)` → `[value]`         | Reverse a list (new copy).          |
| ❌ `zip`       | `zip(a, b)` → `[[value, value]]`     | Pair elements from two lists.       |
| ❌ `enumerate` | `enumerate(list)` → `[[num, value]]` | Pair each element with its index.   |
| ❌ `flat_map`  | `flat_map(list, fn)` → `[value]`     | Map + flatten.                      |
| ❌ `group_by`  | `group_by(list, fn)` → `map`         | Group elements by key function.     |
| ❌ `unique`    | `unique(list)` → `[value]`           | Remove duplicates.                  |
| ❌ `chunk`     | `chunk(list, n)` → `[[value]]`       | Split list into chunks of size `n`. |
| ❌ `find`      | `find(list, fn)` → `value \| null`   | First element matching predicate.   |
| ❌ `any`       | `any(list, fn)` → `bool`             | True if any element matches.        |
| ❌ `all`       | `all(list, fn)` → `bool`             | True if all elements match.         |

---

## 16. `std/server` (extensions) — HTTP Server Enhancements ❌

Extensions to the built-in `server { }` block.

| Feature       | Description                      | Status     |
| ------------- | -------------------------------- | ---------- |
| `req.body`    | JSON body parsing for POST/PUT   | ❌ Critical |
| `req.headers` | Access request headers           | ❌ Critical |
| Status codes  | `return json(data, 201)`         | ❌ Critical |
| `redirect()`  | `redirect(url, status?)`         | ❌ Needed   |
| `file()`      | `file(path)` → serve static file | ❌ Needed   |
| Middleware    | `use auth`, `use cors`           | ❌ Needed   |
| Static files  | `static "/public" "./dist"`      | ❌ Needed   |
| Cookies       | `req.cookies`, `set_cookie()`    | ❌ Future   |
| CORS          | Built-in CORS configuration      | ❌ Future   |
| WebSocket     | `ws "/chat" (msg) { }`           | ❌ Future   |

---

## 17. `std/process` — Subprocess / Shell ❌

Run external commands.

| Function          | Signature                            | Description                   |
| ----------------- | ------------------------------------ | ----------------------------- |
| ❌ `process.exec`  | `exec(cmd, args?)` → `ProcessResult` | Run command, wait for result. |
| ❌ `process.spawn` | `spawn(cmd, args?)` → `Process`      | Start background process.     |
| ❌ `process.exit`  | `exit(code?)` → `never`              | Exit the program.             |

**`ProcessResult` shape:** `{ stdout: str, stderr: str, status: num }`

---

## Summary — Module Status

| #   | Module            | Status                        | Priority |
| --- | ----------------- | ----------------------------- | -------- |
| 1   | `std/io`          | 🟡 Partial (`print`, `dprint`) | P0       |
| 2   | `std/math`        | 🟡 Partial (num methods only)  | P1       |
| 3   | `std/time`        | 🟡 Partial (`clock`, `sleep`)  | P1       |
| 4   | `std/fs`          | ❌ Not started                 | P1       |
| 5   | `std/net`         | ❌ Not started                 | P2       |
| 6   | `std/http`        | ❌ Not started                 | P1       |
| 7   | `std/json`        | 🟡 Partial (`json()` response) | P0       |
| 8   | `std/crypto`      | ❌ Not started                 | P2       |
| 9   | `std/encoding`    | ❌ Not started                 | P2       |
| 10  | `std/regex`       | ❌ Not started                 | P1       |
| 11  | `std/env`         | ❌ Not started                 | P1       |
| 12  | `std/path`        | ❌ Not started                 | P2       |
| 13  | `std/log`         | ❌ Not started                 | P1       |
| 14  | `std/convert`     | 🟡 Partial                     | P0       |
| 15  | `std/collections` | 🟡 Partial (pipelines)         | P1       |
| 16  | `std/server`      | 🟡 Partial (basic routes)      | P0       |
| 17  | `std/process`     | ❌ Not started                 | P2       |
