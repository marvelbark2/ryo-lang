# Invented fixture: a prelude part.
prelude garden
fn sow(seed: Seed, depth: decimal(0.0..1.0) = 0.5) -> void
    effects db.write
    errors none
    native garden_sow
fn sow(seeds: [Seed]) -> void
    effects db.write
    errors none
    native garden_sow_many
fn Seed.sprout(s: Seed) -> Seedling
    effects none
    errors Dormant
    prelude
type Seed
    kind handle
    native garden_seed
type Seedling = { height: decimal, leaves: int }
