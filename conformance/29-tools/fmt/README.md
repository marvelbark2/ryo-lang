# The layout of `ryo fmt`

The cases below this directory fix how `ryo fmt` lays out a source file. There
is one layout and nothing to configure, and a file that has it already is left
as it is. This page describes that layout for readers; where it and a case
disagree, the case decides.

## What may change

Only blanks, line ends, semicolons and commas change, and a comma or a
semicolon only where the program means the same without it or with it. Words,
literals, comments and their order stay. A byte order mark stays. A file in
which the parser finds any error, or whose bytes are not UTF-8, stays as it is.

## Lines

- A level is two blanks. Tabs and any other indentation are replaced.
- A line ends with a line feed alone; a carriage return before it goes. No line
  ends with a blank or a tab.
- A file ends with exactly one line end. A file of nothing but white space
  becomes an empty file.
- A line has at most 100 characters. Unicode scalar values are counted, so a
  wide character counts as one and a combining mark counts too. Comments count.
- A line is longer only when it holds nothing that may be broken: a long
  string, a long type with arguments in `< >`, a long row of patterns, a row
  of calls in an arm whose brackets are all empty, a long line of markup.

## Empty lines

One empty line between two declarations, statements, members, arms or elements
stays, and several become one. None is added. Empty lines after an opening
brace, before a closing one and around the whole file go, and so do those
between entries that end up on one line. Beside words in markup every empty
line stays.

## Blanks

- One blank stands on each side of an operator between two operands, of the
  signs that assign, of `=>` and of `->`; one after a comma and after a colon;
  one before an opening brace and one inside each brace that holds something,
  `.{ }` included; and one between the parts of a header:
  `get "/tides/{day}" (day: int) with { public: true } { day }`.
- None stands around `..`, `..<`, `.` and `?.`; after a `-` or `!` that begins
  an operand, or after `...`; before a comma, a colon or a `?`; before the
  brackets of a call, an index or a refined type; or inside `( )`, `[ ]` and
  `< >`.
- Pairs with nothing in them are `{}`, `()` and `[]`.
- Signs, types and comments are never lined up in columns.
- A `?` keeps one blank before a `.{` that follows it, because the two would
  otherwise be read as `?.` and a brace. For the same reason a `..` keeps one
  before a dot or a tag that follows it.

## Braces

A pair of braces is either on one line or broken. It is broken when

- its author began a new line directly after the opening brace, or, for a
  block argument with parameters, directly after the arrow of the parameters;
- it holds a comment;
- it holds two or more statements, or, in a group or a client, two or more
  members; or
- it does not fit on the line, counting what stands directly behind it.

Otherwise it is on one line, wherever else its author had line ends. Outside
markup no other line end of the author's has any influence on the layout. Two
statements never share a line, while fields, cases, columns, entries and arms do
when the pair is on one line. Braces around a broken pair of braces are broken
too, whatever the reason was. Parentheses, square brackets, operators and tags
around a pair that only its author's line end keeps broken take no notice of it:
whether they are too long is judged with that pair written on one line.

On one line, entries are parted by a comma and a blank, with no comma after the
last. In a broken pair every entry has a line of its own, one level deeper, and
the closing brace has a line of its own too. The parameters of a block argument
stay beside its brace: `words.map { word =>`.

```ryo
type Mast { height: int, sails: int }

type Ship {
  name: str
  mast: Mast
}
```

`else` and `catch` go on on the line of the brace that closes before them. An
empty pair whose author began a new line in it closes up to `{}`. So does a
block argument that has parameters and nothing else, `{ low, high => }`; where
it does not fit, something before it on the line is broken.

## Round and square brackets

`( )` and `[ ]`, and the braces that list the names of a `use`, of a binding or
of a record pattern, have commas between their entries when broken as well,
with one after the last wherever the grammar permits it. It does not in the
arguments of a refined type, in the parameters of a function type, in `index`
and `unique`, and in the bindings and patterns that take a list apart.

Round and square brackets are broken for want of room, or because a pair inside
them needs several lines for one of the last three reasons above and no call can
stay closed around it; never because their author broke them. If several stand
on one line, the outer ones are broken first, and the inner ones only if they
still do not fit. Of brackets beside each other, one that fits up to the next
place where a line can end stays whole, and a later one is broken.

The header of a function goes the other way: its parameters are broken before
the type of its result. They stay whole if the line has room for the whole
header with the brace of the body; for a function of a client, with its path and
the brace of its options. A result with brackets is broken itself in two cases:
if it would be too wide even behind the bracket that closes broken parameters,
and if its author's line end or a comment keeps it broken. The parameters then
need room only as far as its first bracket. Brackets with nothing in them are
not broken.

A call does not break its own brackets when its last argument ends with a
broken pair of any kind, provided the line has room for everything up to where
that pair opens:

```ryo
xs.fold(0, (sum, x) => {
  let twice = x * 2
  sum + twice
})
```

If the part before it does not fit, or holds a string of several lines, each
argument has a line of its own. A string of several lines does not by itself
break the brackets or the tag it stands in.

An earlier argument may be broken as well, though only by its author. If such a
call fits when that argument is written on one line, nothing else in it breaks.
If it does not, the last pair decides, which now begins near the left end of a
line. Where it fits there, with the closing bracket of the call, it stays whole
and the brackets of the call are broken. Where it does not fit, or its author
broke it too, the call stays closed and the last pair is broken.

