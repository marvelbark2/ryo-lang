prelude client_types

# Credentials for calls to other services (§23.2). T-OT-01 binds the type.

# A handle: it is only given to the option `auth` of a client (SFI-76). Native:
# it holds a secret, and §23.2 gives the functions that build one and no
# fields.
/// How a client says who is calling.
type Auth
    kind handle
    native std_client_types_auth
