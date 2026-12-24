# The conformance suite

This directory holds the conformance suite of Ryo 1.0: the cases that §29.8
of the specification makes its executable half. An implementation conforms
when it passes every case in every execution mode. This file is for anyone
writing cases, in any lane.

The format is defined by the `ryo-conform` crate (`crates/ryo-conform`, task
T-CF-01); its crate documentation records why the format is as it is. Four
sample cases, one of each kind, live in `crates/ryo-conform/tests/cases/`.

## Running

```text
cargo test -p ryo-conform --test suite
cargo test -p ryo-conform --test suite -- --only 24-codecs --json report.json
```

This loads every case, checks it against `spec/rules.json`, runs it through
`ryo-driver` in every mode, and prints the report: the counts by mode and by
part of the suite, every case that failed and why, then every section, the
rules with cases, and the rules without any. Its last lines say for each mode
how many cases were executed and whether the mode holds.

It exits with status 0 only if every case loads, none fails, and at least one
was executed in each mode ("Outcomes" says what counts). Relative paths are
taken from the workspace root. `--only` runs part of the suite; its cases
keep the ids (and so the seeds) they have in the whole suite. A part named
with `--only`, or a `--root` inside `conformance/` (read as a part), must
exist: a misspelt part is an error (status 1), not a run of no case. `--mode`
runs the cases in one mode; it can be given several times.

The parser alone is run over the cases of `02-lexical` and `03-grammar`, and
its rules are compared with theirs, by

```text
cargo test -p ryo-syntax --test conformance
```

The same test runs the formatter over the cases of `29-tools/fmt`. Each of them
holds its program twice, as somebody wrote it and as it is to be laid out; the
[README](29-tools/fmt/README.md) there describes the layout.

The suite command asks only whether the program of such a case is accepted.
That `ryo fmt` rewrites its files as the case wants is tested by

```text
cargo test -p ryo-driver --test fmt_cases
```

Suites run through the `ryo-conform` crate's own command rather than through
`ryo test`: the `ryo` command line depends only on `ryo-driver`. The adapter
between the runner and `ryo-driver` is `crates/ryo-conform/src/driver/`. So far
it can check a program (T-TL-01). Running tests, calling functions and sending
requests is not there yet (T-TL-03 and later tasks), so a case that asks for
it is reported as `unsupported` once its program is accepted, and as `failed`
if it is not. There is no database either, so a case that needs one for its
execution is reported as `need-unavailable` in the same way.

## Cases that wait

While stages of the implementation are missing, an answer can be worth
nothing. If nobody looks at bodies, a program about statements is accepted
without having shown anything, and one that ought to be refused is not, which is
no news. Such cases are entered in `not-yet.toml`, beside the task they wait for:

```text
"06-values/numbers" = "T-SE-04"
"25-config/toml/errors-setting-and-program" = "T-TL-06"
```

- The key is the path of a directory from here: one case, or a group of them.
  Of two lines about the same case the one with the longer path counts. The
  directory has to be there and the value has to look like a task; otherwise
  the command says so and runs nothing.
- A case that waits is run all the same. In place of `passed` or `failed` its
  outcome is `not-yet`, with the task and with what was answered. The report
  shows how many of the waiting reject cases already get the refusal they want.
- All other cases are held to what they say.
- Name as little as possible. A disagreement between a case and the
  implementation does not belong here: look up which of them is wrong, and
  correct that one.
- Lines go when their task lands, in its own commit. New lines come only with
  new cases, for those that cannot pass yet and for those that would pass only
  because nothing looks at them.

## Where cases go

Every directory with a `case.toml` in it is one case. Its id is its path under
`conformance/`, such as `24-codecs/json/decimal-as-string`. Group cases by
chapter of the specification (`02-lexical`, `13-responses`, `24-codecs`, …)
and then as the chapter suggests; one case asserts one behaviour.

- A case cannot hold another case: a `case.toml` anywhere below a case's
  own (outside its `package/`) makes the outer case a case error, "a case
  inside a case", since the search for cases stops at the outer one and
  the inner case would silently drop out of the suite. A `case.toml` inside
  `package/` is a file of the program. The search skips directories whose
  names begin with `.`. A group of cases may have any other name, `package`
  included: only the one beside a `case.toml` holds a program.
