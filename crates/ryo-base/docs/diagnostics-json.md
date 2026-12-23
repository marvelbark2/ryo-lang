# Diagnostics as JSON — schema version 1

`ryo_base::render::render_json` writes the diagnostics of one run as a single
JSON document. This file is the schema; the implementation is
`crates/ryo-base/src/render/json.rs`, and the two change together.

## Versioning

- `format` is always `"ryo-diagnostics"`; `version` is `1` for the schema
  described here (`ryo_base::render::JSON_VERSION`).
- Adding a member does not change the version: readers must ignore members
  they do not know.
- Removing a member, renaming it, or changing its meaning or units raises the
  version.

## Output

- UTF-8, one document on one line, followed by a line feed (U+000A). A command
  that could not read the package writes no document at all, and says why on its
  error stream: `ryo check --json` then ends with 2 and an empty output.
- Members appear in the order listed below and are always present (empty
  arrays as `[]`).
- Strings are escaped as RFC 8259 requires: `"` and `\` with a backslash,
  control characters as `\n`, `\r`, `\t`, `\b`, `\f` or `\u00XX`; every other
  character is written as itself.
- Diagnostics appear in the order the caller gives. Tools sort them first with
  `ryo_base::sort_diagnostics` (by file name, then start and end offset, then
  code, then message, with remaining ties broken by the related ranges, hints
  and fixes), so equal inputs give equal bytes.

## Document

| Member | Type | Meaning |
|---|---|---|
| `format` | string | `"ryo-diagnostics"` |
| `version` | integer | `1` |
| `summary` | object | `errors`: number of diagnostics of severity `error`; `warnings`: number of severity `warning` |
| `diagnostics` | array of Diagnostic | The diagnostics |

`ryo_base::render::render_json_diagnostic` writes one Diagnostic object alone,
for tools that stream diagnostics one per line (JSON Lines); such a stream has
no document around it, and its schema version is this one.

## Diagnostic

| Member | Type | Meaning |
|---|---|---|
| `code` | string | The registered code, three upper-case letters and four digits, such as `"SRC0001"` (§29.1(2)) |
| `rule` | string | The identifier, from `spec/rules.json`, of the specification rule the code stands for, such as `"R-2.1-1"` (§1.3(1)) |
| `severity` | string | `"error"` (the program is rejected) or `"warning"` |
| `message` | string | The message; its wording is implementation-defined (§1.3) and must not be matched by tools |
| `primary` | Location | The primary source range |
| `related` | array of Related | Further ranges, possibly in other files |
| `hints` | array of string | Further advice, one line each |
| `fixes` | array of Fix | Rewrites the diagnostic offers |

## Related

| Member | Type | Meaning |
|---|---|---|
| `location` | Location | The related range |
| `message` | string | How it relates |

## Fix

| Member | Type | Meaning |
|---|---|---|
| `title` | string | What the fix does |
| `applicability` | string | `"automatic"`: `ryo fix` applies it; `"manual"`: only offered, for example as an editor quick fix |
| `edits` | array of Edit | Edits to apply together; within one file they do not overlap |

## Edit

| Member | Type | Meaning |
|---|---|---|
| `location` | Location | The range to replace (empty for an insertion) |
| `replacement` | string | The new text (empty for a deletion) |

## Location

| Member | Type | Meaning |
|---|---|---|
| `file` | string or null | The file's name in the source database: a path relative to the package root, `ryo.toml`, or the name of a virtual file. `null` only if the range names a file the database does not hold, which is a defect of the tool |
| `start` | Point | Where the range starts |
| `end` | Point | Where it ends (exclusive) |

## Point

| Member | Type | Meaning |
|---|---|---|
| `offset` | integer | Byte offset from 0 into the file's text, exactly as recorded |
| `line` | integer or null | Line, from 1 |
| `column` | integer or null | Column, from 1, counted in Unicode scalar values (characters) |

Units and edge cases:

- **The text.** Offsets count bytes of the file's text as the source database
  holds it: a leading byte order mark is not part of it, so when the file on
  disk starts with one, byte `offset + 3` of the file is meant. Lines and
  columns do not count the mark either, as editors do not.
- **Lines.** A line ends at U+000A, or at U+000D U+000A taken as one
  terminator. A lone U+000D does not end a line (§2.1(2) makes it an error).
- **Columns.** `column` counts characters from the start of the line; a tab
  counts one. (The editor server converts to the UTF-16 columns of LSP itself.)
- **Out-of-range offsets.** `line` and `column` are computed after clamping
  the offset to the text and moving it back to the start of the character it
  falls in; `offset` keeps the recorded value. `line` and `column` are `null`
  only when `file` is `null`.

## Example

The output is one line; it is shown here indented for reading.

```json
{
  "format": "ryo-diagnostics",
  "version": 1,
  "summary": {"errors": 1, "warnings": 0},
  "diagnostics": [
    {
      "code": "SRC0001",
      "rule": "R-2.1-1",
      "severity": "error",
      "message": "invalid UTF-8: the byte 0xE9 at offset 12 of the file",
      "primary": {
        "file": "src/bad.ryo",
        "start": {"offset": 12, "line": 1, "column": 13},
        "end": {"offset": 15, "line": 1, "column": 14}
      },
      "related": [],
      "hints": ["a source file must be UTF-8 text; the invalid bytes are shown as U+FFFD"],
      "fixes": []
    }
  ]
}
```
