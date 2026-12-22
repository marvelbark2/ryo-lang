prelude config_types

# Addresses anywhere (§13.5). T-TL-06 binds the type; its body is made of the
# runtime's own types, because functions of several crates yield it.

# Data, and native, for the reasons given at Path (`asset_types.sig`).
/// A whole address. Its scheme is one of `http`, `https`, `mailto` and `tel`.
type Url
    kind data
    native std_config_types_url
