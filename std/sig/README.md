# The signature manifest of `std`

This directory describes the standard library: every function and type the
library offers, with its signature, effects, errors and implementation. It is
the one description of the library. The library's root name is `std` (§4.7);
the functions and types it must offer are those of §26 and of the sections
SFI-69 lists.

This file defines the format. The parser is the crate `ryo_sig`
(`crates/ryo-sig/src/`); its documentation gives the design. The checker
(`ryo-sema`) and the driver (`ryo-driver`) depend on `ryo-sig` and read the
manifest through it; `ryo-std`, the crate of the native functions, uses it in
its tests only, because run time needs no manifest (D-44).

Numbers such as D-45 and SFI-66 name the project's decisions and its open
questions about the specification.

## 1. Files

- A manifest file is a UTF-8 text file whose name ends in `.sig`, anywhere
  below `std/sig/`. Other files (this README) are not part of the manifest.
  Names starting with `.` are ignored.
- Directories group files by the task that writes them. A directory is not a
  module.
- Each file holds one module of the library, or one part of the prelude
  (section 4). A file is named after its header: `module std.math` lives in
  `math.sig`, `prelude text` in `text.sig`, in any directory.
- One module is one file, written whole by one task. The prelude is split by
  label: each task writes parts with labels of its own, no two files share a
  label, and the prelude's namespace stays one.
- Once the task that writes an entry is done, the entry changes only through
  the integrator, with a row in the project's ledger (D-49).
- The files are embedded in `ryo-sig` when it is built and parsed when the
  library is first needed. `cargo test -p ryo-sig` parses every file, so a
  malformed file fails the crate's tests.

The files, their headers and what each holds (D-53). A file whose types all
turn out to be definitions is not written.

`std/sig/core/`, written by T-SL-02:

| File | Header | Holds |
|---|---|---|
| `types.sig` | `prelude types` | the records, enums, errors and aliases of §26.1, and the types that are `builtin`, Error and Fault |
| `coll.sig` | `prelude coll` | §26.2, with the updating methods of Annex B.1 and `parallel_map` |
| `num.sig` | `prelude num` | §26.3, the functions without a module |
| `math.sig` | `module std.math` | §26.3 |
| `random.sig` | `module std.random` | §26.3 |
| `text.sig` | `prelude text` | §26.4, with Regex if it is native |
| `time.sig` | `prelude time` | §26.5 but `sleep` |
| `bytes.sig` | `prelude bytes` | §26.6, the functions without a module |
| `crypto.sig` | `module std.crypto` | §26.6 |
| `json.sig` | `prelude json` | §26.7 |
| `turns.sig` | `prelude turns` | `sleep`, and the type Atom |
| `tx.sig` | `prelude tx` | `transaction`, `retry` |
| `held.sig` | `prelude held` | `after_commit`, `after_response` |
| `once.sig` | `prelude once` | `once` |
| `sudo.sig` | `prelude sudo` | `sudo` |
| `context.sig` | `prelude context` | `with_context` |
| `trace.sig` | `prelude trace` | `trace` |
| `stream.sig` | `prelude stream` | the function `stream`, and the type Sink |
| `request_types.sig` | `prelude request_types` | Request; Cors if it is native |
| `response_types.sig` | `prelude response_types` | Response, CachePolicy, LinkToken |
| `markup_types.sig` | `prelude markup_types` | Raw |
| `asset_types.sig` | `prelude asset_types` | Path if it is native |
| `config_types.sig` | `prelude config_types` | Url if it is native |
| `middleware_types.sig` | `prelude middleware_types` | Rate if it is native |
| `form_types.sig` | `prelude form_types` | Form |
| `upload_types.sig` | `prelude upload_types` | Upload |
| `socket_types.sig` | `prelude socket_types` | Socket |
| `topic_types.sig` | `prelude topic_types` | Topic, Broadcast |
| `sql_types.sig` | `prelude sql_types` | Sql, Database |
| `sh_types.sig` | `prelude sh_types` | Sh |
| `identity_types.sig` | `prelude identity_types` | Password, Sessions |
| `client_types.sig` | `prelude client_types` | Auth if it is native |
| `cron_types.sig` | `prelude cron_types` | Cron if it is native |

`std/sig/app/`, written by T-SL-06:

| File | Header | Holds |
|---|---|---|
| `web_request.sig` | `prelude web_request` | the members of Request (§12.7), and `bearer` of a request |
| `cors.sig` | `module std.cors` | §26.9 |
| `web_response.sig` | `prelude web_response` | the functions of §13.2; `signed_link`, `absolute`, `invalid`; what §13.3, §13.5 and §13.7 add without a module |
| `cookies.sig` | `module std.cookies` | §13.3 |
| `cache.sig` | `module std.cache` | §13.7 |
| `web_limits.sig` | `prelude web_limits` | `rate` |
| `markup_json.sig` | `prelude markup_json` | `Json` (§14.6), and the functions of §14.3 |
| `forms.sig` | `prelude forms` | the functions of a form (§15.2), and `Field` (§14.6) |
| `deferred.sig` | `prelude deferred` | the functions of §14.7 |
| `assets.sig` | `prelude assets` | `asset` (§14.9) |
| `upload.sig` | `prelude upload` | the members of Upload (§15.5), and its `bytes` |
| `files.sig` | `prelude files` | `save` and `stream` of an upload |
| `storage.sig` | `module std.storage` | §26.12 |
| `fs.sig` | `module std.fs` | §26.12 |
| `sh.sig` | `prelude sh` | §26.14 |
| `identity.sig` | `prelude identity` | the functions of Password and Sessions (§26.10) |
| `auth.sig` | `module std.auth` | `sessions` |
| `http.sig` | `module std.http` | §26.11 |
| `client_auth.sig` | `prelude client_auth` | `bearer`, `basic`, `api_key` (§23.2) |
| `streams.sig` | `prelude streams` | the functions of a stream (§26.11), and `send` of a Sink |
| `mail.sig` | `module std.mail` | `send`, `queue`, `sent` |
| `log.sig` | `module std.log` | §26.13 |
| `metrics.sig` | `module std.metrics` | §26.13 |
| `test.sig` | `prelude test` | `expect`, `expect_eq`, `expect_throws`, `freeze_time`, `advance_time` |
| `request.sig` | `module std.request` | the six functions of a test request (§29.6) |
| `test_response.sig` | `prelude test_response` | TestResponse and its members |
| `test_socket.sig` | `prelude test_socket` | TestSocket and its functions |
| `test_doubles.sig` | `prelude test_doubles` | `stub` |
| `jobs.sig` | `module std.jobs` | `waiting`, `run_all` |
| `jobs_app.sig` | `prelude jobs_app` | `enqueue` and its variants |
| `events.sig` | `prelude events` | `emit` |
| `topics.sig` | `prelude topics` | `topic`, `broadcast`, `publish`, `subscribe` |
| `sockets.sig` | `prelude sockets` | the functions of a Socket |
| `turns_app.sig` | `prelude turns_app` | `atom` and the functions of an Atom (§11.7) |
| `config.sig` | `prelude config` | `env` (§25.3) |
| `db.sig` | `module std.db` | `open` (§20.6) |

