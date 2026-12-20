# The Mini Specification

**A fixture for the `spec-rules` tests. It copies the layout of a real specification and none of its text.**

Text before the first part lies outside §1 to §29 and gets no identifier.

## Status

- **Invented.** Every sentence here was written for the tests.

## Reading this fixture

A paragraph in the front matter is not a rule.

| Marker | Sense |
|---|---|
| (none) | Normative |

---

# Part I. Basics

## 1. Scope

### 1.1 Purpose

Mini describes lists of settings for a toy program.

*Note.* Nothing in Mini is meant to be used.

1. A Mini file holds settings, one per line.
2. A setting has a key and a value, separated by  an equals sign.

Settings are read from top to bottom, and a later setting
wins over any earlier setting of that key.

*Example.* `colour = blue` sets one key.

```ryo
let colour = "blue"
```

### 1.2 Notation

```ebnf
notation_demo = "<" { "-" } ">" ;
```

1. An `ebnf` block in §1 is an illustration and defines no production.

*Rationale.* Keeping grammar out of §1 keeps the scope short.

*Recommendation.* Keep keys short.

### 1.3 Habits

Authors of Mini files tend to follow
these habits:

- Group related settings and put a blank line
  between the groups.
- Spell each key in lower case unless
it heads a section.
- Keep comments short.

> Habits are advice: a reader
> accepts a file that ignores them
and warns about none of them.

1. A habit never changes what
a file means.
2. A tool may point out a broken habit.

   Such a report gives the line
where the habit is broken.

## 2. Tokens and layout

Every Mini file is read as a sequence of tokens before it is parsed.

### 2.1 Files on disk

1. A Mini file is UTF-8 text.
2. **Reserved keys (3).** These keys cannot be set by a user:

   `id owner version`

3. A tab counts as one space.

### 2.2 Reading modes

The reader switches between two modes.

| Mode | Where |
|---|---|
| Key | Before the equals sign |
| Value | After the equals sign, up to the line break |

1. **Value kinds** and how each is stored:

   | Kind | Stored as |
   |---|---|
   | `count` | `integer` |
   | `label` | `string` |

   A missing value is stored as `none`.
2. A value never spans two lines.

### 2.3 Brackets

A bracket is classified from the token before it.

1. **What a `[` opens.**
   - (a) After a key, it opens an index.
   - (b) After an equals sign, it opens a list.
   - (c) Inside a quoted value, it is plain text.
2. **Closing.** A `]` closes the innermost open bracket.

### 2.4 Keys

```ebnf
KEY     = capital { capital | numeral } ;
key     = small { small | numeral | "_" } ;
small   = "a" … "z" ;
capital = "A" … "Z" ;
numeral = "0" … "9" ;
```

1. A `KEY` names a section and a `key` names a setting.
2. **Case is significant.** `COLOUR` and `colour` are different keys.

### 2.5 Quoted values

1. An unknown `\` escape is an error.
2. A quoted value may contain an equals sign.

**Long values.** A quoted value may continue on the next line. Its lines are joined as follows:

1. Remove the line break and the spaces that follow it.
2. Insert one space between the two parts.

### 2.6 Rendering

1. **`<Setting>`** renders this:

   ```html
   <dt>KEY</dt><dd>VALUE</dd>
   ```

   - a `secret` value renders as `***`.

   A page that needs more reads the setting itself.
2. Rendering never changes a value.

### 2.7 Escapes

1. `\u{H}` stands for the character with hexadecimal code `H` — one to six digits; codes D800 … DFFF are refused (§2.5), so `"\u{D800}"` is an error, and likewise every code above 10FFFF, wherever it is written.

### 2.8 Operators

```text
1. this line only looks like an item
| looks | like |
|---|---|
| a | row |
looks_like = a production ;
```

1. The longest operator that matches is taken.

### 2.9 Where lines end

A line ends a setting unless its last token is one of these:

| Class | Symbols |
|---|---|
| Joiners | `+  &  ~` |
| Separators | `,  ;  \|` |

*Note.* A trailing comment does not change where a line ends.

### 2.10 Tags

```ebnf
TAG = small { small | numeral | "-" } ;
```

1. A tag name is written in lower case.

## 3. Syntax

### 3.1 Writing productions

Each production is written as a name, `=`, its body and `;`.

### 3.2 Files

```ebnf
file     = { line } ;
line     = [ entry ] line_end ;
line_end = NEWLINE | ";" ;
entry    = key "=" value
         | "[" KEY "]" ;
```

A Mini file is one `file`.

### 3.3 Values

```ebnf
value      = TEXT | list_value ;
list_value = "[" [ value { "," value } ] "]" ;
```

Rules on these forms:

1. A `list_value` holds values of one kind.
2. An empty `list_value` is allowed.

## 29. Tools

Each row names a command of the toy tool.

| Command | Effect |
|---|---|
| `mini check` | Reads a file and reports errors |
| `mini fmt` | Rewrites a file in the standard layout |

### 29.1 Conformance

1. A test suite accompanies this fixture.
2. Every test cites the requirement it checks.

---

# Part VI. Worked examples

This part is informative.

## 30. An example

### 30.1 `settings.mini`

1. An item after §29 gets no identifier.

| Key | Value |
|---|---|
| `colour` | `blue` |

# Annexes

## Annex A. Reserved keys

An annex is outside the registry's scope.

### A.1 The keys

1. An item in an annex gets no identifier.

| Key | Reserved for |
|---|---|
| `id` | The tool |

```ebnf
key = "annex" small ;
```
