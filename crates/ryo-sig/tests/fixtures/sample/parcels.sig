# A sample part of the prelude for the round-trip test: the type that the
# sample module `std.http` uses, since a module holds no type (README
# section 4). Invented, like the module.
prelude parcels

type Parcel = { weight: int, labels: [str], content: bytes, sender: str? }