## 2. Lines

The text is a sequence of lines. Each rule below is checked; a text that
breaks one is rejected (section 9).

1. The text does not begin with a byte order mark (U+FEFF).
2. Every line ends with a line feed (`\n`), the last line included. A
   carriage return is allowed only immediately before a line feed (so `\r\n`
   line breaks are accepted); anywhere else it is an error.
3. No line ends with a space or a tab.
4. Every line is one of:

   | Line | Begins with |
   |---|---|
   | blank | nothing: the line is empty |
   | comment | `#` in the first column; the rest of the line is free |
   | doc line | `///` in the first column, whatever follows it, a fourth slash included |
   | header | `module ` or `prelude ` (section 4) |
   | entry line | `fn ` (section 5), or `type `, `enum ` or `error ` (section 6) |
   | detail line | four spaces, then a character that is not a space or a tab: `effects`, `errors`, `marks`, `kind`, or the implementation, which is `native <symbol>`, `prelude` or `builtin` (section 7) |

   A line that begins otherwise is an error (`UnknownLine`); so is a
   keyword with nothing after it (`fn`, `type`, `enum`, `error`, `module` or
   `prelude` alone on its line), since each of these keywords is followed by
   a space. In particular a comment is never indented, and a line that begins
   with a tab, or with a number of spaces other than four, is an indentation
   error where a detail line may stand.

There are no end-of-line comments: a `#` after the start of a line is part of
the line's text.

A run of doc lines is a **doc block**, the documentation of an entry:

- A doc block belongs to the entry whose line follows it directly. A blank
  line between the two breaks the attachment.
- A comment may stand before a doc block. A comment directly after a doc line
  is an error (`CommentInDocBlock`), whatever follows it: it would stand
  inside the block, or between the block and its entry. After a blank line it
  is an ordinary comment, because the blank line has ended the block.
- A doc block with no entry attached is an ordinary comment. So is one before
  the header, and one at the end of the file.

## 3. Structure

```text
file       = { filler } header { filler | entry } ;
filler     = blank | comment | doc_line ;
entry      = function | opaque | definition ;
function   = fn_line effects_line errors_line [ marks_line ] implementation_line ;
opaque     = opaque_line kind_line implementation_line ;
definition = type_line | enum_line | error_line ;
```

- Exactly one header, before any entry or detail line.
- An entry is its entry line followed **directly** by its detail lines, in
  the order shown, with no other line between them:
  - a function has `effects`, `errors`, optionally `marks`, and its
    implementation (section 7);
  - an opaque type, `type Name` with nothing but type parameters after the
    name, has `kind` and its implementation (section 6);
  - a definition (an alias, a record, an enum or an error) is one line and
    has no detail line.
- Blank lines, comments and doc lines may stand before the header, between
  the header and the first entry, between entries, and after the last entry,
  as section 2 allows. They are kept as written (section 10).
- A file may have no entry.

## 4. The header

```text
header = "module" " " "std." lower_name
       | "prelude" " " lower_name ;
```

- `module std.<name>` declares a module of the library. It holds functions
  only, which a program reaches through the module (`math.exp`). A module
  path has exactly one segment after `std.`. No two files declare the same
  module.
- `prelude <label>` declares a part of the prelude: the functions and types a
  program names without a qualifier. The prelude is one namespace, split over
  the files of section 1; the label names the part for people and tools and
  is not a module. No two files declare the same label.
- Every type, and every function of a type (`Password.hash`), is declared in
  a part of the prelude. A type entry or a `fn Type.name` entry in a module
  file is an error (`TypeInModule`). §26 writes every type and every
  function of a type without a module, so a program names them without a
  qualifier, and a type has one name in the whole library (SFI-70).
- `module std` alone, and paths of two or more segments, are not allowed.

## 5. Function entries

```text
fn_line = "fn" " " function_name signature ;
function_name = lower_name | upper_name | upper_name "." lower_name ;
```

- `function_name` is the function's name (`len`), or the name of the type the
  function belongs to, a dot, and its name (`Password.hash`). An upper-case
  name without a dot is a component's (§3.3, rule 2 on declarations). The
  second and the third form stand only in a part of the prelude: in a module
  file they are `UpperNameInModule` and `TypeInModule`.
- A function that §26 calls on a value, `x.f(a)`, is declared under its own
  name, and that value is its first parameter (§4.6): `s.check(p)` is
  `fn check(s: Seal, p: Parcel) -> bool`. The form `Type.name` is only for a
  function whose call names the type itself: `Seal.press(p)` is
  `fn Seal.press(p: Parcel) -> Seal`.
- The signature begins **immediately** after the name, with `(` or `<`, and
  runs to the end of the line. It is the function's type parameters,
  parameter list and result type as a function declaration (§3.3) writes them
  after the name, with types in the syntax of §3.4, for example
  `(x: decimal, places: int = 0) -> decimal`, extended only by the
  library-only forms of section 5.1.
- The result is always written: `-> void` where the function yields nothing
  (`MissingResult`).
- `ryo-sig` splits the signature into its parameters and its result as section
  5.1 says, and keeps each as text. The signature reader of `ryo-sema`
  (T-SL-07) parses that text with the language's parser and reports a fault
  in it at its place in this file. A signature may contain any character, `#`
  included, but no line break.
- A function without parameters shares its name with no other function of
  its namespace (§4.6(4); section 9). Whether two functions with parameters
  may share a name is the rest of §4.6(4), which the reader's test checks
  over every file.

Example (invented, like every example in this file):

```text
fn fetch(target: Address, retries: int = 2) -> Parcel
    effects net.read
    errors Lost, Slow
    marks waits
    native std_post_fetch
```

### 5.1 The parameter split and the library-only forms

**The spelling of a signature.** It has one spacing, with exactly the spaces
shown:

```text
signature = [ "<" type_params ">" ] "(" [ param { ", " param } ] ")" " -> " type ;
param     = [ "var " ] name ": " type [ " = " default ] | "...job" | "...context" ;
```

- Parameters are split at the commas at bracket depth zero. The brackets are
  `(`, `[`, `{` and `<`, each with its closing one. The arrow `->` and the
  range operator `..<` are not brackets: the `>` of the one closes nothing,
  and the `<` of the other opens nothing. The text of a string literal is
  skipped, its escapes (`\"`) included. A bracket or a string that is left
  open, or a closing bracket that does not match, is `UnbalancedSignature`.
- No space stands inside the parentheses or before a comma, and exactly one
  after a comma. A breach at a parameter is `MalformedParameter`, at that
  parameter: `(x: int,y: int)`, and two spaces after the comma, at `y`;
  `( x: int )` and `(x: int , y: int)` at `x`.
- `()` has no parameter. An empty parameter is `MalformedParameter`: `( )`
  holds one, and a trailing comma makes one, so a trailing comma is refused
  here, although §3.3 allows it in a program.
- After the `)` stands ` -> ` and a type. Any other text there, or none, is
  `MissingResult`, just after the `)`: `)->int`, `) ->  int`.
- Inside a type or a default `ryo-sig` checks no spacing. Inside the `<…>` of
  `type_params` it checks the balance only: `<>`, `<T,K>`, `< T >` and
  `<T:number>` pass here, and the reader refuses them, as it refuses a type
  parameter that is not upper case.
- `name` is a `lower_name` or an `upper_name` here. An upper-case name is
  `TypeArgumentNameNotLower` when the type begins with `type<`, and
  `MalformedParameter` otherwise.
- A parameter's type text runs from its `: ` to the first `=` at depth zero,
  or to the parameter's end. A parameter is **function-typed** when that text
  begins with `(` and has `->` at depth zero after the matching `)`.
- Any text that begins with `...`, other than `...job` and `...context`, is
  `MalformedParameter`.

The limits of a split that works on text: a default that holds a comparison,
a shift or `=>` cannot be written, because `<` and `>` are read as brackets;
nor can a regex literal that holds a bracket or a quote, or a string with a
hole that holds a quote. The last two hold in a definition line (section 6)
as well. A row that needs one is filed as a question.

**The forms.** Some functions of the library take arguments that no function
of a program can declare (SFI-66). Their signatures use the forms below,
which exist in manifest signatures only; in a program they stay the compile
errors of §5.9(2) and §5.13(5).

`ryo-sig` finds forms 2, 3, 4 and 6 and refuses their misuse (section 9). The
reader finds forms 5 and 7, which are ordinary text to `ryo-sig`, and
enforces every restriction on them. So a file that breaks one of those still
parses here.

1. **A block.** A trailing `{ … }` in §26 is an ordinary last function-typed
   parameter, since §7.6(3) passes a trailing block to the last parameter:
   `fn weave<T>(times: int = 3, body: () -> T) -> T`. It has no syntax of its
   own.
2. **A type argument.** A parameter whose whole type is `type<X>`, where `X`
   is one of the function's type parameters, takes a type's name at the call
   (§5.13(5)) and binds `X` to it. Its name is lower case, whatever §26
   calls it (`TypeArgumentNameNotLower`):
   `fn spool<T, K>(t: type<T>, key: type<K>) -> Reel<T, K>`.
3. **A job's arguments.** `j: job` is a parameter that names a job, and
   `...job` stands for that job's own arguments, in its parameters' order
   (§22.1(2)): `fn queue_later(j: job, delay: duration, ...job) -> void`.
4. **Contexts.** `...context` stands for any number of named arguments
   `name: value`, each naming a context and giving a value of its type
   (§12.7): `fn with_extra<T>(...context, body: () -> T) -> T`.
5. **Bounds** (SFI-81). Inside `< >` a type parameter may carry one bound:
   `fn total<T: number>(xs: [T]) -> T`. The bound is one of seven words:

   | Word | The type argument is |
   |---|---|
   | `number` | `int`, `decimal` or `float` |
   | `ordered` | a type to which the table of §6.3(2) gives an order, its nullable form included; this is wider than what `<` accepts |
   | `encodable` | data that can be encoded (§6.1) |
   | `data` | data (§6.1), encodable or not |
   | `record` | a record type |
   | `table` | a table |
   | `error` | a declared error type |

   The checker counts a bound when it chooses an overload: a function whose
   bound the argument breaks does not accept the call. The reader refuses any
   other word. A type parameter that the signature uses as the key of a map has
   the bound `ordered`, since only such types are keys.
6. **An updating receiver** (SFI-64). `var` before the first parameter's name
   says that the function updates its receiver, as the methods of Annex B.1
   do: `fn stack(var xs: [T], x: T) -> void`. The caller passes an assignable
   place, and the native returns the new receiver together with its value
   (D-56). The form stands only on the first parameter
   (`UpdatingReceiverNotFirst`) and only in a part of the prelude
   (`UpdatingReceiverInModule`). `var` before a parameter of form 2 or 3, or
   before a rest, is `MalformedParameter`.
7. **A choice of named types** (SFI-74), written `name: A | B`: two or more
   types separated by `|`. A default may follow.
   `fn stamp(s: Seal, mark: bytes | str) -> Seal`. It has four restrictions,
   each refused by the reader and not by `ryo-sig`:
   1. it never stands at the first parameter; there, one overload is written
      for each type (§4.6(4));
   2. each member is a named type of §3.4 whose values are held by reference,
      the lower-case builtin words included; no list, no function type, no
      `?`, and no scalar (`int`, `bool` and the like, a plain enum, or an
      alias of one);
   3. the choice is the parameter's whole type, never part of another one;
   4. exactly one space stands on each side of each `|`.

**Where a rest stands.** A rest form (`...job`, `...context`) is the last
parameter, or the last before a final function-typed parameter, so a
signature has at most one (`MisplacedRest`).

**What the reader checks of forms 2 and 3.** A parameter is of form 2 or 3
only when its whole type text is `type<X>` or `job`. With a `?` (`j: job?`,
`t: type<T>?`) or a default (`j: job = null`) it is an ordinary parameter to
`ryo-sig`, and the reader refuses it. The reader also checks that the `X` of
`type<X>` is a type parameter of the function, and that a `...job` has exactly
one `job` parameter before it, whose arguments it stands for.

**An entry implemented by `prelude`** takes forms 1, 5 and 7 only, because its
body is an ordinary function (D-53). The reader refuses the others there.

