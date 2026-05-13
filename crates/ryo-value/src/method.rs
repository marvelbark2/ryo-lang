// ─── Value Method Registry ──────────────────────────────────────────────────
//
// Single source of truth for every value method in Ryo.
//
// Each data type has an enum whose variants carry metadata:
//   name, arity, doc string, signature, return type, mutating flag.
//
// Consumers:
//   - value_methods.rs  → dispatch + arity validation
//   - resolver.rs       → mutation guard on state variables
//   - lsp/server.rs     → completions, hover, signatures, type inference
//
// To add a new method:
//   1. Add a variant to the right enum below.
//   2. Fill in ALL metadata fields.
//   3. Add the execution arm in value_methods.rs.
//   That's it — resolver + LSP pick it up automatically.
// ────────────────────────────────────────────────────────────────────────────

// ─── Macro ──────────────────────────────────────────────────────────────────
//
// Generates the enum, ALL constant, and accessor methods from a table.

macro_rules! define_methods {
    (
        $(#[$enum_meta:meta])*
        $Enum:ident {
            $(
                $Variant:ident => {
                    name: $name:expr,
                    arity: ($min:expr, $max:expr),
                    mutating: $mutating:expr,
                    doc: $doc:expr,
                    sig: $sig:expr,
                    ret: $ret:expr $(,)?
                }
            ),+ $(,)?
        }
    ) => {
        $(#[$enum_meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $Enum {
            $( $Variant, )+
        }

        impl $Enum {
            /// Every variant, in declaration order.
            pub const ALL: &[Self] = &[ $( Self::$Variant, )+ ];

            /// Parse a method name string into the enum.
            pub fn from_name(s: &str) -> Option<Self> {
                match s {
                    $( $name => Some(Self::$Variant), )+
                    _ => None,
                }
            }

            /// The method name as it appears in Ryo source code.
            pub fn name(self) -> &'static str {
                match self {
                    $( Self::$Variant => $name, )+
                }
            }

            /// (min_args, max_args). Equal values mean exact arity.
            pub fn arity(self) -> (usize, usize) {
                match self {
                    $( Self::$Variant => ($min, $max), )+
                }
            }

            /// Whether this method mutates the receiver in place.
            pub fn is_mutating(self) -> bool {
                match self {
                    $( Self::$Variant => $mutating, )+
                }
            }

            /// Short description for LSP completions / hover.
            pub fn doc(self) -> &'static str {
                match self {
                    $( Self::$Variant => $doc, )+
                }
            }

            /// Human-readable signature for LSP signature help.
            pub fn signature(self) -> &'static str {
                match self {
                    $( Self::$Variant => $sig, )+
                }
            }

            /// Return type hint for LSP type inference.
            pub fn return_type(self) -> &'static str {
                match self {
                    $( Self::$Variant => $ret, )+
                }
            }
        }
    };
}

// ═════════════════════════════════════════════════════════════════════════════
// String methods
// ═════════════════════════════════════════════════════════════════════════════

