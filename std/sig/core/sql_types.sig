prelude sql_types

# Statements written as SQL, and other databases (§20). T-DA-08 binds both.

# A handle: it is run, or becomes part of another statement, and nothing
# compares, encodes, stores or keys it (§20.1, §20.2, SFI-76).
/// A statement written `sql"…"`, with the values that go with it.
type Sql
    kind handle
    native std_sql_types_sql

# §6.1 names a database that `db.open` opened among the handles.
/// The connections to a database other than the application's own (§20.6).
type Database
    kind handle
    native std_sql_types_database