**Unbound type parameters.** A type parameter that only parameters with a
default mention may stay unbound in a call. SFI-80 says what it is bound to:
the default's type, or, for `null`, a placeholder type that has no value and
satisfies every bound.

**A type stated only in words.** Where §26 gives a parameter's type in words,
the entry has the narrowest type the words allow (SFI-73). Where the words
name two types, it is a choice: form 7, or at the first parameter one
overload for each. A row that no form fits is filed as a question.

## 6. Type entries

```text
type_line  = "type " upper_name [ params ] [ " = " text | " {" text "}" ] ;
enum_line  = "enum " upper_name [ params ] " {" text "}" ;
error_line = "error " upper_name [ "(" text ")" ] " -> " status ;
params     = "<" upper_name { ", " upper_name } ">" ;
```

A type entry stands only in a part of the prelude (section 4). There are two
sorts.

**Definitions** are one-line declarations of §3.3, and the language's parser
reads them as they stand (T-SE-03 declares the type from them):

| Definition | Form |
|---|---|
| alias | `type T = …` |
| record | `type T { … }` |
| enum | `enum T { … }` |
| error | `error T(…) -> 404`, the list optional; it takes no type parameters |

A definition has no detail lines: the compiler lays the type out like any
other of its kind, and nothing is bound for it. An `effects`, `kind` or
implementation line after one is an error (section 9).

**Opaque types** are written `type T<P>` with nothing after it. §3.3's
declaration of a type always has a body or a type, so this is a library-only
form (SFI-66). It is never sent to the language's parser: the checker
declares the type from its name, its parameters and its kind. It has two
detail lines, `kind` and then its implementation:

```text
kind_line = "    kind " ( "data" | "data noencode" | "handle" | "function" ) ;
```

| Kind | The type's values are, by §6.1 |
|---|---|
| `data` | data that can be encoded |
| `data noencode` | data that cannot be encoded |
| `handle` | handles |
| `function` | functions |

A type is data where the specification compares, encodes, stores or keys it,
and otherwise a handle (SFI-76). The task that writes the entry records its
evidence.

`builtin` in place of `native <symbol>` says that the compiler itself defines
the type. It names upper-case standard types only. The lower-case type words
of §3.4 are never type entries; their functions are function entries of the
prelude (D-54).

The line grammar in detail:

- The parameters follow the name immediately, separated by a comma and one
  space. No two parameters share a name. `<>` is an error.
- Whatever stands after the name, after the parameters' `>` or after an
  error's parameter list, and begins none of the forms allowed there, is
  `MalformedTypeLine`: `type Point{ x: int }`, `enum Mood extra`,
  `error Gone<T> -> 410`, `error Gone(x: int) 410`.
- A body or a status that has begun and is wrong, or that is due and missing
  at the end of the line, is `MalformedDefinition`: `type Point { x: int`,
  `enum Mood`, `error Gone`, `error Gone -> 302`.
- An alias's text begins right after ` = `. So `type T =  x`, with two
  spaces, has begun no alias and is `MalformedTypeLine`.
- `text` in braces or parentheses may be empty: `enum Mood {}` and
  `type P {}` pass here. Whether §3.3 allows them is for the language's
  parser, which the reader's test runs over every file.
- A status is exactly three digits, from 400 to 599 (§3.3): `0410` and `+410`
  are errors. The status has begun as soon as ` ->` stands after the name or
  the list, so `error Gone ->410` and `error Gone ->  410` are
  `MalformedDefinition`, not `MalformedTypeLine`.
- In a definition only `(`, `[`, `{` and strings are tracked, not `<`, because
  a record's `require` may compare (§3.3).

Examples:

```text
type Topic<T, K>
    kind handle
    native std_topic

type Labels = [str]

type Span { first: int, last: int, require first <= last else "empty" }

enum Speed { slow, quick }

error Lost(parcel: str) -> 404
```

## 7. Detail lines

Each detail line is four spaces, a keyword, and for most keywords one space
and a value. The lists of `effects` and `errors` separate their items with a
comma and exactly one space (`a, b`), and marks are separated by exactly one
space (`a b`); any other separator is an error.

### 7.1 `effects`

```text
effects_line = "    effects " ( "none" | effect { ", " effect } ) ;
```

- `none`, alone, for a function without effects; otherwise the effects, each
  one of the closed set of §10.2, listed in this order, each at most once:

  | # | Effect |
  |---|---|
  | 1 | `db.read` |
  | 2 | `db.write` |
  | 3 | `emit` |
  | 4 | `publish` |
  | 5 | `net.read` |
  | 6 | `net.idem` |
  | 7 | `net.write` |
  | 8 | `state.read` |
  | 9 | `state.write` |
  | 10 | `time` |
  | 11 | `fs.read` |
  | 12 | `fs.write` |
  | 13 | `sh` |
  | 14 | `env` |

- An `effects` line with nothing after the keyword is an error: write `none`.
  `none` together with an effect is an error.
- Which effects an entry has: those its row of §26 states, together with
  those of every row of §10.2 that names the operation as a place where the
  effect begins (SFI-71, D-58).
- One entry has an effect that neither place states: `once` stores its key in
  the database (§19.8), so it has `effects db.write` until SFI-71 is
  answered.

### 7.2 `errors`

```text
errors_line = "    errors " ( "none" | upper_name { ", " upper_name } ) ;
```

- `none`, alone, for a function that throws nothing; otherwise the names of
  the errors it throws, in ascending byte order (`Lost, Slow, Upstream`),
  each at most once.
- The line is required even when it is `none`: a function's errors are always
  stated, so that "throws nothing" can never be confused with "not written".
- Which errors an entry has (D-58): those its row states; those §26 states
  for the function outside its row, in the sentence that opens the
  subsection or by calling two functions the same; and those the section
  that defines the function states for it.
- Any other function has `errors none`. Where its native can fail all the
  same, the failure is a fault, and a `#` comment that cites SF-12 stands
  above the entry, before its doc block if it has one (section 2). The
  integrator's SF-12 list names these functions and their failures.
- Every name on an `errors` line is an `error` entry of the library, and the
  owner `Type` of every `fn Type.name` is a type entry.
  `crates/ryo-sig/tests/library_names.rs` checks both over the embedded
  files. They are not faults of a file, so section 9 does not list them.
- The line lists the errors the function itself throws. What the errors of a
  function argument add to a call is SFI-72: they join at the call, and the
  checker adds them.

### 7.3 The implementation