define_methods! {
    /// Methods available on `string` values.
    StrMethod {
        Len => {
            name: "len",
            arity: (0, 0),
            mutating: false,
            doc: "String length → number",
            sig: "len()",
            ret: "number",
        },
        IsEmpty => {
            name: "is_empty",
            arity: (0, 0),
            mutating: false,
            doc: "Check if empty → bool",
            sig: "is_empty()",
            ret: "bool",
        },
        Contains => {
            name: "contains",
            arity: (1, 1),
            mutating: false,
            doc: "Check if contains substring → bool",
            sig: "contains(sub)",
            ret: "bool",
        },
        StartsWith => {
            name: "starts_with",
            arity: (1, 1),
            mutating: false,
            doc: "Check prefix → bool",
            sig: "starts_with(prefix)",
            ret: "bool",
        },
        EndsWith => {
            name: "ends_with",
            arity: (1, 1),
            mutating: false,
            doc: "Check suffix → bool",
            sig: "ends_with(suffix)",
            ret: "bool",
        },
        Trim => {
            name: "trim",
            arity: (0, 0),
            mutating: false,
            doc: "Trim whitespace → string",
            sig: "trim()",
            ret: "string",
        },
        ToUpper => {
            name: "to_upper",
            arity: (0, 0),
            mutating: false,
            doc: "Uppercase → string",
            sig: "to_upper()",
            ret: "string",
        },
        ToLower => {
            name: "to_lower",
            arity: (0, 0),
            mutating: false,
            doc: "Lowercase → string",
            sig: "to_lower()",
            ret: "string",
        },
        Split => {
            name: "split",
            arity: (1, 1),
            mutating: false,
            doc: "Split by separator → [string]",
            sig: "split(delim)",
            ret: "array",
        },
        SplitOnce => {
            name: "split_once",
            arity: (1, 1),
            mutating: false,
            doc: "Split once by separator → [left, right] | null",
            sig: "split_once(delim)",
            ret: "array | null",
        },
        Replace => {
            name: "replace",
            arity: (2, 2),
            mutating: false,
            doc: "Replace occurrences → string",
            sig: "replace(from, to)",
            ret: "string",
        },
        Slice => {
            name: "slice",
            arity: (1, 2),
            mutating: false,
            doc: "Substring → string",
            sig: "slice(start, end?)",
            ret: "string",
        },
        IndexOf => {
            name: "index_of",
            arity: (1, 1),
            mutating: false,
            doc: "Index of substring → number | null",
            sig: "index_of(sub)",
            ret: "number",
        },
        ToInt => {
            name: "to_int",
            arity: (0, 0),
            mutating: false,
            doc: "Parse to integer → number",
            sig: "to_int()",
            ret: "number",
        },
        ToFloat => {
            name: "to_float",
            arity: (0, 0),
            mutating: false,
            doc: "Parse to float → number",
            sig: "to_float()",
            ret: "number",
        },
        Chars => {
            name: "chars",
            arity: (0, 0),
            mutating: false,
            doc: "Characters → [string]",
            sig: "chars()",
            ret: "array",
        },
        Lt => {
            name: "lt",
            arity: (1, 1),
            mutating: false,
            doc: "Lexicographic less-than → bool",
            sig: "lt(other)",
            ret: "bool",
        },
        Lte => {
            name: "lte",
            arity: (1, 1),
            mutating: false,
            doc: "Lexicographic less-than-or-equal → bool",
            sig: "lte(other)",
            ret: "bool",
        },
        Gt => {
            name: "gt",
            arity: (1, 1),
            mutating: false,
            doc: "Lexicographic greater-than → bool",
            sig: "gt(other)",
            ret: "bool",
        },
        Gte => {
            name: "gte",
            arity: (1, 1),
            mutating: false,
            doc: "Lexicographic greater-than-or-equal → bool",
            sig: "gte(other)",
            ret: "bool",
        },
        Eq => {
            name: "eq",
            arity: (1, 1),
            mutating: false,
            doc: "String equality → bool",
            sig: "eq(other)",
            ret: "bool",
        },
    }
}

// ═════════════════════════════════════════════════════════════════════════════
// List methods
// ═════════════════════════════════════════════════════════════════════════════

define_methods! {
    /// Methods available on `list` (array) values.
    ListMethod {
        // ── Read-only ───────────────────────────────────────────────────
        Len => {
            name: "len",
            arity: (0, 0),
            mutating: false,
            doc: "Array length → number",
            sig: "len()",
            ret: "number",
        },
        IsEmpty => {
            name: "is_empty",
            arity: (0, 0),
            mutating: false,
            doc: "Check if empty → bool",
            sig: "is_empty()",
            ret: "bool",
        },
        First => {
            name: "first",
            arity: (0, 0),
            mutating: false,
            doc: "First element → T | null",
            sig: "first()",
            ret: "any",
        },
        Last => {
            name: "last",
            arity: (0, 0),
            mutating: false,
            doc: "Last element → T | null",
            sig: "last()",
            ret: "any",
        },
        Contains => {
            name: "contains",
            arity: (1, 1),
            mutating: false,
            doc: "Has item → bool",
            sig: "contains(value)",
            ret: "bool",
        },
        Reverse => {
            name: "reverse",
            arity: (0, 0),
            mutating: false,
            doc: "Reverse → [T]",
            sig: "reverse()",
            ret: "array",
        },
        Slice => {
            name: "slice",
            arity: (1, 2),
            mutating: false,
            doc: "Sub-array → [T]",
            sig: "slice(start, end?)",
            ret: "array",
        },
        Join => {
            name: "join",
            arity: (1, 1),
            mutating: false,
            doc: "Join to string → string",
            sig: "join(sep)",
            ret: "string",
        },
        IndexOf => {
            name: "index_of",
            arity: (1, 1),
            mutating: false,
            doc: "Index of item → number | null",
            sig: "index_of(value)",
            ret: "number",
        },
        Flat => {
            name: "flat",
            arity: (0, 0),
            mutating: false,
            doc: "Flatten one level → [T]",
            sig: "flat()",
            ret: "array",
        },
        Remove => {
            name: "remove",
            arity: (1, 1),
            mutating: false,
            doc: "Remove matching items → [T]",
            sig: "remove(value)",
            ret: "array",
        },
        Pop => {
            name: "pop",
            arity: (0, 0),
            mutating: false,
            doc: "Split last → [[rest], last]",
            sig: "pop()",
            ret: "array",
        },
        // ── Mutating ────────────────────────────────────────────────────
        Push => {
            name: "push",
            arity: (1, 1),
            mutating: true,
            doc: "Append item (mutates) → null",
            sig: "push(item)",
            ret: "null",
        },
        Set => {
            name: "set",
            arity: (2, 2),
            mutating: true,
            doc: "Set at index (mutates) → null",
            sig: "set(index, value)",
            ret: "null",
        },

        Clear => {
            name: "clear",
            arity: (0, 0),
            mutating: true,
            doc: "Clear all items (mutates) → null",
            sig: "clear()",
            ret: "null",
        },
    }
}