- The id fixes the seed an execution derives its random values from (see
  "Determinism"): renaming or moving a case changes them, while running a
  part of the suite (`--only`) does not.
- A case directory holds `case.toml`, the program in `package/`, and the
  files its expectations name (conventionally under `expect/`). Any other
  file (other than a second `case.toml`) is ignored: a lane may keep its
  own material next to `case.toml`.
- Symbolic links are refused, anywhere in a case directory (used or not)
  and in the directories searched for cases. `.DS_Store` files are ignored.
- Refer to the specification by rule id only. Do not copy its text into a
  case.

## `case.toml`

```toml
kind = "script"                  # accept | reject | vectors | script
title = "an insert answers with the row as stored"
rules = ["R-17.5-T1-3", "R-1.3-3"] # the rules this case tests
issues = ["SF-13"]               # specification issues it depends on
modes = ["vm", "jit"]            # default: all four
needs = ["database"]

[setup]
clock = 2026-03-01T09:00:00Z     # where the controlled clock starts
env = { API_KEY = "test-key" }   # environment variables

[[step]]
request = { method = "POST", target = "/notes", body = { json = '{"title":"Hi"}' } }
expect = { status = 201, body = { json = '{"id":"{{?id}}","title":"Hi"}' } }

[[step]]
expect_table = { table = "note", rows = [{ id = "{{id}}", title = "Hi" }] }
```

| Key | Meaning |
|---|---|
| `format` | Optional; only `1` is understood. |
| `kind` | Required: `accept`, `reject`, `vectors` or `script`. |
| `title` | Optional, one line: not empty, and no line break or other control character. |
| `rules` | Required and not empty: ids from `spec/rules.json`, each once. An id the registry does not hold is an error. These are the rules the report counts as covered by the case. |
| `issues` | Optional: the specification issues the case depends on, each once: `SF-NN` for an issue of plan ch. 19 (two digits or more, `SF-07`), `SFI-NN` for an issue found during implementation, numbered as in the implementation's issue ledger (`SFI-6`, `SFI-32`). Any other form is an error. A case that relies on an interim reading must name it. |
| `modes` | Optional: `vm`, `vm-shadow`, `jit`, `built`. Only for a case that executes the program (an accept case with tests, vectors, script). Leave it out unless a mode cannot apply. |
| `needs` | Optional: `database`, for a private database of the reference engine. For the check it enables the checks that ask a database (§20.3, §20.4); for an execution the driver sets `DATABASE_URL`. Where there is no database the program is checked all the same ("Outcomes"). |
| `[setup]` | Optional, for a case that executes: `clock`, an offset date-time, microseconds at most, default `2026-01-01T00:00:00Z`; `env`, a table of strings (`DATABASE_URL` belongs to the driver); `start_fails` (script only). |

Every table refuses keys it does not know, so a misspelt key is an error,
not a silent no-op.

## The program: `package/`

`package/` is the package root: `ryo.toml`, the `.ryo` files, `assets/`,
`migrations/`. Without `package/` the program is empty. Without
`package/ryo.toml` the runner supplies this manifest:

```toml
[package]
name = "case"
edition = "1"

[app]
origin = "http://case.test"
secret = "conformance-suite-secret-0123456789abcdef"
```

and, when the case needs a database, also:

```toml
[database]
url = "env:DATABASE_URL"
```

Write your own `ryo.toml` when the manifest is what the case is about; a
package may consist of `ryo.toml` alone.

## The four kinds

### accept

The program checks with no error.

```toml
kind = "accept"
rules = ["R-29.6-1"]

[expect]
warnings = ["R-4.4-1"]           # these rules must warn; others may (optional)
surface = "expect/ryo.surface"   # exactly these bytes of ryo.surface (optional)
tests = "pass"                   # at least one test, and every test passes
```

`warnings` is an inclusion: each rule it lists must be named by a warning of
the check, and other warnings may appear. Warnings are not among what
§1.3(1) makes observable, and a release may add warnings (§33.4(1)), so a
case cannot assert that a program draws no warning.

Instead of `tests = "pass"`, a table names every test and how it ends:

```toml
[expect.tests]
"an editor may rename a project" = "pass"
"the stub is missing" = "fail"                   # fails in any way
"the totals differ" = "expectation"              # an expect… call failed
"no such user" = { throws = "NotFound" }
"too large" = { fault = "overflow" }
```

