# Invented fixture: an orchard (not part of the library).
#
# Nothing here comes from the specification. Ünïcödé in a comment is fine.

module std.orchard

# Picking.
fn pick(tree: Tree, count: int = 1) -> [Fruit]
    effects db.read, time
    errors Bruised, Fallen10, Fallen2
    native orchard_pick

fn label(tree: Tree, text: str = "# not a comment {x} ü") -> str
    effects none
    errors none
    prelude
fn first<T>(rows: [T], keep: (T) -> bool) -> T?
    effects none
    errors none
    native orchard_first

# A function that yields nothing: its result is written all the same.
fn rest() -> void
    effects none
    errors none
    native orchard_rest

# Trailing comment.