// ═════════════════════════════════════════════════════════════════════════════
// Map methods
// ═════════════════════════════════════════════════════════════════════════════

define_methods! {
    /// Methods available on `map` (object) values.
    MapMethod {
        // ── Read-only ───────────────────────────────────────────────────
        Len => {
            name: "len",
            arity: (0, 0),
            mutating: false,
            doc: "Number of entries → number",
            sig: "len()",
            ret: "number",
        },
        IsEmpty => {
            name: "is_empty",
            arity: (0, 0),
            mutating: false,
            doc: "Check if empty → bool",
            sig: "is_empty()",
            ret: "bool",
        },
        Keys => {
            name: "keys",
            arity: (0, 0),
            mutating: false,
            doc: "Map keys → [string]",
            sig: "keys()",
            ret: "array",
        },
        Values => {
            name: "values",
            arity: (0, 0),
            mutating: false,
            doc: "Map values → [T]",
            sig: "values()",
            ret: "array",
        },
        Has => {
            name: "has",
            arity: (1, 1),
            mutating: false,
            doc: "Check if key exists → bool",
            sig: "has(key)",
            ret: "bool",
        },
        GetKey => {
            name: "get_key",
            arity: (1, 2),
            mutating: false,
            doc: "Get value by key → T",
            sig: "get_key(key, default?)",
            ret: "any",
        },
        Entries => {
            name: "entries",
            arity: (0, 0),
            mutating: false,
            doc: "Key-value pairs → [[key, value]]",
            sig: "entries()",
            ret: "array",
        },
        // ── Mutating ────────────────────────────────────────────────────
        Insert => {
            name: "insert",
            arity: (2, 2),
            mutating: true,
            doc: "Insert key-value pair (mutates) → null",
            sig: "insert(key, value)",
            ret: "null",
        },
        Remove => {
            name: "remove",
            arity: (1, 1),
            mutating: true,
            doc: "Remove entry by key (mutates) → null",
            sig: "remove(key)",
            ret: "null",
        },
    }
}

// ═════════════════════════════════════════════════════════════════════════════
// Number methods
// ═════════════════════════════════════════════════════════════════════════════

define_methods! {
    /// Methods available on `number` values.
    NumberMethod {
        Abs => {
            name: "abs",
            arity: (0, 0),
            mutating: false,
            doc: "Absolute value → number",
            sig: "abs()",
            ret: "number",
        },
        Floor => {
            name: "floor",
            arity: (0, 0),
            mutating: false,
            doc: "Floor → number",
            sig: "floor()",
            ret: "number",
        },
        Ceil => {
            name: "ceil",
            arity: (0, 0),
            mutating: false,
            doc: "Ceiling → number",
            sig: "ceil()",
            ret: "number",
        },
        Round => {
            name: "round",
            arity: (0, 0),
            mutating: false,
            doc: "Round → number",
            sig: "round()",
            ret: "number",
        },
        ToStr => {
            name: "to_str",
            arity: (0, 0),
            mutating: false,
            doc: "Convert to string → string",
            sig: "to_str()",
            ret: "string",
        },
    }
}

// ═════════════════════════════════════════════════════════════════════════════
// Bytes methods
// ═════════════════════════════════════════════════════════════════════════════

