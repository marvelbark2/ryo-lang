# `spec/`

The Ryo language specification is the one authoritative definition of Ryo
(see [`docs/00-source-of-truth.md`](../docs/00-source-of-truth.md)). By owner
decision OD-1 it is **not tracked** in this repository: it lives outside
version control at `.local/ryo-language-specification.md`, relative to the
repository root. This directory holds what is derived from it and may be
tracked.

## What is here

| File | What it is |
|---|---|
| `rules.json` | The rule registry, format 1. Generated: do not edit it by hand. It is the only tracked file derived from the specification, and it holds no specification text |
| `parallel.pseudo` | A design note on `parallel` from Ryo 0.1. It is outside the 1.0 contract |
| `README.md` | This file |

`rules.json` lists every rule of §1 to §29 with four fields: `id`, `section`,
`kind` (`item`, `row`, `production` or `paragraph`) and `text_sha256`, the
SHA-256 of the rule's normalised text (every run of white space collapsed to
one space, ends trimmed). Its `spec_sha256` is the SHA-256 of the
specification file it was generated from, so it also identifies the version of
the specification that the registry, the conformance suite and the diagnostic
codes refer to.

## Identifiers

| Form | Kind | Names |
|---|---|---|
| `R-<s>-<n>` | `item` | The n-th numbered item of section `s`, counted by position in the section. A list that restarts at `1.` continues the count, so in §2.7 and §2.10 some ids differ from the written item number |
| `R-<s>-<n><x>` | `item` | Lettered sub-item `(x)` of item `n`, as in `R-3.9-1a` |
| `R-<s>-T<t>-<r>` | `row` | Row `r` of the t-th table of the section, header excluded; tables nested in an item are counted with the others |
| `R-<s>-P<p>` | `paragraph` | The p-th normative unnumbered paragraph of the section, counting each top-level bullet item and each block quote as one paragraph (see below). A paragraph whose first word is an emphasised *Note*, *Example*, *Rationale* or *Recommendation* is informative and gets no identifier |
| `G-<name>` | `production` | The EBNF production `name`, defined in an `ebnf` block of §2 or §3. Names are unique and case-sensitive |

`<s>` is `N` for text directly under a chapter heading (`R-27-T1-3`) and `N.M`
inside a section (`R-12.10-1`). Rules are listed by section number, compared
numerically, then in order of appearance. Informative code blocks get no
identifier; text, bullets and code nested in an item are part of that item.

A rule's text, which `text_sha256` hashes, is its lines joined with white
space normalised; list markers, table pipes, code fences and emphasis stay in
it. Format 1 reads bullets, block quotes and lazy lines as follows:

- Each **top-level bullet item** (`- `, `* ` or `+ ` at column 0) is one
  paragraph rule. Its text keeps its marker (`- `) and takes the lines
  indented under it (after blank lines too) and its lazy lines.
- Each **block quote** is one paragraph rule. Its text keeps the `> ` markers
  of all its lines and takes its lazy lines, up to a blank line.
- A **lazy line** is an unindented line that directly continues the text of
  a numbered item, a lettered sub-item, a bullet item, a block quote or a
  paragraph indented under an item, without starting a block of its own (a
  heading, a fence, a break, a table, an item, a bullet or a quote). It
  belongs to the item, bullet or quote it continues, as Markdown reads it.

§1 to §29 begins at the first chapter heading `## 1.` to `## 29.` and ends at
a Part heading `# Part …` whose next chapter heading is `## 30.` or later (in
the specification, `# Part VI.`; the text between them is out of scope), or
at the heading `# Annexes`, after which no `#` heading or numbered chapter
heading may come, since the annexes are last. A `#` heading before that end
must start a Part: the next chapter heading after it is one of §1 to §29,
with no text between them. A stray `# Part …` heading directly followed by
`## 30.` or later cannot be told from the real end, so keep `# Part`
headings for the Parts.