With `tests`, the case runs once in each mode; without, it is a check only,
decided by the check in every mode (see "Outcomes").

### reject

The program is rejected by exactly these rules (§1.3(1)): the set of rule
ids of the error diagnostics must equal `rejected_by`. Codes, messages and
positions are not compared.

```toml
kind = "reject"
rules = ["R-2.1-1"]

[expect]
rejected_by = ["R-2.1-1"]
warnings = ["R-4.4-1"]           # optional: these rules must also warn
```

### vectors

Calls of functions of the program with an input and the expected outcome.
A function takes no parameter or one `str` or `bytes` parameter; a function
of a module is named `module.f`. Each call runs as a turn of its own whose
transaction is rolled back.

```toml
kind = "vectors"
rules = ["R-26.4-T1-8"]

[vectors]
subject = "slug_of"              # the default `call`

[[vector]]
name = "words"
input = { text = "Hello, World!" }
returns = { json = '"hello-world"' }

[[vector]]
name = "nothing to keep"
call = "required_slug"
input = { text = "?" }
throws = "BadRequest"
error = { json = '{"type":"urn:ryo:error:bad_request","title":"bad request","status":400,"detail":"no letters or digits"}' }
```

`input` is `{ text = … }`, `{ hex = … }`, `{ text_file = … }` or
`{ bytes_file = … }`. Give exactly one outcome:

| Outcome | Meaning |
|---|---|
| `returns = { json = … }` | The value's JSON encoding (§24.3), as the body of a route returning it (§13.1): a `str` is a JSON string. Also `json_file`. |
| `returns = { html = … }` | An `html` value, serialised. Also `html_file`. |
| `returns = { hex = … }` | A `bytes` value, exactly. Also `bytes_file`. |
| `returns_nothing = true` | The function returns nothing. |
| `throws = "Name"` | The error thrown; `error = { json = … }` optionally matches its encoding (its problem document as one JSON object, less `instance`). |
| `faults = "name"` | The fault raised. |
| `agrees_with = "f"` | The same outcome as a call of `f` with the same input. |

Every vector runs even when an earlier one fails; the case reports each
failure.

### script

Steps against the started program, run in order; the first step whose
expectation does not hold ends the run.

```toml
kind = "script"
rules = ["R-1.3-3", "R-1.3-7"]
needs = ["database"]

[[step]]
request = { method = "POST", target = "/notes", body = { json = '{"title":"Hi"}' }, label = "created" }
expect = { status = 201, body = { json = '{"id":"{{?id}}","title":"Hi"}' } }

[[step]]
expect_commits = [{ tables = ["note"], label = "commit" }]

[[step]]
expect_order = ["commit", "created"]

[[step]]
request = { target = "/notes/{{id}}" }
expect = { status = 200, headers_include = [["content-type", "application/json"]] }
```

A script whose startup must fail has `start_fails = true` under `[setup]`
and no steps; every other script has at least one step.

## Templates

Expected text is a template: exact bytes, with holes where §1.3 leaves a
value open: request ids, generated keys, ETag text, page positions, link
tokens, idempotency keys, and a `FieldError`'s `message` in a validation
problem document (§24.6), whose wording each implementation chooses. The
HTML page an implementation serves for an error by default is its own
choice from top to bottom (§1.3): assert that response's status and
headers, never its body.

| Written | Means |
|---|---|
| `{{*}}` | Any run of bytes, possibly empty |
| `{{?name}}` | Any run of bytes, kept as the variable `name` |
| `{{name}}` | The bytes of `name`, captured earlier (below) |
| `{{{}}` | The two characters `{{` |

Names are lower-case ASCII letters, digits and `_`, starting with a letter
or `_`. Each hole takes the shortest run that lets the rest match, from left
to right. A variable is captured once, and is bound once the expectation
that captures it has matched: the steps after that step may use it, and so
may the later entries of a list matched in order (`ordered = true`, or the
messages of a socket), but not the rest of the same expectation. A
`location` field captured with `{{?id}}` cannot be read in the body of the
same response, nor an outbound request's URL in its own body or headers, a
published key in its message, or a mail's recipient in its subject. All of
this is checked when the case is loaded.

Things the script *sends* (targets, header values, request bodies, socket
messages, stub replies) may use variables but no hole.

