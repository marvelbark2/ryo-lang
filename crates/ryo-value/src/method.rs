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
        Stream => {
            name: "stream",
            arity: (0, 0),
            mutating: false,
            doc: "Lazy pipeline source over this list → stream",
            sig: "stream()",
            ret: "stream",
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
            doc: "Map keys → [value]",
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
            ret: "number | null",
        },
        IndexOfAny => {
            name: "index_of_any",
            arity: (1, 2),
            mutating: false,
            doc: "Index of any byte from a set → number | null",
            sig: "index_of_any(needles, start?)",
            ret: "number | null",
        },
        FindByte => {
            name: "find_byte",
            arity: (1, 2),
            mutating: false,
            doc: "Index of a byte matching a predicate → number | null",
            sig: "find_byte(predicate, start?)",
            ret: "number | null",
        },

        // ── Windowed numeric parsing (zero-copy) ─────────────────────────
        ToFixedDecimal => {
            name: "to_fixed_decimal",
            arity: (1, 3),
            mutating: false,
            doc: "Parse fixed-point decimal in window [start, end) with given scale → number | null",
            sig: "to_fixed_decimal(scale, start?, end?)",
            ret: "number | null",
        },
        ToInt => {
            name: "to_int",
            arity: (0, 2),
            mutating: false,
            doc: "Parse decimal integer in window [start, end) → number | null",
            sig: "to_int(start?, end?)",
            ret: "number | null",
        },
        ToFloat => {
            name: "to_float",
            arity: (0, 2),
            mutating: false,
            doc: "Parse f64 in window [start, end) → number | null",
            sig: "to_float(start?, end?)",
            ret: "number | null",
        },

        // ── Slicing / copying ────────────────────────────────────────────
        Slice => {
            name: "slice",
            arity: (1, 2),
            mutating: false,
            doc: "Sub-buffer view [start, end) → bytes",
            sig: "slice(start, end?)",
            ret: "bytes",
        },
        CopyTo => {
            name: "copy_to",
            arity: (1, 4),
            mutating: false,
            doc: "Copy window [src_start, src_end) into dest buffer at dest_offset → number (bytes written)",
            sig: "copy_to(dest, dest_offset?, src_start?, src_end?)",
            ret: "number",
        },
        Concat => {
            name: "concat",
            arity: (1, 1),
            mutating: false,
            doc: "Concatenate two byte buffers → bytes",
            sig: "concat(other)",
            ret: "bytes",
        },

        // ── Comparison ───────────────────────────────────────────────────
        Eq => {
            name: "eq",
            arity: (1, 1),
            mutating: false,
            doc: "Constant-time equality → bool",
            sig: "eq(other)",
            ret: "bool",
        },
        EqWindow => {
            name: "eq_window",
            arity: (3, 3),
            mutating: false,
            doc: "Compare window [start, end) against another bytes without slicing → bool",
            sig: "eq_window(other, start, end)",
            ret: "bool",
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

        // ── Iteration helpers (offset-based, zero allocation) ────────────
        NextLine => {
            name: "next_line",
            arity: (1, 1),
            mutating: false,
            doc: "From start, return [line_start, line_end, next_start] or null at EOF → [number] | null",
            sig: "next_line(start)",
            ret: "[number] | null",
        },
        NextField => {
            name: "next_field",
            arity: (2, 2),
            mutating: false,
            doc: "From start, find next delimiter, return [field_start, field_end, next_start] or null → [number] | null",
            sig: "next_field(delim, start)",
            ret: "[number] | null",
        },

        // ── Splitting ────────────────────────────────────────────────────
        Split => {
            name: "split",
            arity: (1, 1),
            mutating: false,
            doc: "Split by separator byte → [bytes]",
            sig: "split(delim)",
            ret: "array",
        },
        SplitOffsets => {
            name: "split_offsets",
            arity: (1, 2),
            mutating: false,
            doc: "Split by separator byte, return flat [start, end, start, end, ...] offsets → [number] (zero allocation)",
            sig: "split_offsets(delim, start?)",
            ret: "array",
        },

        NextByte => {
            name: "next_byte",
            arity: (2, 2),
            mutating: false,
            doc: "From start, find next occurrence of byte → [number], returns [start, end, next] or null at EOF",
            sig: "next_byte(needle, start)",
            ret: "[number] | null",
        },

        // ── Encoding / export ────────────────────────────────────────────
        ToStr => {
            name: "to_str",
            arity: (0, 2),
            mutating: false,
            doc: "Decode UTF-8 in window [start, end) → str",
            sig: "to_str(start?, end?)",
            ret: "str",
        },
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
        ToList => {
            name: "to_list",
            arity: (0, 0),
            mutating: false,
            doc: "Convert to list of byte values (0–255) → [number]",
            sig: "to_list()",
            ret: "array",
        },

        NextDelim => {
            name: "next_delim",
            arity: (2, 2),
            mutating: false,
            doc: "From start, find next byte in needles and return [index, matched_byte] or null",
            sig: "next_delim(needles, start)",
            ret: "[number] | null",
        },

        // ── Lazy byte iterator (O(1) space, SIMD-accelerated) ─────────────
        Iter => {
            name: "iter",
            arity: (0, 1),
            mutating: false,
            doc: "Lazy stream of byte values (0–255) or, with a delimiter byte, a lazy split: yields each segment between delimiter occurrences as RyoBytes. SIMD-accelerated, O(1) space, O(n) time → lazy_stream",
            sig: "iter(byte?)",
            ret: "lazy_stream",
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

// ═════════════════════════════════════════════════════════════════════════════
// Flat numeric MethodId — JIT fast dispatch
// ═════════════════════════════════════════════════════════════════════════════

/// Flat numeric ID for every value method. JIT code emits these as `u32`
/// constants instead of string pointers, eliminating all string parsing
/// at runtime. The trampoline `rt_call_method_id` uses a single switch
/// on this ID followed by a match on the receiver `ValueKind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[repr(u32)]
pub enum MethodId {
    Len = 0,
    IsEmpty = 1,
    Contains = 2,
    First = 3,
    Last = 4,
    Reverse = 5,
    Slice = 6,
    IndexOf = 7,
    Join = 8,
    Flat = 9,
    Stream = 10,
    Remove = 11,
    Pop = 12,
    Push = 13,
    Set = 14,
    Clear = 15,
    Split = 16,
    SplitOnce = 17,
    Replace = 18,
    Trim = 19,
    ToUpper = 20,
    ToLower = 21,
    ToInt = 22,
    ToFloat = 23,
    Chars = 24,
    StartsWith = 25,
    EndsWith = 26,
    Lt = 27,
    Lte = 28,
    Gt = 29,
    Gte = 30,
    Eq = 31,
    Keys = 32,
    Values = 33,
    Has = 34,
    GetKey = 35,
    Entries = 36,
    Insert = 37,
    Abs = 38,
    Floor = 39,
    Ceil = 40,
    Round = 41,
    ToStr = 42,
    At = 43,
    IndexOfAny = 44,
    FindByte = 45,
    ToFixedDecimal = 46,
    CopyTo = 47,
    Concat = 48,
    EqWindow = 49,
    NextLine = 50,
    NextField = 51,
    SplitOffsets = 52,
    NextByte = 53,
    ToHex = 54,
    ToB64 = 55,
    ToB64Url = 56,
    ToList = 57,
    NextDelim = 58,
    Iter = 59,
}

impl MethodId {
    /// Parse a method name string into the flat `MethodId`.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "len" => Some(Self::Len),
            "is_empty" => Some(Self::IsEmpty),
            "contains" => Some(Self::Contains),
            "first" => Some(Self::First),
            "last" => Some(Self::Last),
            "reverse" => Some(Self::Reverse),
            "slice" => Some(Self::Slice),
            "index_of" => Some(Self::IndexOf),
            "join" => Some(Self::Join),
            "flat" => Some(Self::Flat),
            "stream" => Some(Self::Stream),
            "remove" => Some(Self::Remove),
            "pop" => Some(Self::Pop),
            "push" => Some(Self::Push),
            "set" => Some(Self::Set),
            "clear" => Some(Self::Clear),
            "split" => Some(Self::Split),
            "split_once" => Some(Self::SplitOnce),
            "replace" => Some(Self::Replace),
            "trim" => Some(Self::Trim),
            "to_upper" => Some(Self::ToUpper),
            "to_lower" => Some(Self::ToLower),
            "to_int" => Some(Self::ToInt),
            "to_float" => Some(Self::ToFloat),
            "chars" => Some(Self::Chars),
            "starts_with" => Some(Self::StartsWith),
            "ends_with" => Some(Self::EndsWith),
            "lt" => Some(Self::Lt),
            "lte" => Some(Self::Lte),
            "gt" => Some(Self::Gt),
            "gte" => Some(Self::Gte),
            "eq" => Some(Self::Eq),
            "keys" => Some(Self::Keys),
            "values" => Some(Self::Values),
            "has" => Some(Self::Has),
            "get_key" => Some(Self::GetKey),
            "entries" => Some(Self::Entries),
            "insert" => Some(Self::Insert),
            "abs" => Some(Self::Abs),
            "floor" => Some(Self::Floor),
            "ceil" => Some(Self::Ceil),
            "round" => Some(Self::Round),
            "to_str" => Some(Self::ToStr),
            "at" => Some(Self::At),
            "index_of_any" => Some(Self::IndexOfAny),
            "find_byte" => Some(Self::FindByte),
            "to_fixed_decimal" => Some(Self::ToFixedDecimal),
            "copy_to" => Some(Self::CopyTo),
            "concat" => Some(Self::Concat),
            "eq_window" => Some(Self::EqWindow),
            "next_line" => Some(Self::NextLine),
            "next_field" => Some(Self::NextField),
            "split_offsets" => Some(Self::SplitOffsets),
            "next_byte" => Some(Self::NextByte),
            "to_hex" => Some(Self::ToHex),
            "to_b64" => Some(Self::ToB64),
            "to_b64url" => Some(Self::ToB64Url),
            "to_list" => Some(Self::ToList),
            "next_delim" => Some(Self::NextDelim),
            "iter" => Some(Self::Iter),
            _ => None,
        }
    }

    /// The snake_case method name as it appears in Ryo source code.
    pub fn name(self) -> &'static str {
        match self {
            Self::Len => "len",
            Self::IsEmpty => "is_empty",
            Self::Contains => "contains",
            Self::First => "first",
            Self::Last => "last",
            Self::Reverse => "reverse",
            Self::Slice => "slice",
            Self::IndexOf => "index_of",
            Self::Join => "join",
            Self::Flat => "flat",
            Self::Stream => "stream",
            Self::Remove => "remove",
            Self::Pop => "pop",
            Self::Push => "push",
            Self::Set => "set",
            Self::Clear => "clear",
            Self::Split => "split",
            Self::SplitOnce => "split_once",
            Self::Replace => "replace",
            Self::Trim => "trim",
            Self::ToUpper => "to_upper",
            Self::ToLower => "to_lower",
            Self::ToInt => "to_int",
            Self::ToFloat => "to_float",
            Self::Chars => "chars",
            Self::StartsWith => "starts_with",
            Self::EndsWith => "ends_with",
            Self::Lt => "lt",
            Self::Lte => "lte",
            Self::Gt => "gt",
            Self::Gte => "gte",
            Self::Eq => "eq",
            Self::Keys => "keys",
            Self::Values => "values",
            Self::Has => "has",
            Self::GetKey => "get_key",
            Self::Entries => "entries",
            Self::Insert => "insert",
            Self::Abs => "abs",
            Self::Floor => "floor",
            Self::Ceil => "ceil",
            Self::Round => "round",
            Self::ToStr => "to_str",
            Self::At => "at",
            Self::IndexOfAny => "index_of_any",
            Self::FindByte => "find_byte",
            Self::ToFixedDecimal => "to_fixed_decimal",
            Self::CopyTo => "copy_to",
            Self::Concat => "concat",
            Self::EqWindow => "eq_window",
            Self::NextLine => "next_line",
            Self::NextField => "next_field",
            Self::SplitOffsets => "split_offsets",
            Self::NextByte => "next_byte",
            Self::ToHex => "to_hex",
            Self::ToB64 => "to_b64",
            Self::ToB64Url => "to_b64url",
            Self::ToList => "to_list",
            Self::NextDelim => "next_delim",
            Self::Iter => "iter",
        }
    }
}