```text
implementation_line = "    native " lower_name | "    prelude" | "    builtin" ;
```

- `native <symbol>`: implemented by a native (Rust) function, or, for an
  opaque type, a type of the runtime, that the binding table maps the symbol
  to. No two entries of the library share a symbol.
- `prelude`, for a function only: its body is written in Ryo, in the
  prelude's source. Such entries may stand only in `coll.sig`, `num.sig` and
  `mail.sig` (D-53). The first two hold none now: `coll.sig` says why.
- `builtin`, for an opaque type only: the compiler defines the type
  (section 6).
- Nothing follows `prelude` or `builtin`.

| Entry | `native <symbol>` | `prelude` | `builtin` |
|---|---|---|---|
| a function | a native function | a body in the prelude's source | an error (`BuiltinOnFunction`) |
| an opaque type | a type of the runtime | an error (`UnexpectedDetail`) | a type of the compiler |
| a definition | an error (`NativeDefinedType`) | an error (`UnexpectedDetail`) | an error (`NativeDefinedType`) |

### 7.4 `marks`

```text
marks_line = "    marks " mark { " " mark } ;
mark       = "member" | "toplevel" | "test" | "waits" ;
```

An optional line of a function, between `errors` and the implementation. It
has at least one mark; a function without marks has no such line. The four
marks are a closed set. They are written in the order above, each at most
once, with one space between them.

| Mark | Meaning |
|---|---|
| `member` | The entry is read without a call: `x.name` in a part of the prelude, where it has exactly one parameter, written `name: Type` with no `var` and no default, and `module.name` in a module, where it has none (`MemberArity`). It has no owner (`MemberWithOwner`): `fn Type.name` is called on the type, so there is no value to read it from. Its name is lower case (`MemberNameNotLower`). Its call forms are refused (SFI-67). |
| `toplevel` | The function is called only where §11.7(1), §16.6(1), §20.6(1) and §26.10(2) allow it. |
| `test` | The function is called only in the body of a test (§29.6(5)). `expect` is not marked: it may be called elsewhere. |
| `waits` | The native may suspend on its own. It stands only with `native` (`WaitsWithoutNative`). |

`waits` does not say that every call of the function can wait. That is the
checker's answer (D-47), and for the entries that wait only to render `html`
it depends on the type of the value they are given (D-47(4)(a)). Until SFI-68
is answered, these natives have the mark:

- those of the suspension points of §11.4(2), and those whose row states that
  they suspend;
- those that perform I/O or hand work to another thread: the functions of
  `std.fs`, `std.storage` and `std.http`, `save` and `bytes` of an upload,
  the functions of Password, `mail.send`, `sh`, `sleep`, every function of a
  Socket and of a TestSocket, but not the member `status`, which is known once
  the socket is connected, and the reads and writes of a stream (`collect`, and
  `send` of a Sink);
- those that run child tasks or wait between tries: `parallel_map`, `retry`;
- those that run a statement of their own: `transaction`, `once`, the
  functions of Sessions, `emit`, `publish`, and the three `enqueue`
  functions;
- test functions that run turns or read stored rows: the six functions of
  `std.request`, `jobs.waiting`, `jobs.run_all`;
- those that evaluate components held in a value: `render`, `to_json`,
  `Json`, and the four functions of `std.log`.

The names in this list are not all there are: a native that it does not name
and that fits one of its descriptions has the mark too, and the task that
writes the entry reports it. An entry with the mark has a `#` comment that
cites SFI-68.

A type entry has no marks (`MarksOnType`).

## 8. Names

| Name | Grammar | Examples |
|---|---|---|
| `lower_name` | `[a-z][a-z0-9_]*` | `len`, `log10`, `hmac_sha256` |
| `upper_name` | `[A-Z][A-Za-z0-9]*` | `Topic`, `Parcel`, `T` |

Names are ASCII. A lower-case name does not begin with a digit or `_`; an
upper-case name contains no `_`.

The names `children`, `req` and `std` have a fixed meaning (§4.7). None of
them names a function (`fn req`, `fn Form.std`) or a module
(`module std.req`); a prelude label, which is not a name of the language,
may be one of them. The fourth name of §4.7, `_`, breaks the grammar of names
above, so it is refused as well, as `InvalidName` (SFI-78).

An entry's stable id (`EntryId`) is the part it stands in, its name as the
entry line writes it (`len`, `Password.hash`), and its overload index: its
place, counted from 0, among the entries of that part with that name, in file
order. A name overloaded in two parts of the prelude counts from 0 in each.
The id is unique, because in the prelude a type and a function without an
owner may not share a name (section 9). It holds within one version of the
library: an overload that is added or moved changes the ids of those after
it, so no tool keeps an id from one version to the next.

`ryo-sig` compares no name with the reserved words of the language (§2.5(1)),
and no parameter or type parameter of a function with the others of its list.
So `fn if() -> void`, `(var: int)`, `(x: int, x: int)` and
`fn f<T, T>(x: T) -> void` pass here. No entry may rely on that: a later check
may refuse them.

## 9. Faults

The parser stops at the first fault in a file, reading from the top, and
reports the file's name, the line and the column (both from 1; the column
counts characters), and what is wrong, as `file:line:column: message`. A
malformed manifest is a fault of the library, not of a program, so it has no
diagnostic code. `ManifestErrorKind` is the Rust type that names the fault.

### 9.1 The order of the checks

A byte order mark is checked first. Then each line is checked, in this order:

1. The line itself: its line feed, carriage returns, trailing white space,
   and then its kind. While an entry still expects a detail line, every line
   that does not begin with a space or a tab, and the end of the text, is
   `MissingDetail`, whatever it holds. A comment whose previous line is a doc
   line is `CommentInDocBlock`.
2. The header.
3. The name on an entry line (`InvalidName`, `FixedName`,
   `UpperNameInModule`).
4. The rest of the entry line. For a signature:
   - its first character (`MissingSignature`, `SignatureStart`);
   - the balance of the whole text (`UnbalancedSignature`);
   - what follows the type parameters (`MissingSignature`,
     `SignatureStart`);
   - each parameter from the left, each with its own faults in the order
     `MalformedParameter`, `TypeArgumentNameNotLower`,
     `UpdatingReceiverNotFirst`, `UpdatingReceiverInModule`;
   - `MisplacedRest`, then `MissingResult`.

   For a type, enum or error line: its type parameters, then
   `MalformedTypeLine` and `MalformedDefinition`, from the left.

   Once the whole line has passed, `TypeInModule`.
