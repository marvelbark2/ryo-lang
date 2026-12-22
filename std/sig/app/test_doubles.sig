prelude test_doubles

# Standing in for other services in a test (§29.6(4)). T-TL-09 binds it.

# §29.6(4) writes the block without a name; `body` is the manifest's. Both
# parameters have the type `F`, so the block's parameters get their types from
# `f` (D-57(2)). That `f` is a function of a `client` is a pass of T-TL-09
# (SFI-79).
/// Has the block answer in place of a service until the test is over. It gets
/// the arguments of each call, and what it yields or throws is what the caller
/// sees.
fn stub<F>(f: F, body: F) -> void
    effects none
    errors none
    marks test
    native std_test_doubles_stub