/// Reconstruct MethodId from raw u32 (called from JIT trampoline).
#[inline]
pub fn method_id_from_u32(id: u32) -> Option<MethodId> {
    match id {
        0 => Some(MethodId::Len),
        1 => Some(MethodId::IsEmpty),
        2 => Some(MethodId::Contains),
        3 => Some(MethodId::First),
        4 => Some(MethodId::Last),
        5 => Some(MethodId::Reverse),
        6 => Some(MethodId::Slice),
        7 => Some(MethodId::IndexOf),
        8 => Some(MethodId::Join),
        9 => Some(MethodId::Flat),
        10 => Some(MethodId::Stream),
        11 => Some(MethodId::Remove),
        12 => Some(MethodId::Pop),
        13 => Some(MethodId::Push),
        14 => Some(MethodId::Set),
        15 => Some(MethodId::Clear),
        16 => Some(MethodId::Split),
        17 => Some(MethodId::SplitOnce),
        18 => Some(MethodId::Replace),
        19 => Some(MethodId::Trim),
        20 => Some(MethodId::ToUpper),
        21 => Some(MethodId::ToLower),
        22 => Some(MethodId::ToInt),
        23 => Some(MethodId::ToFloat),
        24 => Some(MethodId::Chars),
        25 => Some(MethodId::StartsWith),
        26 => Some(MethodId::EndsWith),
        27 => Some(MethodId::Lt),
        28 => Some(MethodId::Lte),
        29 => Some(MethodId::Gt),
        30 => Some(MethodId::Gte),
        31 => Some(MethodId::Eq),
        32 => Some(MethodId::Keys),
        33 => Some(MethodId::Values),
        34 => Some(MethodId::Has),
        35 => Some(MethodId::GetKey),
        36 => Some(MethodId::Entries),
        37 => Some(MethodId::Insert),
        38 => Some(MethodId::Abs),
        39 => Some(MethodId::Floor),
        40 => Some(MethodId::Ceil),
        41 => Some(MethodId::Round),
        42 => Some(MethodId::ToStr),
        43 => Some(MethodId::At),
        44 => Some(MethodId::IndexOfAny),
        45 => Some(MethodId::FindByte),
        46 => Some(MethodId::ToFixedDecimal),
        47 => Some(MethodId::CopyTo),
        48 => Some(MethodId::Concat),
        49 => Some(MethodId::EqWindow),
        50 => Some(MethodId::NextLine),
        51 => Some(MethodId::NextField),
        52 => Some(MethodId::SplitOffsets),
        53 => Some(MethodId::NextByte),
        54 => Some(MethodId::ToHex),
        55 => Some(MethodId::ToB64),
        56 => Some(MethodId::ToB64Url),
        57 => Some(MethodId::ToList),
        58 => Some(MethodId::NextDelim),
        59 => Some(MethodId::Iter),
        _ => None,
    }
}
