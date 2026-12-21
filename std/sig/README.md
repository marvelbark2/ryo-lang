# The signature manifest of `std`

This directory describes the standard library: every function and type the
library offers, with its signature, effects, errors and implementation. The
checker, the back ends and the tools all read this one description. The
library's root name is `std` (§4.7); the functions and types it must offer are
those of §26.

This file defines the format. The parser is `ryo_std::manifest`
(`crates/ryo-std/src/manifest/`); its module documentation gives the design.

## 1. Files

- A manifest file is a UTF-8 text file whose name ends in `.sig`, anywhere
  below `std/sig/`. Other files (this README) are not part of the manifest.
  Names starting with `.` are ignored.
- Directories are free: they group files by the task that writes them (for
  example `std/sig/core/`). A directory is not a module.
- Each file holds one module of the library, or one part of the prelude
  (section 4). A file is named after its header: `module std.math` lives in
  `math.sig`, `prelude text` in `text.sig`, in any directory.
- The files are embedded in `ryo-std` when it is built and parsed when the
  library is first needed. `cargo test -p ryo-std` parses every file, so a
  malformed file fails the crate's tests.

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
   | header | `module ` or `prelude ` (section 4) |
   | entry line | `fn ` or `type ` (sections 5 and 6) |
   | detail line | four spaces, then a character that is not a space or a tab (section 7) |

   A line that begins in any other way is an error. In particular a comment
   is never indented, and a line that begins with a tab, or with a number of
   spaces other than four, is an indentation error.

There are no end-of-line comments: a `#` after the start of a line is part of
the line's text.

## 3. Structure

```text
file   = { blank | comment } header { blank | comment | entry } ;
entry  = fn_line effects_line errors_line implementation_line
       | type_line implementation_line ;
```

- Exactly one header, before any entry or detail line.
- An entry is its entry line followed **directly** by its detail lines, in
  the order shown, with no blank or comment line between them. A `fn` entry
  has exactly three detail lines, a `type` entry exactly one.
- Blank and comment lines may stand before the header, between the header
  and the first entry, between entries, and after the last entry. They are
  kept as written (section 10).
- A file may have no entry.

## 4. The header

```text
header = "module" " " "std." lower_name
       | "prelude" " " lower_name ;
```

- `module std.<name>` declares a module of the library. Its functions are
  reached through the module (`math.exp`). A module path has exactly one
  segment after `std.`. No two files declare the same module.
- `prelude <label>` declares a part of the prelude: the functions and types a
  program names without a qualifier. The prelude is one namespace, split over
  as many files as is convenient; the label names the part for people and
  tools and is not a module. No two files declare the same label.
- `module std` alone, and paths of two or more segments, are not allowed.

## 5. Function entries

```text
fn_line = "fn" " " function_name signature ;
function_name = lower_name | upper_name "." lower_name ;
```

- `function_name` is the function's name (`len`), or the name of the type the
  function belongs to, a dot, and its name (`Password.hash`).
- The signature begins **immediately** after the name, with `(` or `<`, and
  runs to the end of the line. It is the function's parameter list and result
  type as a Ryo function declaration writes them after the name, with types
  in the syntax of §3.4, for example `(x: float, places: int = 0) -> decimal`.
- `ryo-std` checks only the signature's first character and keeps the rest as
  text; `ryo-sema` parses it with the language's parser when it loads the
  manifest, and reports a fault in it at its place in this file. A signature
  may therefore contain any character, `#` included, but no line break.

Example:

```text
fn get(url: Url, timeout: duration = 10s) -> HttpResponse
    effects net.read
    errors Forbidden, Timeout, Upstream
    native std_http_get
```

## 6. Type entries

```text
type_line = "type" " " upper_name [ "<" upper_name { ", " upper_name } ">" ]
            [ " = " definition ] ;
```

- The parameters follow the name immediately, between `<` and `>`, separated
  by a comma and one space. No two parameters share a name. `<>` is an error.
- The definition follows `" = "` (one space each side) and runs to the end of
  the line. It does not begin with a space or a tab. `ryo-std` keeps it as
  text; it is written in the language's syntax (a §3.4 type for a record, for
  example) and parsed by `ryo-sema`.
- Nothing else may follow the name.

Examples:

```text
type Topic<T, K>
    native std_topic

type Match = { text: str, start: int, end: int, groups: [str?] }
    prelude
```

## 7. Detail lines

Each detail line is four spaces, a keyword, and for most keywords one space
and a value. Lists separate their items with a comma and exactly one space
(`a, b`); any other separator is an error.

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

### 7.2 `errors`

```text
errors_line = "    errors " ( "none" | upper_name { ", " upper_name } ) ;
```

- `none`, alone, for a function that throws nothing; otherwise the names of
  the errors it throws, in ascending byte order (`Forbidden, Timeout,
  Upstream`), each at most once.
- The line is required even when it is `none`: a function's errors are always
  stated, so that "throws nothing" can never be confused with "not written".

### 7.3 The implementation

```text
implementation_line = "    native " lower_name | "    prelude" ;
```

- `native <symbol>`: implemented by a native (Rust) function, or for a type a
  runtime type, that the binding table maps the symbol to. No two entries of
  the library share a symbol.
- `prelude`: written in Ryo, in the prelude's source. Nothing follows it.

## 8. Names

| Name | Grammar | Examples |
|---|---|---|
| `lower_name` | `[a-z][a-z0-9_]*` | `len`, `log10`, `hmac_sha256` |
| `upper_name` | `[A-Z][A-Za-z0-9]*` | `Topic`, `HttpResponse`, `T` |