5. A detail line, in three steps:
   - whether its keyword can stand under the open entry at all
     (`KindMissing`, `KindNotAllowed`, `NativeDefinedType`,
     `BuiltinOnFunction`, `MarksOnType`);
   - whether it is the line due (`UnexpectedDetail`);
   - its content, beginning with the space after its keyword.

When every file has passed, the files are checked against each other
(section 9.5).

### 9.2 Lines, headers and names

In the tables, "the line" is the line where the fault is found.

| Fault | `ManifestErrorKind` | Reported at |
|---|---|---|
| a text longer than 4 GiB − 1 bytes | `TooLarge` | line 1, column 1 |
| a byte order mark | `ByteOrderMark` | line 1, column 1 |
| a carriage return not before a line feed | `CarriageReturn` | the carriage return |
| the last line has no line feed | `MissingFinalNewline` | the end of the text |
| a line ending in a space or tab | `TrailingWhitespace` | the first of the trailing spaces and tabs |
| a line that begins in no known way | `UnknownLine` | the start of the line |
| a comment directly after a doc line | `CommentInDocBlock` | the `#` |
| an entry line, or a line beginning with a space or a tab, before the header | `MissingHeader` | the start of the line |
| no header at all (an empty file, or only comments and blank lines) | `MissingHeader` | the end of the text |
| a second header | `MisplacedHeader` | the start of the line |
| any line not beginning with a space or a tab, or the end of the text, before an entry's detail lines are complete | `MissingDetail` | the start of that line, or the end of the text |
| a line beginning with a space or a tab where a detail line is due or directly after a definition, indented by anything but exactly four spaces | `Indentation` | the start of the line |
| a line beginning with a space or a tab after the header, after a blank line, a comment or a doc line that follows a complete entry, or after the last detail line of a function or an opaque type, whatever its indentation | `DetailOutsideEntry` | the start of the line |
| a name that breaks its grammar | `InvalidName` | the start of the name (after the keyword and its space) |
| `children`, `req` or `std` as a function's name or a module's name | `FixedName` | that name (after `Type.` or `std.`) |
| an upper-case function name without an owner in a module file | `UpperNameInModule` | the function's name |

A definition expects no detail line, so it never causes `MissingDetail`. An
opaque type with no detail line at all is `MissingDetail`, not `KindMissing`.

### 9.3 Entry lines

| `ManifestErrorKind` | Cause | Reported at |
|---|---|---|
| `MissingSignature` | nothing after the name, or after the type parameters | just after the name, or just after `>` |
| `SignatureStart` | another character than `(` or `<` after the name, or than `(` after the type parameters | that character |
| `UnbalancedSignature` | a closing bracket that does not match the innermost open one, or that closes nothing | that closing bracket |
| | a bracket or a string still open at the end of the line | where it opens; the innermost, if several are open |
| `MalformedParameter` | an empty parameter | the `,` or `)` that ends it |
| | any other, its spacing and a misplaced `var` included | the parameter's first character that is not a space |
| `TypeArgumentNameNotLower` | an upper-case name before `type<` | the parameter's name |
| `UpdatingReceiverNotFirst` | `var` on a later parameter | the word `var` |
| `UpdatingReceiverInModule` | `var` in a module file | the word `var` |
| `MisplacedRest` | a rest that is neither the last parameter nor the last before a final function-typed one | the `...` of the first such rest, from the left. Of two rests this is always the first |
| `MissingResult` | no ` -> ` with a type after it follows the parameter list | just after the list's `)` |
| `Separator` | type parameters of a type or an enum separated by anything but a comma and one space | the comma |
| `Duplicate` (`TypeParameter`) | a type parameter used twice | the second occurrence |
| `MalformedTypeLine` | text after the name, after the type parameters or after an error's parameter list that begins none of the forms of section 6; an unclosed `<` | the first character after the name, after `>` or after that list's `)` |
| `MalformedDefinition` | a `(`, `[`, `{` or string left open, or one of these brackets wrongly closed | as for `UnbalancedSignature` |
| | an `enum` without its body, or an `error` without its status | just after what precedes it: the name, the type parameters' `>`, the parameter list's `)` or the `->` |
| | a status that is not three digits from 400 to 599 | the status |
| | anything but exactly one space between the `->` and the status: none, two, a tab | the first character after the `->` |
| | text after the body or the status | the first such character that is not a space |
| `TypeInModule` | a type entry, or a function with an owner, in a module file | the type's name, or the owner's |

### 9.4 Detail lines

The first two steps follow this table. The line **due** is the next line the
entry must have, and the `expected` of `UnexpectedDetail` names it. After
`errors` that is the implementation, although a `marks` line may also stand
there, because `marks` is optional. After a definition no line is due, and
`expected` is empty. Every kind of the table is reported at the first
character after the four spaces.

| Keyword | Under a function | Under an opaque type | Directly after a definition |
|---|---|---|---|
| `effects`, `errors` | `UnexpectedDetail` unless due | `UnexpectedDetail` | `UnexpectedDetail` |
| `marks` | `UnexpectedDetail` unless it comes directly after `errors` | `MarksOnType` | `MarksOnType` |
| `kind` | `UnexpectedDetail` | `UnexpectedDetail` unless due | `KindNotAllowed` |
| `native` | `UnexpectedDetail` unless the implementation is due | `KindMissing` while `kind` is due | `NativeDefinedType` |
| `builtin` | `BuiltinOnFunction`, always | `KindMissing` while `kind` is due | `NativeDefinedType` |
| `prelude` | `UnexpectedDetail` unless the implementation is due | `UnexpectedDetail` | `UnexpectedDetail` |
| any other word | `UnexpectedDetail` | `UnexpectedDetail` | `UnexpectedDetail` |

`prelude` and `builtin` take nothing after them. Where the keyword is the
line due and may stand under the entry, text after it is `UnexpectedDetail`,
and its `found` holds the whole line after the four spaces: `prelude now`
under a function whose implementation is due, `builtin now` under an opaque
type whose implementation is due. In every other case of `UnexpectedDetail`,
`found` holds the keyword alone, whatever follows it. The message depends on
this: only the first case says that nothing may follow the keyword.

The content of a line that may stand:

| Fault | `ManifestErrorKind` | Reported at |
|---|---|---|
| `effects`, `errors`, `marks`, `kind` or `native` followed by a tab in place of its one space | `Separator` | the tab |
| `effects`, `errors` or `marks` with nothing after it | `EmptyList` | just after the keyword |
| an effect not of §10.2 | `UnknownEffect` | the item |
| an error's name, or a native symbol, that breaks its grammar | `InvalidName` | the start of the name |
| `none` with other items | `NoneNotAlone` | the `none` |
| in `effects` and `errors`, a separator other than a comma and one space, white space before the comma included | `Separator` | the comma |
| between marks, and before the first one, a separator other than one space: more spaces, a tab or a comma | `Separator` | where the separator begins; before the first mark, just after the keyword's one space |
| an item of `effects` or `errors` before which a later one belongs | `OutOfOrder` | the later-placed item that belongs earlier |
| an item of `effects` or `errors` listed twice | `Repeated` | the second occurrence |
| a word that is no mark | `UnknownMark` | the mark |
| a mark listed twice | `DuplicateMark` | the second occurrence |
| a mark before which a later one belongs | `MarkOrder` | the later-placed mark that belongs earlier |
| `member` on a function with an owner, whatever its parameters | `MemberWithOwner` | the word `member` |
| `member` on any other function whose name is upper case | `MemberNameNotLower` | the word `member` |
| `member` on any other function that does not have exactly one parameter in a part of the prelude, written `name: Type` with no default, or none in a module | `MemberArity` | the word `member` |
| `waits` on a function whose implementation is `prelude` | `WaitsWithoutNative` | the implementation line, at the first character after the four spaces |
| a kind that is none of the four, compared as a whole with what follows the keyword's one space, or no kind | `UnknownKind` | the first character of that text, or just after the keyword |

What follows a keyword's one space is the line's content, white space
included. So with two spaces after the keyword the fault is that of the
content, at the second space: `marks  member` is `Separator`, `kind  data` is
`UnknownKind`, `effects  none` is `UnknownEffect`, and `errors  none` and
`native  x` are `InvalidName`. `kind handle noencode` is `UnknownKind` at
`handle`.

### 9.5 Across files

When every file passes, the files are checked against each other, in the order
of their names (paths below `std/sig/`, compared byte by byte), and within a
file from the top. The fault is reported at the later of the two places, and
names the earlier one:

| Fault | `ManifestErrorKind` | Reported at |
|---|---|---|
| a file not named after its header | `FileName` | the module path or label in the header |
| two files declaring the same module | `Duplicate` (`Module`) | the second file's module path |
| two files declaring the same prelude label | `Duplicate` (`PreludePart`) | the second file's label |
| two types with one name (types are only in the prelude, one namespace) | `Duplicate` (`Type`) | the second type's name |
| a type and a function without an owner that share a name in the prelude (§4.2) | `Duplicate` (`TypeAndFunction`) | the later one's name |
| two functions with the same name and the same signature in one namespace, the signatures compared as text with white space outside string literals ignored (where it does not separate two names) | `Duplicate` (`Function`) | the second function's name |
| a function without parameters (`()`, after any type parameters) and another function of that name in one namespace | `OverloadWithoutParameters` | the second function's name |
| two entries with the same native symbol, anywhere | `Duplicate` (`NativeSymbol`) | the second entry's implementation line, after its indentation |

`type Card` and `fn Card.of` may stand together: the function's name is
`Card.of`.

