prelude test_response

# What a test gets back from a request (§29.6(4)). T-CF-04 binds it.

# A handle: nothing compares, encodes, stores or keys one; tests compare what
# its members give (SFI-76). Native: §29.6(4) gives it functions beside the
# members, and no program builds one.
/// The answer to a request that a test made.
type TestResponse
    kind handle
    native std_test_response_test_response

/// The status, such as 200.
fn status(r: TestResponse) -> int
    effects none
    errors none
    marks member test
    native std_test_response_status

# SFI-185: how the names are written, and which value stands for a header that
# was sent twice, such as `set-cookie`. §29.6(4) gives a map with one text for
# each. The names are in lower case, and the first value counts.
/// The headers by name.
fn headers(r: TestResponse) -> map<str, str>
    effects none
    errors none
    marks member test
    native std_test_response_headers

/// The bytes of the answer, whatever they stand for.
fn body(r: TestResponse) -> bytes
    effects none
    errors none
    marks member test
    native std_test_response_body

# SF-12: a body that is not UTF-8.
/// The answer as text, for a page or plain text.
fn text(r: TestResponse) -> str
    effects none
    errors none
    marks test
    native std_test_response_text

# SF-12: a body that is not JSON. SFI-84: the name is also the word of a type.
/// The answer read as JSON, for a route that yields data.
fn json(r: TestResponse) -> json
    effects none
    errors none
    marks test
    native std_test_response_json
