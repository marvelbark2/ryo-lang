use crate::core::error::SemanticError;
use crate::core::span::Span;

// ── ANSI helpers ──────────────────────────────────────────────────────────
const RED: &str = "\x1b[1;31m";
const CYAN: &str = "\x1b[1;36m";
const BOLD: &str = "\x1b[1m";
const DIM: &str = "\x1b[2m";
const YELLOW: &str = "\x1b[1;33m";
const RESET: &str = "\x1b[0m";

/// Print a diagnostic with source context.
///
/// Example output (with ANSI colors):
///
///   error: Use of undefined variable 'foo'
///    --> app.ryo:12
///     |
///  12 | return foo + 1
///     |        ^^^
///     |
///     = hint: Did you forget to declare 'foo' with let?
///
pub fn print_diagnostic(filename: &str, source: &str, span: Span, message: &str, kind: &str) {
    print_diagnostic_full(filename, source, span, message, kind, None);
}

/// Print a semantic error with pretty formatting, given the source and filename.
pub fn print_semantic_error(filename: &str, source: &str, err: &SemanticError) {
    let hint = hint_for_semantic_error(err);
    print_diagnostic_full(
        filename,
        source,
        err.span,
        &err.message,
        &format!("{:?}", err.code),
        hint.as_deref(),
    );
}

/// Core diagnostic renderer with optional hint.
pub fn print_diagnostic_full(
    filename: &str,
    source: &str,
    span: Span,
    message: &str,
    kind: &str,
    hint: Option<&str>,
) {
    let (line_no, line_start, line_end) = locate_line(source, span.start);
    let line = &source[line_start..line_end];
    let gutter_width = format!("{}", line_no).len().max(4);

    // Error header
    eprintln!("{RED}error[{kind}]{RESET}{BOLD}: {message}{RESET}");

    // File location
    eprintln!(
        "{:>gutter_width$}{CYAN} --> {RESET}{filename}:{line_no}",
        "",
        gutter_width = gutter_width
    );

    // Empty gutter line
    eprintln!(
        "{CYAN}{:>gutter_width$} |{RESET}",
        "",
        gutter_width = gutter_width
    );

    // Source line
    eprintln!(
        "{CYAN}{:>gutter_width$} | {RESET}{line}",
        line_no,
        gutter_width = gutter_width
    );

    // Caret underline
    let underline_start = span.start.saturating_sub(line_start);
    let underline_len = (span.end - span.start).max(1);

    let mut carets = String::new();
    for _ in 0..underline_start {
        carets.push(' ');
    }
    for _ in 0..underline_len {
        carets.push('^');
    }

    eprintln!(
        "{CYAN}{:>gutter_width$} | {RESET}{RED}{carets}{RESET}",
        "",
        gutter_width = gutter_width
    );

    // Hint (if provided)
    if let Some(hint) = hint {
        eprintln!(
            "{CYAN}{:>gutter_width$} |{RESET}",
            "",
            gutter_width = gutter_width
        );
        eprintln!(
            "{:>gutter_width$} {DIM}= {YELLOW}hint{RESET}{DIM}: {hint}{RESET}",
            "",
            gutter_width = gutter_width
        );
    }

    eprintln!();
}

/// Generate context-aware hints for semantic errors.
fn hint_for_semantic_error(err: &SemanticError) -> Option<String> {
    use crate::core::error::SemanticErrorCode::*;
    match err.code {
        ImmutableState => Some(
            "state is frozen after server startup. For mutable shared data, use a database or thread-safe types (AtomicInt, SharedMap)".into(),
        ),
        FunctionInMap => Some(
            "maps are pure data — extract the logic into a top-level fn and call it directly".into(),
        ),
        FunctionInList => Some(
            "lists are pure data — use a top-level fn and call it via a lambda in pipelines".into(),
        ),
        FunctionInStruct => Some(
            "structs are pure data — declare methods outside the struct with receiver syntax: fn (self: Type) method() { ... }".into(),
        ),
        FunctionAsLetBinding => Some(
            "lambdas cannot be stored in variables. Extract to a top-level fn and call it directly, or use inline: list.map(x => expr)".into(),
        ),
        UndefinedVariable => None,
        DuplicateVariable => None,
        ReturnOutsideFunction => Some("return can only be used inside fn or route bodies".into()),
        InvalidServerShape => None,
        TooManyLocals => Some("consider breaking this function into smaller functions".into()),
        InvalidAssignmentTarget => None,
        IllegalParallelDependency => Some(
            "parallel tasks run concurrently — each task can only read values from the parent scope, not from sibling tasks".into(),
        ),
        InterfaceComplianceError => None,
        InvalidBodyOnGet => Some(
            "GET requests have no body. Use query parameters or path params instead".into(),
        ),
        StoreRuleViolation => Some(
            "stores are pure computation — they cannot call other stores, perform I/O, or access databases".into(),
        ),
        UndefinedTypeMember => Some(
            "check the type declaration for the list of valid fields".into(),
        ),
        BareStoreName => Some(
            "access state variables through the 'state' object: state.counter, state.users, etc.".into(),
        ),
        MissingReqParam => Some(
            "declare a (req) param on the route: `get \"/path\" (req) { req.body }`, or use a typed annotation: `post \"/path\" body: TypeName { body.field }`.".into(),
        ),
        EmitOutsideSse => Some(
            "SSE emission only works in routes declared with the 'sse' modifier: `get sse \"/stream\" { emit value }`.".into(),
        ),
        UncaughtThrowable => Some(
            "wrap throwable calls with `catch(err) => ...` (or `catch(err) { ... }`) before returning from routes/handlers.".into(),
        ),
    }
}

/// Returns (line_number, line_start_index, line_end_index)
fn locate_line(source: &str, index: usize) -> (usize, usize, usize) {
    let mut line_no = 1;
    let mut line_start = 0;

    for (i, ch) in source.char_indices() {
        if i >= index {
            break;
        }
        if ch == '\n' {
            line_no += 1;
            line_start = i + 1;
        }
    }

    let mut line_end = source.len();
    for (i, ch) in source[line_start..].char_indices() {
        if ch == '\n' {
            line_end = line_start + i;
            break;
        }
    }

    (line_no, line_start, line_end)
}