Names are ASCII. A lower-case name does not begin with a digit or `_`; an
upper-case name contains no `_`.

## 9. Faults

The parser stops at the first fault in a file, reading from the top, and
reports the file's name, the line and the column (both from 1; the column
counts characters), and what is wrong, as `file:line:column: message`. A
malformed manifest is a fault of the library, not of a program, so it has no
diagnostic code. In the table, "the line" is the line where the fault is
found; `ManifestErrorKind` is the Rust type that names the fault.

A byte order mark is checked first. Then each line is checked in this order:
its line feed, carriage returns, trailing white space, and then its kind.
While an entry still expects a detail line, every line that does not begin
with a space or a tab, and the end of the text, is reported as
`MissingDetail`, whatever it holds.

| Fault | `ManifestErrorKind` | Reported at |
|---|---|---|
| a byte order mark | `ByteOrderMark` | line 1, column 1 |
| a carriage return not before a line feed | `CarriageReturn` | the carriage return |
| the last line has no line feed | `MissingFinalNewline` | the end of the text |
| a line ending in a space or tab | `TrailingWhitespace` | the first of the trailing spaces and tabs |
| a line beginning with a space or a tab where a detail line is due, indented by anything but exactly four spaces | `Indentation` | the start of the line |
| a line that begins in no known way | `UnknownLine` | the start of the line |
| an entry line, or a line beginning with a space or a tab, before the header | `MissingHeader` | the start of the line |
| no header at all (an empty file, or only comments and blank lines) | `MissingHeader` | the end of the text |
| a second header | `MisplacedHeader` | the start of the line |
| a line beginning with a space or a tab where no entry expects a detail line (after the header, or after an entry's last detail line), whatever its indentation | `DetailOutsideEntry` | the start of the line |
| any line not beginning with a space or a tab, or the end of the text, before an entry's detail lines are complete | `MissingDetail` | the start of that line, or the end of the text |
| a detail line other than the one due, or `prelude` followed by text | `UnexpectedDetail` | the first character after the four spaces |
| a name that breaks its grammar | `InvalidName` | the start of the name (after the keyword and its space) |
| a `fn` line with nothing after the name | `MissingSignature` | just after the name |
| a signature beginning with a character other than `(` or `<` | `SignatureStart` | that character |
| text after a type's name that is neither parameters nor `" = "` and a definition; an unclosed `<` | `MalformedTypeLine` | the first character after the name or after `>` |
| `effects` or `errors` with nothing after it | `EmptyList` | just after the keyword |
| an effect not of §10.2 | `UnknownEffect` | the item |
| `none` with other items | `NoneNotAlone` | the `none` |
| a separator other than a comma and one space | `Separator` | the comma |
| an item before which a later one belongs | `OutOfOrder` | the later-placed item that belongs earlier |
| an item listed twice | `Repeated` | the second occurrence |
| a type parameter used twice | `Duplicate` (`TypeParameter`) | the second occurrence |
| a text longer than 4 GiB − 1 bytes | `TooLarge` | line 1, column 1 |

When a file passes, the files are checked against each other, in the order of
their names (paths below `std/sig/`, compared byte by byte), and within a file
from the top. The fault is reported at the later of the two places, and names
the earlier one:

| Fault | `ManifestErrorKind` | Reported at |
|---|---|---|
| a file not named after its header | `FileName` | the module path or label in the header |
| two files declaring the same module | `Duplicate` (`Module`) | the second file's module path |
| two files declaring the same prelude label | `Duplicate` (`PreludePart`) | the second file's label |
| two types with one name in one namespace (a module, or the whole prelude) | `Duplicate` (`Type`) | the second type's name |
| two functions with the same name and the same signature text in one namespace | `Duplicate` (`Function`) | the second function's name |
| two entries with the same native symbol, anywhere | `Duplicate` (`NativeSymbol`) | the second entry's implementation line, after its indentation |

Functions may share a name when their signatures differ (`len` on a list and
`len` on a string). Signatures are compared as text.

## 10. Canonical form

The format has one spelling for every header, entry and detail line, and
blank and comment lines are kept as written. Printing a parsed file therefore
gives back its text exactly, for a file with `\n` line breaks; for one with
`\r\n` line breaks the printed text differs only in using `\n`.

## 11. Example

```text
# Outbound HTTP (§26.11).
module std.http

fn get(url: Url, timeout: duration = 10s) -> HttpResponse
    effects net.read
    errors Forbidden, Timeout, Upstream
    native std_http_get

type HttpResponse = { status: int, headers: map<str, str>, body: bytes }
    native std_http_response
```

The example shows the format only; the library's actual entries are decided
by the tasks that write them.

## 12. The surface lint

The test `real_specification_library_surface` (in
`crates/ryo-std/tests/`) compares the names §26 gives with the names of this
manifest, both ways, against the gap file
`crates/ryo-std/tests/surface/expected-gaps.txt`. It needs the
specification:

```sh
RYO_SPEC=<path to the specification> cargo test -p ryo-std -- --ignored
```

`RYO_UPDATE_GAPS=1` rewrites the gap file. Entries are compared by these keys:

| Entry | Key |
|---|---|
| `type Topic<T, K>`, in any file | `Topic` |
| `fn len(...)` in a prelude part | `len` |
| `fn exp(...)` in `module std.math` | `math.exp` |
| `fn Password.hash(...)`, in any file | `Password.hash` |

So a function §26 calls on a value (`xs.len()`) or without a qualifier
belongs in a prelude part; one it calls through a module (`math.exp(x)`)
belongs in that module. The rules by which the lint reads §26 are in the
documentation of `ryo_std::manifest::surface`.