Captures are refused where the matched entry is not determined: in
`expect_any_order`, in table rows, and in a list of two or more journal
entries without `ordered = true`.

## Payloads

| Key | Is |
|---|---|
| `text` | UTF-8 text |
| `json` | JSON text, written exactly as the bytes are expected (no white space where the encoder writes none) |
| `html` | serialised markup |
| `hex` | bytes as hex digits; white space is ignored |
| `form` | a list of `[name, value]` pairs, sent as `application/x-www-form-urlencoded` |
| `text_file`, `json_file`, `html_file`, `bytes_file` | the contents of a file of the case, by a relative path inside the case directory |

Where each key may be used:

| Where | Keys |
|---|---|
| A request body (`request`, `concurrent`, `connect`, `open`) | all of them |
| A stub's reply `body` | all but `form` |
| An expected body (`expect`, `expect_any_order`, `expect_outbound`, `expect_body`) | all but `form` |
| A vector's or a call's `returns` | `json`, `html`, `hex`, `json_file`, `html_file`, `bytes_file` |
| A thrown error's `error` | `json`, `json_file` |
| A vector's or a call's `input` | `text`, `hex`, `text_file`, `bytes_file` |

Mail fields (`to`, `subject`, `body`) are plain strings, read as templates;
socket messages are `{ text = … }` or `{ hex = … }`. A request body given as
`json` or `form` gets a `content-type` header unless the request gives one;
no other payload adds a header (`html` is sent as written). JSON is compared
as bytes, not as a structure: member order and white space are observable.

## Requests and responses

```toml
request = { method = "POST", target = "/a?b=c", headers = [["accept", "text/html"]], body = { form = [["q", "{{term}}"]] }, version = "2", label = "first" }
expect = { status = 200, headers = [["content-type", "text/html; charset=utf-8"]], body = { html_file = "expect/page.html" } }
```

- `method` defaults to `GET`; `target` begins with `/`; `version` is
  `"1.1"` or `"2"` (by default the driver chooses). The driver adds `Host`
  and the framing headers and nothing else.
- What is compared: the status; the header fields, names without case, as a
  multiset (their order is not asserted, SF-13); the body after removal of
  any content coding, byte for byte.
- Never compared: `Server`, `Date`, any `x-ryo-*` field (implementation-
  defined, §1.3), `Alt-Svc` (it advertises the HTTP versions offered, which
  are implementation-defined beyond HTTP/1.1 and HTTP/2), the framing fields
  `Content-Length`, `Transfer-Encoding`, `Connection`, `Proxy-Connection`,
  `Keep-Alive`, `Upgrade`, `Content-Encoding`, the WebSocket handshake's
  transport fields `Sec-WebSocket-Accept`, `Sec-WebSocket-Extensions` and
  `Sec-WebSocket-Version`, and the `Accept-Encoding` member of `Vary`. An
  expectation that names one of them (in `headers`, `headers_include` or
  `headers_absent`; for `Vary`, a value naming `Accept-Encoding`) is an
  error.
- `Vary` is compared in one form whether or not the response was
  compressed: its members trimmed, `Accept-Encoding` and empty members
  dropped, and the rest joined by `, ` (a field with no member left is no
  field). Write an expected `vary` in that form (`Origin, Cookie`); another
  spelling (`Origin,Cookie`) could never hold, and is an error.
- A WebSocket is compared by its messages (text or bytes, in order) and its
  close, not by its frames: fragmentation, masking and compression of frames
  are the transport's, as framing is for HTTP. Its handshake is reported as
  status 101 over either HTTP version, and only the fields the program
  decides (such as `Sec-WebSocket-Protocol`) are compared; over HTTP/2
  (RFC 8441) the handshake has no `Upgrade`, `Connection` or
  `Sec-WebSocket-Accept`.
- `headers` lists every remaining field exactly; `headers_include` lists
  fields that must be present; `headers_absent` lists names that must not
  be. `headers` and `headers_include` do not go together.
- An `etag` expectation must contain a hole: ETag text is
  implementation-defined.
- A capture (`{{?name}}`) among header fields takes the field that lets
  every expectation of the response match. If more than one field would do
  with different values (two `set-cookie` fields and one `{{?c}}`), the
  match fails as ambiguous: narrow the template, such as `sid={{?c}}`.
