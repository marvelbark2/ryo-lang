prelude asset_types

# Addresses inside the application (§13.5). T-HT-05 binds the type; its body is
# made of the runtime's own types, because functions of several crates yield it.

# Data: §13.5(7) encodes it, and §24.2 and §24.3 have a row for it (SFI-76).
# Native and not a record or an alias: text must not pass for an address
# (§14.3), and a record could be built without the check.
/// A place in this application: a path from `/`, with or without a query.
type Path
    kind data
    native std_asset_types_path