Other functions may share a name (`len` on a list and `len` on a string).
`ryo-sig` compares signatures as text up to white space, and rejects only the
same signature and the case without parameters. §4.6(4) asks more: the
declared types of the first parameters differ. The reader's test (T-SL-07)
checks that over every file. Until it exists, two signatures that differ in
more than white space (a parameter's name, say) pass here.

## 10. Canonical form

The format has one spelling for every header, entry and detail line: a
function's detail lines stand in the order `effects`, `errors`, `marks`,
implementation, an opaque type's `kind` before its implementation, and marks
in the order of section 7.4. Doc blocks are printed above their entries, and
blank lines, comments and doc lines are kept as written. The types and
defaults inside a signature, and the text of a definition, are text that
`ryo-sig` does not parse further: they are kept as written, spacing included.
Printing a parsed file therefore gives back its text exactly, for a file with
`\n` line breaks; for one with `\r\n` line breaks the printed text differs
only in using `\n`.

## 11. Example

Two invented files: `post.sig`, a module, and `parcels.sig`, a part of the
prelude that declares the module's types.

```text
# Parcels sent and fetched (an invented module).
module std.post

# SF-12: a target that cannot be read is a fault, not an error.
# SFI-68: the native waits for the network.
/// Fetches a parcel, trying again while the post is slow.
/// The target is an address of the post.
fn fetch(target: Address, retries: int = 2) -> Parcel
    effects net.read
    errors Lost, Slow
    marks waits
    native std_post_fetch

fn label(p: Parcel, mark: bytes | str) -> void
    effects none
    errors none
    native std_post_label
```

```text
# The types of parcels, and their functions (an invented part of the prelude).
prelude parcels

/// Where a parcel goes.
type Address = str

type Parcel { weight: int, labels: [str], sender: str? }

enum Speed { slow, quick }

error Lost(parcel: str) -> 404

error Slow -> 503

/// The wax on a parcel.
type Seal
    kind handle
    native std_parcels_seal

/// Seals a parcel. The call names the type: `Seal.press(p)`.
fn Seal.press(p: Parcel) -> Seal
    effects none
    errors none
    native std_parcels_seal_press

/// Whether a seal is the parcel's. The call is on the seal: `s.check(p)`.
fn check(s: Seal, p: Parcel) -> bool
    effects none
    errors none
    native std_parcels_check

/// The number pressed into the wax, read as `s.number`.
fn number(s: Seal) -> int
    effects none
    errors none
    marks member
    native std_parcels_number

/// Puts a parcel on the pile, which the caller passes as a place.
fn stack(var pile: [Parcel], p: Parcel) -> void
    effects none
    errors none
    native std_parcels_stack

fn unpack<T>(p: Parcel, t: type<T>) -> T
    effects none
    errors Lost
    native std_parcels_unpack
```

The example shows the format only; the library's actual entries are decided
by the tasks that write them.

## 12. The surface lint

The lint compares the names the specification gives the library with the
entries of this manifest, both ways. It is one test target,
`crates/ryo-sig/tests/surface/main.rs`, named `surface`, with its modules
under `crates/ryo-sig/tests/surface/lint/`; it is never part of the library
(D-48). The rules by which it reads the specification are in the module
documentation of `crates/ryo-sig/tests/surface/lint/mod.rs`, and its inputs
(module names, references, outside rows, exceptions) are in `lint/reading.rs`.

### 12.1 Running it

The specification is not in the repository, so a test that reads it is
ignored by default, takes the path from `RYO_SPEC`, and fails with a message
that names `RYO_SPEC` when it is run without it. Such a test has
`real_specification` in its test path, by which a run without the
specification skips it: `--skip real_specification` (D-51). A new test that
reads the specification follows the same convention, and gets the path from
the helper in `crates/ryo-sig/tests/surface/spec_path.rs`.

```sh
RYO_SPEC=<path to the specification> cargo test -p ryo-sig \
  --test surface real_specification -- --ignored --nocapture
```

`--nocapture` shows the report when the test passes; a failing run shows it
in any case. The report has every name, the gaps by subsection and outside
row, the citations followed and not followed, what the checks refuse, and
the lines to delete from the gap file.

### 12.2 Keys

Entries are compared by these keys:

| Entry | Key |
|---|---|
| `type Topic<T, K>` in a part of the prelude | `Topic` |
| `fn len(...)` in a part of the prelude | `len` |
| `fn path(...)` with the mark `member` in a part of the prelude | `.path` |
| `fn Password.hash(...)` in a part of the prelude | `Password.hash` |
| `fn exp(...)` in `module std.math` | `math.exp` |
| `fn sent()` with the mark `member` in `module std.mail` | `mail.sent` |

So a type, a type's function, and a function the specification calls on a
value (`xs.len()`) or without a qualifier belong in a part of the prelude; a
function it calls through a module (`math.exp(x)`) belongs in that module.

A member key, written with a leading dot, stands for a name that is read from
a value without a call (`req.path`). Only an entry marked `member` meets it.
It is sorted and counted apart from the function key of the same name:
`headers` is a function of a request and `.headers` a member of a test
response, and the library needs both. A name read from a module (`mail.sent`)
keeps its key without a dot, and an entry marked `member` may meet it.

### 12.3 Which names count

- The names §26 gives: its types, the errors it says are thrown, its
  functions, and the members it names (`.year`, `.month` and `.day`).
- The names §26 takes in by citing another section, such as the errors of
  §9.2, the updating methods of Annex B.1, the functions and members of a
  request (§12.7) and the test functions of §29.6(4). The lint follows each
  such citation into the cited section (`SPEC_REFERENCES`). It reports every
  citation that it does not follow.
- The **outside rows** (`SPEC_OUTSIDE`): names that other sections define and
  §26 neither gives nor cites (SFI-69). Each row has a label, and each of its
  keys is looked up in its section on every run:

  | Label | Keys |
  |---|---|
  | `11.7` | `atom`, `get`, `set`, `update` |
  | `14.6` | `Json`, `Field` |
  | `15.5(2)` | `.filename`, `.media`, `.size`, `bytes`, `stream`; `save`, the same as §26.12's |
  | `20.6` | `db.open` |
  | `23.2` | `bearer`, `basic`, `api_key` |
  | `25.3` | `env` |
  | `29.6(3)` | `mail.sent`, the same as §26.15's |
  | `29.6(4)` | `TestResponse`, `TestSocket`, `.status`, `send`, `received`, `close` |

  A key is of one of two kinds. A **new** key needs an entry of its own, also
  where §26 has the name: `bearer` needs one entry for §26.9 and one for
  §23.2. A key that is **the same as** a key of §26 is looked up in both
  places and adds no needed entry.

A reference, an outside key or a module name (`SPEC_MODULES`, SFI-77) that no
longer matches the specification fails the lint.

Names that come from constructs of the language are never entries: `T.parse`
of §5.13(4) and `E.cases` of an enum, constructors, the members of tables and
queries, `Deferred`, and the terminals of `sql` with their `on:` (SFI-69).
`Path.parse` and `Url.parse` (§13.5) are functions of library types, and
entries. A name the library needs that none of the places above gives fails
as an extra entry: that is a question for the specification, not for the gap
file.

### 12.4 How many entries a key needs

A key can stand for several functions: §26 gives `len` on a list, a map, a
string and bytes, and `redirect` in two rows of one table. The lint counts,
for each key, the receivers it has in each subsection and, for a function of
the prelude written without a receiver, the rows of the one table that gives
it most rows; the new keys of the outside rows are added to that. A key is a
gap while the manifest has fewer entries with that key than that count (the
report lists every such key, as `len: 1 of 4 (...)`). The count is a lower
bound: it cannot tell which entry stands for which receiver, and overloads
stated in prose count once, so a review still compares the entries with the
rows.

`Lint::gaps_within` gives the gaps of a set of places, each a subsection of
§26 (`26.2`) or the label of an outside row (`29.6(4)`), and the report lists
them for each place. What an outside row needs never counts in a subsection.
A task that writes entries shows in this way that its places have no gap
(D-49).

### 12.5 The gap file

`crates/ryo-sig/tests/surface/expected-gaps.txt` holds the keys that are
still gaps, sorted in byte order, so that the member keys come first, one on
each line. The lint fails on a gap that the file does not list, on a line
whose key is no longer a gap, and on an entry whose key the specification
does not give.

- A task that writes entries deletes the lines that the lint reports as
  stale, in the change that adds the entries. The report prints exactly the
  lines to delete. Such a task adds no line.
- Only the integrator adds lines. `RYO_UPDATE_GAPS=1` rewrites the file with
  the current gaps; after it the difference must only delete lines, or the
  integrator justifies each added line in the commit message.

### 12.6 The checks

Two checks look at the entries that are written. A missing entry is a gap
already, so neither says anything about one, and an empty library passes
both.

- **Updating functions.** The key of every entry whose receiver is written
  with `var` is a `Call` row of Annex B.1. For a key of Annex B.1 that the
  lint does not report as missing, the number of its `var` entries equals the
  number of its rows there.
- **Test marks** (`TestMarks`), for the keys of functions and members. No
  type is looked at, because a type entry carries no mark. The marks a key
  needs are the entries it needs when only its occurrences in §26.15 and
  under the labels `29.6(3)` and `29.6(4)` are counted, those without a
  receiver counting as one. A key that is not reported as missing has at
  least that many entries marked `test`, and a key with no such occurrence
  has none. `expect` is the one exception: it needs no mark and may have
  none, because it may be called outside a test. If §26.15 no longer names
  it, the lint fails as it does for a reference.

The names with a fixed meaning (§4.7) cannot name an entry (SFI-78): the
parser refuses `children`, `req` and `std` as `FixedName`, and `_` as
`InvalidName`. A test of the target compares these four with §4.7.