- A problem document's `instance` holds the request id; match it with
  `urn:ryo:request:{{*}}`.

## Script steps

Each `[[step]]` has exactly one action.

| Action | Does |
|---|---|
| `request` (+ `expect`) | Sends one request and waits for the whole response. |
| `concurrent` + `expect_any_order` | Sends two or more requests at once; the responses must match the expectations in some order. |
| `connect = { conn, target, … }` (+ `expect`) | Opens a WebSocket named `conn`. A refused handshake is compared as a response. |
| `open = { conn, target, … }` (+ `expect`) | Opens a response that stays open (a stream). |
| `send = { conn, text }` or `{ conn, hex }` | Sends a socket message. |
| `close = { conn, code, reason }` | Closes from the client's side (`code` defaults to 1000). |
| `call = "f"` (+ `input`, outcome) | Calls a function as a committed turn; outcome keys as for vectors; the default outcome is "returns anything". |
| `advance_ms = N` | Moves the controlled clock forward; schedules store their runs. |
| `run_jobs = true` | Runs the stored runs the clock has made due (jobs, event handlers, queued mail), including those they store, until nothing due is left. |
| `refuse_commits = N` | The database refuses the next N commits as serialization failures, so the turn is retried (§19.3). |
| `stub = { method, url, … }` | Answers outbound requests from now on (below). |
| `expect_commits`, `expect_events`, `expect_jobs`, `expect_published`, `expect_outbound`, `expect_mail` | Expect what was recorded (below). |
| `expect_messages = { conn, messages, closed }` | The messages a socket received, in order (`ordered = false` accepts any order), and optionally the program's close code. |
| `expect_body = { conn, body, ended }` | The bytes a stream received, as one template over their concatenation. |
| `expect_same_messages = ["a", "b"]` | The sockets received the same messages in the same order. |
| `expect_table = { table, rows }` | The rows of an application table (below). |
| `expect_order = ["l1", "l2"]` | The labelled occurrences happened in this order. |

### The journal

The driver records what §1.3 makes observable: commits (with the stored
names of the tables written), stored events, stored job runs (name,
arguments as a JSON object, due time), published messages, outbound
requests, mail, socket messages and closes, and stream chunks.

An `expect_…` step takes the entries of its kind recorded since the previous
step of the same kind (for sockets and streams: of the same connection), and
there must be exactly as many as it lists:

```toml
[[step]]
expect_jobs = [{ job = "send_receipt", args = '{"order":"{{order}}"}', at = 2026-03-01T09:00:00Z }]

[[step]]
expect_events = [{ event = "OrderPaid" }, { event = "StockReserved" }]
ordered = true
```

Entries match in any order unless the step says `ordered = true` (a key of
the step, beside the list); use it, and `expect_order`, only where the
specification defines an order (§1.3(7)). The messages of one socket are
the exception: they are compared in the order received unless the step says
`ordered = false`.
Every field is optional, and a field left out is not compared: `{}` expects
one entry of the kind, whatever it holds, and
`expect_commits = [{ label = "c" }]` names the position of a commit of any
tables. A kind that no step expects is not constrained. `expect_mail = []`
asserts that nothing was sent.

Captures and labels need to know which entry they name, so a list of two or
more entries matched in any order takes neither: label a list of one entry,
or one the step orders with `ordered = true`.

Fields: commits `tables` (a commit writes at least one table, so the list
is not empty); events `event`, `value`; jobs `job`, `args`, `at`; published
`topic`, `key`, `message`; outbound `method`, `url`, `headers_include`,
`body`; mail `to`, `subject`, `body`; socket messages (`messages` of
`expect_messages`) `text` or `hex`. Any entry may have a `label` where the
entry it names is determined (above).

### Labels and order

A `label` on a request, a `connect`/`open`, or a journal entry names that
occurrence's position. `expect_order` requires strictly increasing positions;
positions are shared by responses and journal entries, so a case can assert,
for instance, that a commit precedes the response. A journal entry may carry
a label only where the entry it names is determined (see above).

### Stubs

Outbound requests never leave the machine. A stub matches by method
(upper case, compared exactly; so is `method` in `expect_outbound`) and URL
template (`{{*}}` and variables, no captures); the first stub in the order
written that matches and has answers left (`times`, default unlimited)
answers. It answers `status`, `headers`, `body`, or fails with
`failure = "connection"` or `failure = "timeout"`. A request no stub matches
fails to connect.

