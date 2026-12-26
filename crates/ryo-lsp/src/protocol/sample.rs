//! Texts for the tests of this module.

use ryo_base::{Encoding, FileId, SourceDb};
use ryo_syntax::parse::decl;
use ryo_syntax::tree::SyntaxNode;

use super::position::Lines;

/// A program with every declaration and every bracket. Nothing is wrong in it.
pub(super) const PROGRAM: &str = r#"// What a harbour has,
// and who comes to it.
use clock
use ships.{
  Ship,
  berth_of,
}

use tides

/// How long a day is.
let day = 24h
context master: bool { req.header("x-master") != null }

/// A berth,
/// and what lies there.
pub type Berth {
  ...Place
  number: int(1..80)
  match: str? = null
  require number > 0 else "a berth has a number"
}
type Names = [str]
enum Slot {
  free,
  taken(ship: Ship, days: int),
}
error Full(berth: int) -> 409
table Visit {
  ship: str(1..80) unique
  days: int = 1
  index(ship, days)
  unique(ship)
  policy read = true
  require days > 0 else "no"
}

fn wait(names: [str], first: int) -> int {
  // One by one.
  let all = names
    .filter(name => name.len() > 1)
    .map(name => {
      name.trim()
    })
  match first {
    1 => all[
      0
    ].len()
    _ => { 2 }
  }
}
fn Page(names: [str]) -> html {
  <>
    <ul class="names">
      {for name in names {
        <li>{name}</li>
      }}
    </ul>
    <br />
  </>
}

get "/posts/{id}" (id: int) { id }
group "/admin" with { public: true } {
  require master else Unauthorized()
  get "/ships" { 3 }
  group {
    // Those of today.
    post "/ships" { 4 }
  }
}
job sweep(day: int) { log.info("é {day}") }
on ships.Paid(paid) {
  log.info("\u{1F600}")
}
client weather with { base: "https://weather.example" } {
  fn at(place: str) -> str = get "/{place}"
}
test "a \"day\" is long" {
  expect(day > 1h)
}
"#;

/// A text as the requests see it.
pub(super) struct Parsed {
    sources: SourceDb,
    file: FileId,
    pub(super) root: SyntaxNode,
    pub(super) errors: usize,
}

impl Parsed {
    pub(super) fn new(text: &str) -> Parsed {
        let mut sources = SourceDb::new();
        let file = sources.add("a.ryo", text).expect("one file");
        let parse = decl::parse(sources.file(file).text(), file);
        Parsed {
            root: SyntaxNode::new_root(parse.tree),
            errors: parse.diagnostics.len(),
            sources,
            file,
        }
    }

    pub(super) fn text(&self) -> &str {
        self.sources.file(self.file).text()
    }

    pub(super) fn lines(&self) -> Lines<'_> {
        Lines::new(self.sources.file(self.file), true, Encoding::Utf16)
    }
}

/// [`PROGRAM`] with a few pieces put in, taken out or doubled.
pub(super) fn damaged() -> impl proptest::strategy::Strategy<Value = String> {
    use proptest::prelude::*;
    let pieces = [
        "{",
        "}",
        "(",
        ")",
        "[",
        "]",
        ".{",
        "<",
        "</",
        ">",
        "<a>",
        "</a>",
        "<>",
        "</>",
        "\"",
        "'",
        "\n",
        "\r",
        "\r\n",
        "//",
        "///",
        "// x\n",
        "/// x\n",
        "use a\n",
        "group {\n",
        "get ",
        "type",
        "fn",
        "on",
        "\u{feff}",
        "\u{1F600}",
        ",",
        ";",
        ".",
        "=",
        "=>",
        "",
    ];
    let place = any::<prop::sample::Index>();
    let one = (place, 0usize..40, prop::sample::select(pieces.to_vec()));
    prop::collection::vec(one, 1..12).prop_map(|changes| {
        let mut text = PROGRAM.to_owned();
        for (at, length, piece) in changes {
            let start = text.floor_char_boundary(at.index(text.len() + 1));
            // Half of them take nothing away.
            let end = start + length.saturating_sub(20);
            let end = text.floor_char_boundary(end.min(text.len())).max(start);
            text.replace_range(start..end, piece);
        }
        text
    })
}

#[test]
fn the_program_has_no_mistake() {
    assert_eq!(Parsed::new(PROGRAM).errors, 0);
}
