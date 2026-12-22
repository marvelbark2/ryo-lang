prelude markup_types

# Markup taken on trust (§14.3). T-WR-04 binds it.

# A handle: it goes into markup and nowhere else, and §24.2 and §24.3 have no
# row for it (SFI-76).
/// Text that goes into a page as it is. `raw` makes it.
type Raw
    kind handle
    native std_markup_types_raw
