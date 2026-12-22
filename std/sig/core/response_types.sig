prelude response_types

# Responses and what goes with them (§13, §12.9). T-WR-03 binds these types.

# A handle: its body may be a stream, which is one, and nothing compares,
# encodes, stores or keys it (§13.2, §6.1, SFI-76).
/// An answer to a request: a status, headers and a body (§13.2).
type Response
    kind handle
    native std_response_types_response

# A handle: it is only given to the option `cache` (SFI-76). What §29.3(6)
# writes of one is the arguments in the source, not the value. §13.7 gives it no
# fields.
/// How long a response may be kept, and by whom (§13.7).
type CachePolicy
    kind handle
    native std_response_types_cache_policy

# A handle: §12.4 reads it from the query and nothing compares, encodes or
# stores it, nor does §24.2 give it a text form (SFI-76).
/// Proof that the caller came by a link the application signed for this path. A
/// route asks for it with a parameter of this type (§12.9).
type LinkToken
    kind handle
    native std_response_types_link_token