## Commas and semicolons that stay

Semicolons at line ends go, and so do commas between the entries of broken
braces, except where the program would change:

- A record on lines of its own whose first entry is a name alone has a comma
  after that name. Without it the braces would be a block. On one line such a
  record is `{ size }`.
- A block on one line that holds one name alone is written `{ size; }`, unless
  it is the body of something, as after a condition, where it cannot be taken
  for a record.
- A block without a statement is `{ ; }`, since `{}` is a record. An empty body
  is `{}`.
- A block argument may begin with a function that has a name or a wildcard and no
  brackets before its arrow. It keeps a semicolon in front of that function,
  `{ ; n => n + 1 }`, or `n` would be the parameter of the block. In front of
  `(n) => n + 1`, and before the first statement of any other block, it goes.
- A comma or semicolon stays where its line and the one below would otherwise be
  read as one: if the line below starts with `else`, `catch` or a dot, or if the
  upper one stops at a name such as `in` that is also an operator.

## Long lines

A line that is too long is broken in these places, each one level deeper than
the line it belongs to:

- A row of calls is broken before each `.`, `?.` or `.{` that follows a call, a
  block argument or a projection. What follows a name or a field stays beside
  it.
- An expression with operators is broken at those that bind loosest, and at all
  of that level together: before `??`, `&&` and `||`, and after every other
  operator. What they join is broken further only if it does not fit.
- The `else` of a `require` goes to the next line.

```ryo
let ready = crew_is_complete && tide_is_high && papers_are_signed
  || tide_is_high && !papers_are_signed
```

Nothing is broken after `=`, `=>` or `return`, at a `catch`, at the bars between
patterns, or inside `< >`; the brackets that follow are broken instead.

In the arms of `match` and `catch`, operators are broken as anywhere else, in
the condition of an arm as in its value, and each new line stands two blanks
deeper than the arm. A row of calls is not broken before its dots there, because
a line that begins with a dot is the next arm. Only brackets that hold something
are broken in such a row; a row without any stays too long. Within brackets, a
row in an arm is broken like any other.

Braces that follow a condition or a value broken at its operators are indented
from the statement and not from the operators: their lines by one level, the
closing brace not at all.

## Comments

A comment stays between the two words or signs it stood between, and its text
does not change. After code it stands one blank behind it. With a line to itself
it is indented like the code below it. If a closing brace or bracket is next, it
stands on the level of the entries, even where the last entry has lines that are
deeper. A comment that ends in the middle of an expression leaves the rest one
level deeper. An entry's comma goes before a comment that follows the entry; if
the author's comma came after the comment, it has a line of its own.

A documentation comment loses the blanks at the ends of its lines. One that
describes nothing, because a semicolon parts it from the declaration below, gets
an empty line after it when the semicolon goes.

## Literals

Every literal stays as it was written: the form of a number, the text of a
string and the code in its holes, and patterns, schedules, commands and
statements for a database. The lines of a literal of several lines are not
indented again, and keep their carriage returns and their blanks.

## Markup

Line ends mean something in markup, so none is added or taken away between
the children of an element, however long a line is. Each line is indented by one
level for each element, hole and brace it stands in, and the blanks inside a
line of text stay.

- A start tag is on one line if it fits, wherever its author broke it between its
  attributes. Otherwise every attribute is on its own line and the `>` or `/>` on
  another; text that followed the tag directly follows it still. A tag is not
  broken because the text behind it is too long.
- The `=` of an attribute touches its name and its value, and one blank stands
  before `/>`.
- The braces of a hole touch what they hold, unless the author began a new line
  right behind the first or right before the last of them. Such a line end stays,
  between tags and in an attribute, and what the hole holds is one level deeper
  than its braces. A start tag with such a hole is broken, even if it would fit:

```ryo
<input
  name="harbour"
  value={
    word
  }
>
```

- The body of a loop, a condition or a `match` that begins directly behind a
  hole's brace is two levels deeper than its line, and so are the arguments of a
  call there that is broken. Whatever closes them is not deeper than that line:

```ryo
<ul>
  {for name in names {
      <li>{name}</li>
  }}
</ul>
```

- Code that goes on below a comment in a hole is two levels deeper than the line
  of the hole.
- Nothing changes between the tags of `pre` and `textarea`, nor in the text of
  `script`, `style` and of comments; their carriage returns stay as well.

## How a case is built

Each case is a directory `<group>/<case>/`. Its `package/` holds a program as
somebody might have typed it, and `layout/` holds the same files, under the same
paths, as `ryo fmt` leaves them. `case.toml` is of the kind `accept`: the program
must check without an error, and so must the one in `layout/`. Its title says in
one sentence what the case is about; everything else in the program is laid out
plainly, so that a failing case points at one rule. Formatting `package/` must
give `layout/`, byte for byte, and formatting `layout/` must change nothing.
Some cases have the same files on both sides: they fix what is to be left alone.
The bytes matter in all of them, so an editor must not trim blanks, change line
ends or remove a byte order mark there. Every layout was worked out by hand from
the description above. A new case should be too: write the program, write what
it ought to become, and only then run the formatter.
