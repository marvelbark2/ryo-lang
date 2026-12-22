prelude form_types

# Submitted forms (§15.2). T-WR-06 binds the type.

# §15.2 calls it data, and §6.1(3) does not count it among the data that cannot
# be encoded (SFI-76). SFI-172: what an encoder writes for one, since §24.3 has
# no row for it.
/// What was sent for a record type `T`, right or wrong, with the messages for
/// each field.
type Form<T>
    kind data
    native std_form_types_form
