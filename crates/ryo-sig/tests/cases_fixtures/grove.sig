# Invented fixture: the part of the prelude that holds the orchard's types
# and the function of a type, which a module may not hold (README
# section 4). Moved here from orchard.sig by the implementer.
prelude grove

fn Tree.plant(kind: str, at: { row: int, col: int }) -> Tree
    effects db.read, db.write, emit, publish, net.read, net.idem, net.write, state.read, state.write, time, fs.read, fs.write, sh, env
    errors Rooted
    native orchard_tree_plant
type Tree = { kind: str, age: int(0..), fruit: [Fruit]? }
type Basket<T, Size>
    kind data
    native grove_basket

type Fruit
    kind data noencode
    native orchard_fruit

# Trailing comment.
