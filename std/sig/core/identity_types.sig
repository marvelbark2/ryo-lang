prelude identity_types

# Who the caller is (§26.10). T-DR-07 binds both.

# Data that no encoder takes: §6.1(3) names it, and §17.2 stores it.
/// The hash of a password, with what is needed to check one against it. A table
/// may keep it; nothing else that leaves the program may.
type Password
    kind data noencode
    native std_identity_types_password

# A handle: `auth.sessions` makes it for a top-level `let`, and nothing
# compares, encodes, stores or keys it (§26.10(2), SFI-76).
/// The sessions of an application whose users are rows of the table `U`.
type Sessions<U>
    kind handle
    native std_identity_types_sessions
