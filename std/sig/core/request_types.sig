prelude request_types

# The request, and which other origins may call (§12.7, §12.13). T-WR-02 binds
# both.

# A handle: nothing compares, encodes, stores or keys one (SFI-76).
/// The request that a turn answers. `req` names it (§12.7).
type Request
    kind handle
    native std_request_types_request

# A handle: it is only given to the option `cors` (SFI-76). What §29.3(6) writes
# of one is the arguments in the source, not the value. Native: §26.9 gives the
# functions that build one and no fields, and a record could be built past them.
/// The origins, methods and headers that a route admits from other sites
/// (§12.13).
type Cors
    kind handle
    native std_request_types_cors