Out of scope in format 1: the front matter, Parts VI and VII (§30 to §35) and
the annexes. Annex A and Annex B are normative, so leaving them out is a known
limitation of format 1.

## Regenerating

Run from the repository root (the command writes `spec/rules.json` relative to
the current directory):

```sh
cargo run -p xtask --bin spec-rules -- .local/ryo-language-specification.md \
    --grammar .local/ryo-grammar.ebnf --text .local/rules-text.json
```

- `--grammar <out>` writes the grammar (below).
- `--text <out>` writes an untracked sidecar with the same rules plus each
  rule's section heading and the first 160 characters of its text, for tools
  and reports that need the words.
- `--check` changes no file, and fails if `spec/rules.json` is missing or is not
  exactly what the command would write:

  ```sh
  cargo run -p xtask --bin spec-rules -- .local/ryo-language-specification.md --check
  ```

  Because it writes nothing, `--check` cannot be combined with `--grammar` or
  `--text`: the command refuses that as a usage error, with exit status 2.
  Run the check and the writing command separately.

Exit status: 0 on success, 1 on a failed check or any other failure, 2 on a
usage error (`--help` prints the usage).

Running the command twice gives identical bytes. The command stops with the
line number, and writes no registry, wherever §1 to §29 uses a layout that
Markdown would read as structure the identifier scheme has no place for, or
that would leave text without an identifier. The main cases:

- a heading inside a chapter other than `## N.` (N from 1 to 29), `### N.M` of
  that chapter, or a `#` heading; a heading indented by any amount (`  ## 3.`);
- text under a `#` heading that a chapter of §1 to §29 follows: a Part heading
  is followed directly by the heading of its first chapter;
- a `#` heading that neither starts a Part nor ends §1 to §29 as described
  above, for example a stray `#` heading in the last section of §29, or a
  heading other than `# Part …` before §30; a chapter heading of §1 to §29
  after the end; and a `#` heading or numbered chapter heading after an end
  at `# Annexes` (the error then names `# Annexes`);
- a list number other than a numbered item `N. ` at column 0 (an indented
  `2.`, a `1)`, a number after `>` or `-`);
- a line written like a lettered sub-item (a `-`, `*` or `+` marker, then
  `(x)`) other than an indented `- (x) ` directly under a numbered item: at
  column 0, under a paragraph or a bullet, after `>`, with a `*` or `+`
  marker, or with other spacing;
- a code fence after `>` or bullet markers or after a numbered item's
  number, on the same line (`> ```…`, `- ```…`, `1. ```…`), which Markdown
  reads as a code block inside the quote, bullet or item;
- a table delimiter row on a line that does not start with `|`: a table
  written without leading pipes (`--- | ---`), or a table inside a block quote
  or after a bullet marker;
- a setext heading underline (a line of only `=` or `-` directly under text),
  and a code block marked `ebnf` in another case, such as `EBNF`;
- a production defined twice.

The complete list is in the documentation of
`xtask/src/bin/spec-rules/parse.rs`. Any other layout is read as text of the
rule it sits in; an unbulleted `(a)` line or a list lettered `a.`, for
example, is not refused. Keep `#` headings for the Parts and the annexes.

## The grammar

The grammar is not tracked. It is the `ebnf` blocks of §2 and §3 of the
specification, and `--grammar` writes them verbatim and in order, after a
header that names the specification's SHA-256, to the path given (by
convention `.local/ryo-grammar.ebnf`). The former `spec/grammar/ryo.ebnf`
described Ryo 0.1 and has been removed.

## When the specification changes

Regenerate, then read the diff of `rules.json`. A changed `text_sha256` is a
rule whose text changed. Identifiers are positional, so an inserted or removed
item renumbers the later items of its section, and the diff shows that too.
Conformance cases and diagnostic codes (`crates/ryo-base/codes/`) that cite an
affected identifier must be reviewed in the same change, and the regenerated
`rules.json` is committed with it.