### Tables

`expect_table` needs `needs = ["database"]`. Each row lists the columns it
compares by stored name (§17.8), as templates over the reference engine's
text output (time zone UTC; `timestamptz` as `2026-03-01 09:00:00+00`), or
`{ null = true }`. Rows match as a multiset and their number must be equal.

## Determinism

An execution sees only what the case gives it: the clock starts at
`setup.clock` and moves only with `advance_ms` (it is also the clock of rate
limits, session and link lifetimes); stored runs start only at `run_jobs`;
the driver derives its random values, generated keys and request ids from a
seed fixed by the case's id, and serialises work whose interleaving §1.3
leaves unspecified (several runs due at once) the same way in every mode.
Every passing mode of a case records a transcript of everything it
observed, every field and every byte of it (the head of an opened stream or
socket included), whether the case asserts it or not, and the transcripts
of the modes must be identical; a difference fails the case as a
divergence. Within a step, responses and recorded entries are written in
the order they happened, so a mode that commits after the response where
another commits before it diverges; the lines of a `concurrent` step are
compared without their order. Not in the transcript: the fields never
compared, the wording of a startup failure or of a test failure the test
machinery describes, where a stream's body is cut into chunks, and the
positions' values (only their order). Tables are observed where a step
asserts them with `expect_table`, whose rows are then in the transcript
whole; what a vector's call records (an outbound request, say) is in the
transcript too.

## Outcomes

For each case and each mode: `passed`, `failed` (with every mismatch),
`mode-unavailable` (the case executes and the driver does not offer the
mode), `need-unavailable` (what is left to show needs a database, and there is
none here), `unsupported` (the driver lacks an operation the case uses),
`driver-failed`, or `not-yet` (see "Cases that wait"). Only `passed` is a
pass, and a case whose modes diverged has not passed in any of them.

A database that is missing excuses nothing that a check can tell without one.
The program of every case is checked, and the case fails if it is refused or
accepted wrongly. `need-unavailable` is what comes after that: the execution of
an accepted program, and the answers of `ryo check --db`. The latter are the
rules of §20.3 and §20.4: a reject case waits for a database if such a rule is
all that is missing from its refusal, and an accept case without `tests` if it
names one in `rules`.

A case that does not execute (a reject case, an accept case without
`tests`) names no mode: one front end decides it the same way in every
mode (§29.1), so its check's outcome is its outcome in every mode the run
asked for, whether or not the driver offers the mode. A driver that can
only check passes those cases and no other; the report counts them apart
as "static cases".

A case that applies to none of the modes the run asked for (it names only
others) has no outcome. The suite's verdict requires an outcome for every
case, so a run limited to some modes does not pass a suite that holds cases
limited to the others; a run of one mode is judged by its own verdict, over
the cases that apply to that mode. A run of no case passes nothing. A case
that cannot be loaded, or names a rule the registry does not hold, is a
case error, and the run fails.

For each section the report gives its rule coverage and, per mode, the rules
passed and the pass rate (cases passed of the cases with a result there;
plan ch. 6.1), with the static cases also counted apart. Static cases count
in every mode, so a mode's figures show an execution only through cases
that execute.

Two verdicts are made of this. A suite has *passed* when every case has, in
every mode it applies to; that is what conformance means. As long as the
implementation is being built, the suite command and CI ask for less: a mode
*holds* when no case failed, diverged or broke the driver in it, and at least
one was executed there. `need-unavailable`, `unsupported` and `not-yet` are
counted and shown, and fail nothing. A case counts as executed in a mode when
there was an answer that it could judge (`passed`, `failed`, `not-yet`, or
diverged), and the check of a static case is such an answer in every mode. The
task that gives a mode its backend (the JIT's, for example) must therefore
require in its own gate at least one case that executes in that mode.

## Checklist

1. Name the rules the case tests (`rules`), and nothing else there.
2. Assert the behaviour, not one implementation's choices: holes for values
   §1.3 leaves open, no expectation on implementation-defined fields, no
   order where none is defined.
3. Keep the program minimal and inside `package/`.
4. Name any specification issue the case relies on in `issues`.
5. Run `cargo test -p ryo-conform --test suite` and check that the case
   loads and its rules appear under "rules with cases".
