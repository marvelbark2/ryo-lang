prelude middleware_types

# Rate limits (§12.14). T-WR-05 binds the type.

# A handle: it holds the function that yields a caller's key, and is only given
# to the option `rate_limit` (§6.1, SFI-76). What §29.3(6) writes of one is the
# arguments in the source, not the value. Native: §26.9 gives `rate` to build
# one and no fields.
/// How many requests a caller may make in a stretch of time (§12.14).
type Rate
    kind handle
    native std_middleware_types_rate