define_methods! {
    /// Methods available on `bytes` values.
    BytesMethod {
        // ── Inspection ───────────────────────────────────────────────────
        Len => {
            name: "len",
            arity: (0, 0),
            mutating: false,
            doc: "Number of bytes → number",
            sig: "len()",
            ret: "number",
        },
        IsEmpty => {
            name: "is_empty",
            arity: (0, 0),
            mutating: false,
            doc: "True if zero bytes → bool",
            sig: "is_empty()",
            ret: "bool",
        },
        At => {
            name: "at",
            arity: (1, 1),
            mutating: false,
            doc: "Byte at index (0–255) or null → number | null",
            sig: "at(index)",
            ret: "number",
        },
        IndexOf => {
            name: "index_of",
            arity: (1, 2),
            mutating: false,
            doc: "Index of a byte or byte sequence → number | null",
            sig: "index_of(needle, start?)",
            ret: "number",
        },
        DelimitedStats => {
            name: "delimited_stats",
            arity: (1, 1),
            mutating: false,
            doc: "Aggregate numeric columns from delimited byte records → map",
            sig: "delimited_stats(options)",
            ret: "map",
        },
        Slice => {
            name: "slice",
            arity: (1, 2),
            mutating: false,
            doc: "Sub-buffer → bytes",
            sig: "slice(start, end?)",
            ret: "bytes",
        },
        Concat => {
            name: "concat",
            arity: (1, 1),
            mutating: false,
            doc: "Concatenate two byte buffers → bytes",
            sig: "concat(other)",
            ret: "bytes",
        },
        StartsWith => {
            name: "starts_with",
            arity: (1, 1),
            mutating: false,
            doc: "True if starts with prefix bytes → bool",
            sig: "starts_with(prefix)",
            ret: "bool",
        },
        EndsWith => {
            name: "ends_with",
            arity: (1, 1),
            mutating: false,
            doc: "True if ends with suffix bytes → bool",
            sig: "ends_with(suffix)",
            ret: "bool",
        },
        Eq => {
            name: "eq",
            arity: (1, 1),
            mutating: false,
            doc: "Constant-time equality → bool",
            sig: "eq(other)",
            ret: "bool",
        },
        // ── Encoding / export ────────────────────────────────────────────
        ToHex => {
            name: "to_hex",
            arity: (0, 0),
            mutating: false,
            doc: "Encode as lowercase hex string → str",
            sig: "to_hex()",
            ret: "str",
        },
        ToB64 => {
            name: "to_b64",
            arity: (0, 0),
            mutating: false,
            doc: "Encode as standard Base64 → str",
            sig: "to_b64()",
            ret: "str",
        },
        ToB64Url => {
            name: "to_b64url",
            arity: (0, 0),
            mutating: false,
            doc: "Encode as URL-safe Base64 (no padding) → str",
            sig: "to_b64url()",
            ret: "str",
        },
        ToStr => {
            name: "to_str",
            arity: (0, 0),
            mutating: false,
            doc: "Decode as UTF-8 string (errors if invalid) → str",
            sig: "to_str()",
            ret: "str",
        },
        ToList => {
            name: "to_list",
            arity: (0, 0),
            mutating: false,
            doc: "Convert to list of byte values (0–255) → [number]",
            sig: "to_list()",
            ret: "array",
        },
    }
}

// ═════════════════════════════════════════════════════════════════════════════
// Cross-type queries
// ═════════════════════════════════════════════════════════════════════════════

/// Returns `true` if `name` is a mutating method on any value type.
pub fn is_any_mutating(name: &str) -> bool {
    ListMethod::from_name(name).is_some_and(|m| m.is_mutating())
        || MapMethod::from_name(name).is_some_and(|m| m.is_mutating())
}

/// Look up hover documentation for a value method (any type).
pub fn lookup_doc(name: &str) -> Option<&'static str> {
    StrMethod::from_name(name)
        .map(|m| m.doc())
        .or_else(|| ListMethod::from_name(name).map(|m| m.doc()))
        .or_else(|| MapMethod::from_name(name).map(|m| m.doc()))
        .or_else(|| NumberMethod::from_name(name).map(|m| m.doc()))
        .or_else(|| BytesMethod::from_name(name).map(|m| m.doc()))
}

/// Look up the return type for a value method (any type).
pub fn lookup_return_type(name: &str) -> Option<&'static str> {
    // Check method chains: try list/map first (most common in chains),
    // then string, then number.
    ListMethod::from_name(name)
        .map(|m| m.return_type())
        .or_else(|| MapMethod::from_name(name).map(|m| m.return_type()))
        .or_else(|| StrMethod::from_name(name).map(|m| m.return_type()))
        .or_else(|| NumberMethod::from_name(name).map(|m| m.return_type()))
        .or_else(|| BytesMethod::from_name(name).map(|m| m.return_type()))
}

/// Look up the signature for a value method (any type).
pub fn lookup_signature(name: &str) -> Option<&'static str> {
    StrMethod::from_name(name)
        .map(|m| m.signature())
        .or_else(|| ListMethod::from_name(name).map(|m| m.signature()))
        .or_else(|| MapMethod::from_name(name).map(|m| m.signature()))
        .or_else(|| NumberMethod::from_name(name).map(|m| m.signature()))
        .or_else(|| BytesMethod::from_name(name).map(|m| m.signature()))
}

// ─── Arity check ────────────────────────────────────────────────────────────

/// Validate argument count against (min, max) arity.
pub fn check_arity(name: &str, arity: (usize, usize), n: usize) -> Result<(), String> {
    let (min, max) = arity;
    if min == max {
        if n != min {
            return Err(format!("{name}() expects {min} argument(s), got {n}"));
        }
    } else if n < min || n > max {
        return Err(format!(
            "{name}() expects {min}\u{2013}{max} argument(s), got {n}"
        ));
    }
    Ok(())
}
