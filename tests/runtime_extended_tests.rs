//! Extended runtime tests covering sections of the checklist not yet reached
//! by exec_tests.rs, jit_tests.rs, stream_tests.rs, builtin_tests.rs, or
//! integration_tests.rs.
//!
//! Sections covered:
//!   §2  – Variable scoping / shadowing
//!   §8  – String methods
//!   §9  – List methods
//!   §10 – Map methods
//!   §11 – Number methods
//!   §15 – Infinite `loop` statement
//!   §18 – Memo functions
//!   §19 – For-in `continue`
//!   §23 – While `continue`
//!   §44 – Math intrinsics (`__math_*`)
//!   §46 – GC builtins / redirect / sleep
//!   §51 – Index & field assignment
//!   §52 – Interpolation with method calls

use ryo::compiler::lexer::lex_all;
use ryo::compiler::optimize;
use ryo::compiler::parser::Parser;
use ryo::compiler::resolver::Resolver;
use ryo::runtime::exec::Executor;
use ryo::runtime::functions::build_registry;
use ryo::runtime::value::{Value, ValueKind};

// ─────────────────────────────────────────────────────────────────────────────
// HELPERS (identical pattern to exec_tests.rs)
// ─────────────────────────────────────────────────────────────────────────────

fn run_route(src: &str) -> Result<Value, String> {
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");
    optimize::optimize_program(&mut program);

    let funcs = build_registry(&program, &std::collections::HashSet::new());
    let route = program.server.routes.first().expect("No routes in program");

    let mut exec = Executor::new(
        funcs,
        resolver.resolutions.clone(),
        resolver.call_resolutions.clone(),
    );
    futures::executor::block_on(exec.execute_fn(&route.handler))
}

fn eval_json(src: &str) -> String {
    let val = run_route(src).expect("Route execution failed");
    match val.kind() {
        ValueKind::Response(r) => r.body.to_string(),
        _ => panic!("Expected Response, got {:?}", val),
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// §8 STRING METHODS
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn ext_str_to_upper() {
    let val = run_route(r#"server { get "/" { return "hello".to_upper() } }"#).unwrap();
    assert_eq!(val.as_str_val(), Some("HELLO"));
}

#[test]
fn ext_str_to_lower() {
    let val = run_route(r#"server { get "/" { return "HELLO WORLD".to_lower() } }"#).unwrap();
    assert_eq!(val.as_str_val(), Some("hello world"));
}

#[test]
fn ext_str_trim_whitespace() {
    let val = run_route(r#"server { get "/" { return "  hello  ".trim() } }"#).unwrap();
    assert_eq!(val.as_str_val(), Some("hello"));
}

#[test]
fn ext_str_trim_no_whitespace() {
    let val = run_route(r#"server { get "/" { return "hi".trim() } }"#).unwrap();
    assert_eq!(val.as_str_val(), Some("hi"));
}

#[test]
fn ext_str_contains_true() {
    let val =
        run_route(r#"server { get "/" { return "hello world".contains("world") } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn ext_str_contains_false() {
    let val = run_route(r#"server { get "/" { return "hello".contains("xyz") } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(false));
}

#[test]
fn ext_str_starts_with_true() {
    let val =
        run_route(r#"server { get "/" { return "hello world".starts_with("hello") } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn ext_str_starts_with_false() {
    let val = run_route(r#"server { get "/" { return "hello".starts_with("world") } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(false));
}

#[test]
fn ext_str_ends_with_true() {
    let val =
        run_route(r#"server { get "/" { return "hello world".ends_with("world") } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn ext_str_ends_with_false() {
    let val = run_route(r#"server { get "/" { return "hello".ends_with("xyz") } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(false));
}

#[test]
fn ext_str_split_csv() {
    // "a,b,c".split(",") should produce a 3-element list
    let val = run_route(r#"server { get "/" { return "a,b,c".split(",").len() } }"#).unwrap();
    assert_eq!(val.as_number(), Some(3.0));
}

#[test]
fn ext_str_split_no_delimiter() {
    // "abc".split(",") should produce a 1-element list (no matches)
    let val = run_route(r#"server { get "/" { return "abc".split(",").len() } }"#).unwrap();
    assert_eq!(val.as_number(), Some(1.0));
}

#[test]
fn ext_str_split_first_element() {
    let val = run_route(
        r#"server { get "/" {
            let parts = "hello world".split(" ")
            return parts[0]
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_str_val(), Some("hello"));
}

#[test]
fn ext_str_split_second_element() {
    let val = run_route(
        r#"server { get "/" {
            let parts = "hello world".split(" ")
            return parts[1]
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_str_val(), Some("world"));
}

#[test]
fn ext_str_split_once_pair() {
    let val = run_route(
        r#"server { get "/" {
            let parts = "station;12.5;ignored".split_once(";")
            return parts[1]
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_str_val(), Some("12.5;ignored"));
}

#[test]
fn ext_str_split_once_missing_delimiter() {
    let val = run_route(r#"server { get "/" { return "station".split_once(";") } }"#).unwrap();
    assert!(val.is_null());
}

#[test]
fn ext_str_replace_single() {
    let val = run_route(r#"server { get "/" { return "hello world".replace("world", "ryo") } }"#)
        .unwrap();
    assert_eq!(val.as_str_val(), Some("hello ryo"));
}

#[test]
fn ext_str_replace_no_match() {
    let val = run_route(r#"server { get "/" { return "hello".replace("xyz", "abc") } }"#).unwrap();
    assert_eq!(val.as_str_val(), Some("hello"));
}

#[test]
fn ext_str_slice_basic() {
    // "hello".slice(1, 3) → "el"
    let val = run_route(r#"server { get "/" { return "hello".slice(1, 3) } }"#).unwrap();
    assert_eq!(val.as_str_val(), Some("el"));
}

#[test]
fn ext_str_slice_full() {
    let val = run_route(r#"server { get "/" { return "hello".slice(0, 5) } }"#).unwrap();
    assert_eq!(val.as_str_val(), Some("hello"));
}

#[test]
fn ext_str_chars_length() {
    // "abc".chars() returns a list of 3 single-char strings
    let val = run_route(r#"server { get "/" { return "abc".chars().len() } }"#).unwrap();
    assert_eq!(val.as_number(), Some(3.0));
}

#[test]
fn ext_str_chars_element() {
    let val = run_route(
        r#"server { get "/" {
            let cs = "hello".chars()
            return cs[0]
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_str_val(), Some("h"));
}

#[test]
fn ext_str_is_empty_true() {
    let val = run_route(r#"server { get "/" { return "".is_empty() } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn ext_str_is_empty_false() {
    let val = run_route(r#"server { get "/" { return "hi".is_empty() } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(false));
}

#[test]
fn ext_str_index_of_found() {
    // "hello".index_of("ll") → 2
    let val = run_route(r#"server { get "/" { return "hello".index_of("ll") } }"#).unwrap();
    assert_eq!(val.as_number(), Some(2.0));
}

#[test]
fn ext_str_index_of_not_found() {
    let val = run_route(r#"server { get "/" { return "hello".index_of("xyz") } }"#).unwrap();
    assert!(val.is_null());
}

#[test]
fn ext_str_index_of_first_char() {
    let val = run_route(r#"server { get "/" { return "hello".index_of("h") } }"#).unwrap();
    assert_eq!(val.as_number(), Some(0.0));
}

#[test]
fn ext_bytes_index_of_byte_found() {
    let val =
        run_route(r#"server { get "/" { return bytes([10, 20, 30, 20]).index_of(20) } }"#).unwrap();
    assert_eq!(val.as_number(), Some(1.0));
}

#[test]
fn ext_bytes_index_of_sequence_with_start() {
    let val = run_route(
        r#"server { get "/" { return bytes([1, 2, 3, 2, 3, 4]).index_of(bytes([2, 3]), 2) } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(3.0));
}

#[test]
fn ext_bytes_index_of_not_found() {
    let val = run_route(r#"server { get "/" { return bytes([1, 2, 3]).index_of(9) } }"#).unwrap();
    assert!(val.is_null());
}

#[test]
fn ext_bytes_delimited_stats_aggregates_numeric_column() {
    let val = run_route(
                r#"
                server {
                    get "/" {
                        let stats = bytes([
                            97,108,112,104,97,59,49,46,50,10,
                            98,101,116,97,59,45,51,46,52,10,
                            97,108,112,104,97,59,50,46,51,10
                        ]).delimited_stats({
                            field_sep: 59,
                            record_sep: 10,
                            group_by: 0,
                            value: 1,
                            value_type: "fixed_decimal",
                            scale: 10,
                            output: "scaled"
                        })
                        let alpha = stats.get_key("alpha")
                        let beta = stats.get_key("beta")
                        return alpha.min + alpha.max + alpha.sum + alpha.count + beta.min + beta.max + beta.sum + beta.count
                    }
                }
                "#,
        )
        .unwrap();

    assert_eq!(val.as_number(), Some(-29.0));
}

// ─────────────────────────────────────────────────────────────────────────────
// §11 NUMBER METHODS
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn ext_num_abs_negative() {
    let val = run_route(r#"server { get "/" { let n = -5; return n.abs() } }"#).unwrap();
    assert_eq!(val.as_number(), Some(5.0));
}

#[test]
fn ext_num_abs_positive() {
    let val = run_route(r#"server { get "/" { let n = 5; return n.abs() } }"#).unwrap();
    assert_eq!(val.as_number(), Some(5.0));
}

#[test]
fn ext_num_abs_zero() {
    let val = run_route(r#"server { get "/" { let n = 0; return n.abs() } }"#).unwrap();
    assert_eq!(val.as_number(), Some(0.0));
}

#[test]
fn ext_num_floor_positive() {
    let val = run_route(r#"server { get "/" { let n = 3.7; return n.floor() } }"#).unwrap();
    assert_eq!(val.as_number(), Some(3.0));
}

#[test]
fn ext_num_floor_negative() {
    let val = run_route(r#"server { get "/" { let n = -3.2; return n.floor() } }"#).unwrap();
    assert_eq!(val.as_number(), Some(-4.0));
}

#[test]
fn ext_num_floor_integer() {
    let val = run_route(r#"server { get "/" { let n = 5; return n.floor() } }"#).unwrap();
    assert_eq!(val.as_number(), Some(5.0));
}

#[test]
fn ext_num_ceil_positive() {
    let val = run_route(r#"server { get "/" { let n = 3.2; return n.ceil() } }"#).unwrap();
    assert_eq!(val.as_number(), Some(4.0));
}

#[test]
fn ext_num_ceil_negative() {
    let val = run_route(r#"server { get "/" { let n = -3.7; return n.ceil() } }"#).unwrap();
    assert_eq!(val.as_number(), Some(-3.0));
}

#[test]
fn ext_num_ceil_integer() {
    let val = run_route(r#"server { get "/" { let n = 5; return n.ceil() } }"#).unwrap();
    assert_eq!(val.as_number(), Some(5.0));
}

#[test]
fn ext_num_round_up() {
    let val = run_route(r#"server { get "/" { let n = 3.6; return n.round() } }"#).unwrap();
    assert_eq!(val.as_number(), Some(4.0));
}

#[test]
fn ext_num_round_down() {
    let val = run_route(r#"server { get "/" { let n = 3.4; return n.round() } }"#).unwrap();
    assert_eq!(val.as_number(), Some(3.0));
}

#[test]
fn ext_num_round_half() {
    let val = run_route(r#"server { get "/" { let n = 2.5; return n.round() } }"#).unwrap();
    // 2.5 rounds to 3 (round-half-up / Rust's f64::round)
    assert_eq!(val.as_number(), Some(3.0));
}

#[test]
fn ext_num_round_negative() {
    let val = run_route(r#"server { get "/" { let n = -3.6; return n.round() } }"#).unwrap();
    assert_eq!(val.as_number(), Some(-4.0));
}

#[test]
fn ext_num_to_str_integer() {
    let val = run_route(r#"server { get "/" { let n = 42; return n.to_str() } }"#).unwrap();
    let s = val.as_str_val().expect("Expected string");
    assert!(s.contains("42"), "Expected '42' in '{}'", s);
}

#[test]
fn ext_num_to_str_float() {
    let val = run_route(r#"server { get "/" { let n = 3.14; return n.to_str() } }"#).unwrap();
    let s = val.as_str_val().expect("Expected string");
    assert!(s.contains("3.14"), "Expected '3.14' in '{}'", s);
}

#[test]
fn ext_num_to_str_negative() {
    let val = run_route(r#"server { get "/" { let n = -7; return n.to_str() } }"#).unwrap();
    let s = val.as_str_val().expect("Expected string");
    assert!(s.contains("-7"), "Expected '-7' in '{}'", s);
}

// ─────────────────────────────────────────────────────────────────────────────
// §9 LIST METHODS
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn ext_list_is_empty_on_empty_list() {
    let val = run_route(r#"server { get "/" { let a = []; return a.is_empty() } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn ext_list_is_empty_on_nonempty_list() {
    let val =
        run_route(r#"server { get "/" { let a = [1, 2, 3]; return a.is_empty() } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(false));
}

#[test]
fn ext_list_first_basic() {
    let val = run_route(r#"server { get "/" { return [10, 20, 30].first() } }"#).unwrap();
    assert_eq!(val.as_number(), Some(10.0));
}

#[test]
fn ext_list_first_on_empty() {
    let val = run_route(r#"server { get "/" { let a = []; return a.first() } }"#).unwrap();
    assert!(val.is_null());
}

#[test]
fn ext_list_last_basic() {
    let val = run_route(r#"server { get "/" { return [10, 20, 30].last() } }"#).unwrap();
    assert_eq!(val.as_number(), Some(30.0));
}

#[test]
fn ext_list_last_on_empty() {
    let val = run_route(r#"server { get "/" { let a = []; return a.last() } }"#).unwrap();
    assert!(val.is_null());
}

#[test]
fn ext_list_first_single_element() {
    let val = run_route(r#"server { get "/" { return [42].first() } }"#).unwrap();
    assert_eq!(val.as_number(), Some(42.0));
}

#[test]
fn ext_list_last_single_element() {
    let val = run_route(r#"server { get "/" { return [42].last() } }"#).unwrap();
    assert_eq!(val.as_number(), Some(42.0));
}

#[test]
fn ext_list_contains_present() {
    let val = run_route(r#"server { get "/" { return [1, 2, 3].contains(2) } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn ext_list_contains_absent() {
    let val = run_route(r#"server { get "/" { return [1, 2, 3].contains(99) } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(false));
}

#[test]
fn ext_list_contains_string() {
    let val = run_route(r#"server { get "/" { return ["a", "b", "c"].contains("b") } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn ext_list_index_of_found() {
    let val = run_route(r#"server { get "/" { return [10, 20, 30].index_of(20) } }"#).unwrap();
    assert_eq!(val.as_number(), Some(1.0));
}

#[test]
fn ext_list_index_of_not_found() {
    let val = run_route(r#"server { get "/" { return [1, 2, 3].index_of(99) } }"#).unwrap();
    assert!(val.is_null());
}

#[test]
fn ext_list_index_of_first_occurrence() {
    // When value appears multiple times, returns the first index
    let val = run_route(r#"server { get "/" { return [1, 2, 1, 3].index_of(1) } }"#).unwrap();
    assert_eq!(val.as_number(), Some(0.0));
}

#[test]
fn ext_list_reverse_basic() {
    // [1, 2, 3].reverse() → [3, 2, 1]; check via first element
    let val = run_route(
        r#"server { get "/" {
            let r = [1, 2, 3].reverse()
            return r[0]
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(3.0));
}

#[test]
fn ext_list_reverse_last_element() {
    let val = run_route(
        r#"server { get "/" {
            let r = [1, 2, 3].reverse()
            return r[2]
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(1.0));
}

#[test]
fn ext_list_reverse_length_preserved() {
    let val = run_route(r#"server { get "/" { return [1, 2, 3].reverse().len() } }"#).unwrap();
    assert_eq!(val.as_number(), Some(3.0));
}

#[test]
fn ext_list_slice_basic() {
    // [1, 2, 3, 4, 5].slice(1, 3) → [2, 3] (length 2)
    let val =
        run_route(r#"server { get "/" { return [1, 2, 3, 4, 5].slice(1, 3).len() } }"#).unwrap();
    assert_eq!(val.as_number(), Some(2.0));
}

#[test]
fn ext_list_slice_element_check() {
    let val = run_route(
        r#"server { get "/" {
            let s = [10, 20, 30, 40].slice(1, 3)
            return s[0]
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(20.0));
}

#[test]
fn ext_list_slice_empty_range() {
    let val = run_route(r#"server { get "/" { return [1, 2, 3].slice(2, 2).len() } }"#).unwrap();
    assert_eq!(val.as_number(), Some(0.0));
}

#[test]
fn ext_list_join_basic() {
    let val = run_route(r#"server { get "/" { return ["a", "b", "c"].join("-") } }"#).unwrap();
    assert_eq!(val.as_str_val(), Some("a-b-c"));
}

#[test]
fn ext_list_join_space() {
    let val = run_route(r#"server { get "/" { return ["hello", "world"].join(" ") } }"#).unwrap();
    assert_eq!(val.as_str_val(), Some("hello world"));
}

#[test]
fn ext_list_join_single_element() {
    let val = run_route(r#"server { get "/" { return ["only"].join(",") } }"#).unwrap();
    assert_eq!(val.as_str_val(), Some("only"));
}

#[test]
fn ext_list_flat_basic() {
    // [[1, 2], [3, 4]].flat() → [1, 2, 3, 4] (length 4)
    let val = run_route(r#"server { get "/" { return [[1, 2], [3, 4]].flat().len() } }"#).unwrap();
    assert_eq!(val.as_number(), Some(4.0));
}

#[test]
fn ext_list_flat_element_check() {
    let val = run_route(
        r#"server { get "/" {
            let f = [[10, 20], [30]].flat()
            return f[2]
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(30.0));
}

#[test]
fn ext_list_flat_mixed() {
    // Mix of nested and non-nested
    let val = run_route(
        r#"server { get "/" {
            let f = [[1, 2], [3, 4], [5]].flat()
            return f.len()
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(5.0));
}

#[test]
fn ext_list_set_basic() {
    // list.set(index, value) mutates in place
    let val = run_route(
        r#"server { get "/" {
            let a = [1, 2, 3]
            a.set(1, 99)
            return a[1]
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(99.0));
}

#[test]
fn ext_list_set_first_element() {
    let val = run_route(
        r#"server { get "/" {
            let a = [10, 20, 30]
            a.set(0, 100)
            return a[0]
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(100.0));
}

#[test]
fn ext_list_set_extend() {
    // set beyond current length should extend with nulls
    let val = run_route(
        r#"server { get "/" {
            let a = [1]
            a.set(3, 42)
            return a.len()
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(4.0));
}

#[test]
fn ext_list_push_appends() {
    let val = run_route(
        r#"server { get "/" {
            let a = [1, 2]
            a.push(3)
            return a.len()
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(3.0));
}

#[test]
fn ext_list_push_value_accessible() {
    let val = run_route(
        r#"server { get "/" {
            let a = [1, 2]
            a.push(99)
            return a[2]
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(99.0));
}

#[test]
fn ext_list_push_multiple() {
    let val = run_route(
        r#"server { get "/" {
            let a = []
            a.push(1)
            a.push(2)
            a.push(3)
            return a.len()
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(3.0));
}

#[test]
fn ext_list_pop_returns_tuple() {
    // pop() returns [remaining_list, popped_value]
    let val = run_route(
        r#"server { get "/" {
            let a = [1, 2, 3]
            let result = a.pop()
            return result[1]
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(3.0));
}

#[test]
fn ext_list_pop_remaining_length() {
    let val = run_route(
        r#"server { get "/" {
            let a = [1, 2, 3]
            let result = a.pop()
            let remaining = result[0]
            return remaining.len()
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(2.0));
}

#[test]
fn ext_list_pop_empty_list() {
    // pop() on empty list returns [[], null]
    let val = run_route(
        r#"server { get "/" {
            let a = []
            let result = a.pop()
            return result[1]
        } }"#,
    )
    .unwrap();
    assert!(val.is_null());
}

#[test]
fn ext_list_remove_by_value() {
    // remove(value) returns new list without that value
    let val = run_route(
        r#"server { get "/" {
            let a = [1, 2, 3, 2]
            let r = a.remove(2)
            return r.len()
        } }"#,
    )
    .unwrap();
    // removes ALL occurrences of 2
    assert_eq!(val.as_number(), Some(2.0));
}

#[test]
fn ext_list_remove_not_present() {
    let val = run_route(
        r#"server { get "/" {
            let a = [1, 2, 3]
            let r = a.remove(99)
            return r.len()
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(3.0));
}

#[test]
fn ext_list_remove_single_element() {
    let val = run_route(
        r#"server { get "/" {
            let r = [42].remove(42)
            return r.len()
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(0.0));
}

// ─────────────────────────────────────────────────────────────────────────────
// §10 MAP METHODS
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn ext_map_is_empty_empty() {
    let val = run_route(r#"server { get "/" { let m = {}; return m.is_empty() } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn ext_map_is_empty_nonempty() {
    let val = run_route(r#"server { get "/" { let m = { a: 1 }; return m.is_empty() } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(false));
}

#[test]
fn ext_map_has_existing_key() {
    let val = run_route(r#"server { get "/" { let m = { port: 8080 }; return m.has("port") } }"#)
        .unwrap();
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn ext_map_has_missing_key() {
    let val = run_route(r#"server { get "/" { let m = { port: 8080 }; return m.has("host") } }"#)
        .unwrap();
    assert_eq!(val.as_bool(), Some(false));
}

#[test]
fn ext_map_keys_count() {
    let val = run_route(
        r#"server { get "/" {
            let m = { a: 1, b: 2, c: 3 }
            return m.keys().len()
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(3.0));
}

#[test]
fn ext_map_keys_contains_key() {
    let result = eval_json(
        r#"server { get "/" {
            let m = { name: "ryo", version: 1 }
            return json(m.keys())
        } }"#,
    );
    assert!(
        result.contains("name"),
        "Expected 'name' in keys: {}",
        result
    );
    assert!(
        result.contains("version"),
        "Expected 'version' in keys: {}",
        result
    );
}

#[test]
fn ext_map_values_count() {
    let val = run_route(
        r#"server { get "/" {
            let m = { x: 10, y: 20 }
            return m.values().len()
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(2.0));
}

#[test]
fn ext_map_values_content() {
    let result = eval_json(
        r#"server { get "/" {
            let m = { score: 100 }
            return json(m.values())
        } }"#,
    );
    assert!(result.contains("100"), "Expected 100 in values: {}", result);
}

#[test]
fn ext_map_entries_count() {
    let val = run_route(
        r#"server { get "/" {
            let m = { x: 1, y: 2 }
            return m.entries().len()
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(2.0));
}

#[test]
fn ext_map_entries_contains_key() {
    let result = eval_json(
        r#"server { get "/" {
            let m = { greeting: "hello" }
            return json(m.entries())
        } }"#,
    );
    assert!(
        result.contains("greeting"),
        "Expected 'greeting' in entries: {}",
        result
    );
}

#[test]
fn ext_map_get_key_existing() {
    let val = run_route(
        r#"server { get "/" {
            let m = { port: 8080 }
            return m.get_key("port")
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(8080.0));
}

#[test]
fn ext_map_get_key_missing() {
    let val = run_route(
        r#"server { get "/" {
            let m = { port: 8080 }
            return m.get_key("host")
        } }"#,
    )
    .unwrap();
    assert!(val.is_null());
}

#[test]
fn ext_map_get_key_string_value() {
    let val = run_route(
        r#"server { get "/" {
            let m = { name: "ryo" }
            return m.get_key("name")
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_str_val(), Some("ryo"));
}

// ─────────────────────────────────────────────────────────────────────────────
// §15 INFINITE `loop` STATEMENT
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn ext_loop_break_immediately() {
    let val = run_route(
        r#"server { get "/" {
            loop { break }
            return 1
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(1.0));
}

#[test]
fn ext_loop_counts_to_five() {
    let val = run_route(
        r#"server { get "/" {
            let i = 0
            loop {
                i = i + 1
                if i >= 5 { break }
            }
            return i
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(5.0));
}

#[test]
fn ext_loop_accumulate_sum() {
    let val = run_route(
        r#"server { get "/" {
            let i = 0
            let sum = 0
            loop {
                i = i + 1
                sum = sum + i
                if i >= 4 { break }
            }
            return sum
        } }"#,
    )
    .unwrap();
    // sum = 1+2+3+4 = 10
    assert_eq!(val.as_number(), Some(10.0));
}

#[test]
fn ext_loop_continue_skip_even() {
    // sum only odd numbers 1..5 using continue
    let val = run_route(
        r#"server { get "/" {
            let i = 0
            let sum = 0
            loop {
                i = i + 1
                if i > 5 { break }
                if i % 2 == 0 { continue }
                sum = sum + i
            }
            return sum
        } }"#,
    )
    .unwrap();
    // odds: 1 + 3 + 5 = 9
    assert_eq!(val.as_number(), Some(9.0));
}

#[test]
fn ext_loop_early_return_from_fn() {
    let val = run_route(
        r#"
        fn find_first_odd() {
            let i = 0
            loop {
                i = i + 1
                if i % 2 != 0 { return i }
            }
        }
        server { get "/" { return find_first_odd() } }
        "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(1.0));
}

#[test]
fn ext_loop_return_value_from_inside() {
    let val = run_route(
        r#"server { get "/" {
            let result = 0
            loop {
                result = 42
                break
            }
            return result
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(42.0));
}

// ─────────────────────────────────────────────────────────────────────────────
// §18 MEMO FUNCTIONS
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn ext_memo_basic_returns_correct_value() {
    let val = run_route(
        r#"
        memo fn double(n) { return n * 2 }
        server { get "/" { return double(5) } }
        "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(10.0));
}

#[test]
fn ext_memo_called_twice_same_result() {
    let val = run_route(
        r#"
        memo fn double(n) { return n * 2 }
        server { get "/" {
            let a = double(5)
            let b = double(5)
            return a + b
        } }
        "#,
    )
    .unwrap();
    // Both calls should return 10; 10 + 10 = 20
    assert_eq!(val.as_number(), Some(20.0));
}

#[test]
fn ext_memo_different_args_different_results() {
    let val = run_route(
        r#"
        memo fn square(n) { return n * n }
        server { get "/" {
            let a = square(3)
            let b = square(4)
            return a + b
        } }
        "#,
    )
    .unwrap();
    // 9 + 16 = 25
    assert_eq!(val.as_number(), Some(25.0));
}

#[test]
fn ext_memo_fibonacci() {
    let val = run_route(
        r#"
        memo fn fib(n) {
            if n <= 1 { return n }
            return fib(n - 1) + fib(n - 2)
        }
        server { get "/" { return fib(10) } }
        "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(55.0));
}

#[test]
fn ext_memo_string_arg() {
    let val = run_route(
        r#"
        memo fn greet(name) { return "Hello, " + name }
        server { get "/" { return greet("Ryo") } }
        "#,
    )
    .unwrap();
    assert_eq!(val.as_str_val(), Some("Hello, Ryo"));
}

// ─────────────────────────────────────────────────────────────────────────────
// §19 / §13 FOR-IN CONTINUE & WHILE CONTINUE
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn ext_for_in_continue_skip_negatives() {
    let val = run_route(
        r#"server { get "/" {
            let items = [-1, 2, -3, 4, -5, 6]
            let sum = 0
            for n in items {
                if n < 0 { continue }
                sum = sum + n
            }
            return sum
        } }"#,
    )
    .unwrap();
    // 2 + 4 + 6 = 12
    assert_eq!(val.as_number(), Some(12.0));
}

#[test]
fn ext_for_in_continue_count_skipped() {
    let val = run_route(
        r#"server { get "/" {
            let items = [1, 2, 3, 4, 5, 6]
            let evens = 0
            for n in items {
                if n % 2 != 0 { continue }
                evens = evens + 1
            }
            return evens
        } }"#,
    )
    .unwrap();
    // 2, 4, 6 → 3 evens
    assert_eq!(val.as_number(), Some(3.0));
}

#[test]
fn ext_for_in_continue_no_items_skipped() {
    let val = run_route(
        r#"server { get "/" {
            let sum = 0
            for n in [1, 2, 3] {
                if n > 100 { continue }
                sum = sum + n
            }
            return sum
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(6.0));
}

#[test]
fn ext_while_continue_odd_sum() {
    let val = run_route(
        r#"server { get "/" {
            let i = 0
            let sum = 0
            while i < 6 {
                i = i + 1
                if i % 2 == 0 { continue }
                sum = sum + i
            }
            return sum
        } }"#,
    )
    .unwrap();
    // odd numbers 1..5: 1 + 3 + 5 = 9
    assert_eq!(val.as_number(), Some(9.0));
}

#[test]
fn ext_while_continue_all_skipped() {
    let val = run_route(
        r#"server { get "/" {
            let i = 0
            let sum = 0
            while i < 5 {
                i = i + 1
                continue
                sum = sum + i
            }
            return sum
        } }"#,
    )
    .unwrap();
    // All iterations use continue so sum stays 0
    assert_eq!(val.as_number(), Some(0.0));
}

// ─────────────────────────────────────────────────────────────────────────────
// §44 MATH INTRINSICS (direct __math_* calls)
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn ext_math_sqrt_perfect_square() {
    let val = run_route(r#"server { get "/" { return __math_sqrt(16) } }"#).unwrap();
    assert_eq!(val.as_number(), Some(4.0));
}

#[test]
fn ext_math_sqrt_two() {
    let val = run_route(r#"server { get "/" { return __math_sqrt(2) } }"#).unwrap();
    let n = val.as_number().unwrap();
    assert!((n - 1.4142135623730951).abs() < 1e-10);
}

#[test]
fn ext_math_sqrt_zero() {
    let val = run_route(r#"server { get "/" { return __math_sqrt(0) } }"#).unwrap();
    assert_eq!(val.as_number(), Some(0.0));
}

#[test]
fn ext_math_pow_basic() {
    let val = run_route(r#"server { get "/" { return __math_pow(2, 10) } }"#).unwrap();
    assert_eq!(val.as_number(), Some(1024.0));
}

#[test]
fn ext_math_pow_zero_exponent() {
    let val = run_route(r#"server { get "/" { return __math_pow(5, 0) } }"#).unwrap();
    assert_eq!(val.as_number(), Some(1.0));
}

#[test]
fn ext_math_pow_square() {
    let val = run_route(r#"server { get "/" { return __math_pow(3, 3) } }"#).unwrap();
    assert_eq!(val.as_number(), Some(27.0));
}

#[test]
fn ext_math_sin_zero() {
    let val = run_route(r#"server { get "/" { return __math_sin(0) } }"#).unwrap();
    assert_eq!(val.as_number(), Some(0.0));
}

#[test]
fn ext_math_cos_zero() {
    let val = run_route(r#"server { get "/" { return __math_cos(0) } }"#).unwrap();
    assert_eq!(val.as_number(), Some(1.0));
}

#[test]
fn ext_math_log_one() {
    // ln(1) == 0
    let val = run_route(r#"server { get "/" { return __math_log(1) } }"#).unwrap();
    assert_eq!(val.as_number(), Some(0.0));
}

#[test]
fn ext_math_log_e() {
    // ln(e) ≈ 1.0
    let val = run_route(r#"server { get "/" { return __math_log(2.718281828459045) } }"#).unwrap();
    let n = val.as_number().unwrap();
    assert!((n - 1.0).abs() < 1e-10);
}

#[test]
fn ext_math_is_nan_zero() {
    let val = run_route(r#"server { get "/" { return __math_is_nan(0) } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(false));
}

#[test]
fn ext_math_is_nan_number() {
    let val = run_route(r#"server { get "/" { return __math_is_nan(42) } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(false));
}

#[test]
fn ext_math_is_finite_finite() {
    let val = run_route(r#"server { get "/" { return __math_is_finite(42) } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn ext_math_is_finite_zero() {
    let val = run_route(r#"server { get "/" { return __math_is_finite(0) } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn ext_math_exp_zero() {
    // e^0 = 1
    let val = run_route(r#"server { get "/" { return __math_exp(0) } }"#).unwrap();
    assert_eq!(val.as_number(), Some(1.0));
}

#[test]
fn ext_math_random_in_range() {
    let val = run_route(r#"server { get "/" { return __math_random() } }"#).unwrap();
    let n = val.as_number().unwrap();
    assert!(
        (0.0..1.0).contains(&n),
        "random() should be in [0, 1), got {}",
        n
    );
}

#[test]
fn ext_math_tan_zero() {
    let val = run_route(r#"server { get "/" { return __math_tan(0) } }"#).unwrap();
    assert_eq!(val.as_number(), Some(0.0));
}

// Number methods that correspond to math operations
#[test]
fn ext_num_method_abs_via_method() {
    // Ensure abs() as value method gives same result as __math intrinsic would
    let val = run_route(
        r#"server { get "/" {
            let x = -9
            return x.abs()
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(9.0));
}

#[test]
fn ext_num_method_chain_floor_on_result() {
    let val = run_route(
        r#"server { get "/" {
            let x = __math_sqrt(2)
            return x.floor()
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(1.0));
}

// ─────────────────────────────────────────────────────────────────────────────
// §46 REDIRECT BUILTIN
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn ext_redirect_returns_response() {
    let val = run_route(r#"server { get "/" { return redirect("/login") } }"#).unwrap();
    // redirect() should produce a Response value
    match val.kind() {
        ValueKind::Response(r) => {
            assert_eq!(r.status, 302, "redirect should use HTTP 302");
        }
        _ => panic!("Expected Response from redirect(), got {:?}", val),
    }
}

#[test]
fn ext_redirect_custom_path() {
    let val = run_route(r#"server { get "/" { return redirect("/dashboard") } }"#).unwrap();
    match val.kind() {
        ValueKind::Response(r) => {
            assert_eq!(r.status, 302);
        }
        _ => panic!("Expected Response"),
    }
}

// ─────────────────────────────────────────────────────────────────────────────
// §46 SLEEP BUILTIN
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn ext_sleep_zero_returns_null() {
    let val = run_route(
        r#"server { get "/" {
            sleep(0)
            return 1
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(1.0));
}

#[test]
fn ext_sleep_one_ms_completes() {
    let val = run_route(
        r#"server { get "/" {
            sleep(1)
            return "done"
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_str_val(), Some("done"));
}

// ─────────────────────────────────────────────────────────────────────────────
// §51 INDEX & FIELD ASSIGNMENT
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn ext_index_assign_list() {
    let val = run_route(
        r#"server { get "/" {
            let a = [1, 2, 3]
            a[1] = 99
            return a[1]
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(99.0));
}

#[test]
fn ext_index_assign_list_first() {
    let val = run_route(
        r#"server { get "/" {
            let a = [10, 20, 30]
            a[0] = 100
            return a[0]
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(100.0));
}

#[test]
fn ext_index_assign_does_not_affect_other_elements() {
    let val = run_route(
        r#"server { get "/" {
            let a = [1, 2, 3]
            a[1] = 99
            return a[0] + a[2]
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(4.0));
}

#[test]
fn ext_field_assign_map() {
    let val = run_route(
        r#"server { get "/" {
            let m = { x: 1, y: 2 }
            m.x = 42
            return m.x
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(42.0));
}

#[test]
fn ext_field_assign_does_not_affect_other_fields() {
    let val = run_route(
        r#"server { get "/" {
            let m = { x: 1, y: 2 }
            m.x = 42
            return m.y
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(2.0));
}

#[test]
fn ext_field_assign_new_key() {
    // Assigning to a key not in original map
    let val = run_route(
        r#"server { get "/" {
            let m = { x: 1 }
            m.y = 100
            return m.y
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(100.0));
}

#[test]
fn ext_nested_field_assign() {
    let val = run_route(
        r#"server { get "/" {
            let m = { point: { x: 1, y: 2 } }
            m.point.x = 10
            return m.point.x
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(10.0));
}

#[test]
fn ext_list_element_field_assign() {
    // Assign to a field of an object inside a list
    let val = run_route(
        r#"server { get "/" {
            let items = [{ name: "old" }, { name: "b" }]
            items[0].name = "new"
            return items[0].name
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_str_val(), Some("new"));
}

// ─────────────────────────────────────────────────────────────────────────────
// §2 VARIABLE SCOPING & SHADOWING
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn ext_shadow_in_if_branch() {
    // In Ryo, `let x = 99` inside an if block overwrites the outer binding
    // (dynamic / flat scoping). The final value of x is therefore 99.
    let val = run_route(
        r#"server { get "/" {
            let x = 1
            if true {
                let x = 99
            }
            return x
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(99.0));
}

#[test]
fn ext_shadow_in_else_branch() {
    // In Ryo, `let x = 99` inside an else block overwrites the outer binding
    // (dynamic / flat scoping). The final value of x is therefore 99.
    let val = run_route(
        r#"server { get "/" {
            let x = 1
            if false { } else {
                let x = 99
            }
            return x
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(99.0));
}

#[test]
fn ext_fn_does_not_access_outer_locals() {
    // Functions have their own scope; outer let variables
    // are not visible inside functions (closures aside)
    let val = run_route(
        r#"
        fn inner() { return 42 }
        server { get "/" {
            let x = 100
            return inner()
        } }
        "#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(42.0));
}

#[test]
fn ext_loop_var_scope_after_loop() {
    // A loop variable should remain accessible after the loop exits
    let val = run_route(
        r#"server { get "/" {
            let last = 0
            for i in range(1, 6) {
                last = i
            }
            return last
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(5.0));
}

// ─────────────────────────────────────────────────────────────────────────────
// §52 INTERPOLATED STRINGS WITH EXPRESSIONS & METHODS
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn ext_interpolation_method_call() {
    let val = run_route(
        r#"server { get "/" {
            let s = "world"
            return $"hello {s.to_upper()}"
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_str_val(), Some("hello WORLD"));
}

#[test]
fn ext_interpolation_number_method() {
    let val = run_route(
        r#"server { get "/" {
            let n = -7
            return $"abs is {n.abs()}"
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_str_val(), Some("abs is 7"));
}

#[test]
fn ext_interpolation_computed_expression() {
    let val = run_route(
        r#"server { get "/" {
            let a = 3
            let b = 4
            return $"sum is {a + b}"
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_str_val(), Some("sum is 7"));
}

#[test]
fn ext_interpolation_nested_property() {
    let val = run_route(
        r#"server { get "/" {
            let m = { name: "ryo" }
            return $"name: {m.name}"
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_str_val(), Some("name: ryo"));
}

#[test]
fn ext_interpolation_list_index() {
    let val = run_route(
        r#"server { get "/" {
            let items = ["a", "b", "c"]
            return $"first: {items[0]}"
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_str_val(), Some("first: a"));
}

// ─────────────────────────────────────────────────────────────────────────────
// COMPOUND / INTEGRATION TESTS
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn ext_compound_string_manipulation() {
    // Combine split, join, and string methods
    let val = run_route(
        r#"server { get "/" {
            let sentence = "  hello world  "
            let trimmed = sentence.trim()
            let words = trimmed.split(" ")
            return words.join("-")
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_str_val(), Some("hello-world"));
}

#[test]
fn ext_compound_list_build_and_process() {
    let val = run_route(
        r#"server { get "/" {
            let a = []
            a.push(1)
            a.push(2)
            a.push(3)
            let r = a.reverse()
            return r[0]
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(3.0));
}

#[test]
fn ext_compound_math_and_string() {
    let val = run_route(
        r#"server { get "/" {
            let n = __math_pow(2, 5)
            return n.to_str()
        } }"#,
    )
    .unwrap();
    let s = val.as_str_val().expect("expected string");
    assert!(s.contains("32"), "Expected '32' in '{}'", s);
}

#[test]
fn ext_compound_loop_builds_list() {
    let val = run_route(
        r#"server { get "/" {
            let result = []
            let i = 1
            loop {
                result.push(i)
                i = i + 1
                if i > 3 { break }
            }
            return result.len()
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(3.0));
}

#[test]
fn ext_compound_map_has_keys_and_values() {
    let val = run_route(
        r#"server { get "/" {
            let config = { host: "localhost", port: 8080 }
            let k_count = config.keys().len()
            let v_count = config.values().len()
            return k_count + v_count
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(4.0));
}

#[test]
fn ext_compound_flat_then_first() {
    let val = run_route(
        r#"server { get "/" {
            let nested = [[99, 2], [3, 4]]
            return nested.flat().first()
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(99.0));
}

#[test]
fn ext_compound_memo_in_loop() {
    let val = run_route(
        r#"
        memo fn triple(n) { return n * 3 }
        server { get "/" {
            let sum = 0
            for i in range(1, 4) {
                sum = sum + triple(i)
            }
            return sum
        } }
        "#,
    )
    .unwrap();
    // triple(1) + triple(2) + triple(3) = 3 + 6 + 9 = 18
    assert_eq!(val.as_number(), Some(18.0));
}

#[test]
fn ext_compound_contains_and_continue() {
    // Use list.contains to decide whether to skip
    let val = run_route(
        r#"server { get "/" {
            let skip = [2, 4, 6]
            let sum = 0
            for n in range(1, 8) {
                if skip.contains(n) { continue }
                sum = sum + n
            }
            return sum
        } }"#,
    )
    .unwrap();
    // 1 + 3 + 5 + 7 = 16
    assert_eq!(val.as_number(), Some(16.0));
}

#[test]
fn ext_compound_reverse_join_upper() {
    let val = run_route(
        r#"server { get "/" {
            let words = ["c", "b", "a"]
            let rev = words.reverse()
            let joined = rev.join(" ")
            return joined.to_upper()
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_str_val(), Some("A B C"));
}

#[test]
fn ext_compound_map_entries_iteration() {
    // entries() returns a list of [key, value] pairs; we count them
    let val = run_route(
        r#"server { get "/" {
            let m = { a: 1, b: 2, c: 3 }
            let pairs = m.entries()
            return pairs.len()
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_number(), Some(3.0));
}

// ─────────────────────────────────────────────────────────────────────────────
// ADDITIONAL EDGE CASES
// ─────────────────────────────────────────────────────────────────────────────

#[test]
fn ext_str_to_upper_already_upper() {
    let val = run_route(r#"server { get "/" { return "HELLO".to_upper() } }"#).unwrap();
    assert_eq!(val.as_str_val(), Some("HELLO"));
}

#[test]
fn ext_str_to_lower_already_lower() {
    let val = run_route(r#"server { get "/" { return "hello".to_lower() } }"#).unwrap();
    assert_eq!(val.as_str_val(), Some("hello"));
}

#[test]
fn ext_str_trim_only_whitespace() {
    let val = run_route(r#"server { get "/" { return "   ".trim() } }"#).unwrap();
    assert_eq!(val.as_str_val(), Some(""));
}

#[test]
fn ext_str_contains_empty_string() {
    // Every string contains the empty string
    let val = run_route(r#"server { get "/" { return "hello".contains("") } }"#).unwrap();
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn ext_num_abs_float() {
    let val = run_route(r#"server { get "/" { let n = -3.14; return n.abs() } }"#).unwrap();
    let n = val.as_number().unwrap();
    assert!((n - 3.14).abs() < 1e-10);
}

#[test]
fn ext_list_reverse_empty() {
    let val = run_route(r#"server { get "/" { let r = [].reverse(); return r.len() } }"#).unwrap();
    assert_eq!(val.as_number(), Some(0.0));
}

#[test]
fn ext_list_join_empty_sep() {
    let val = run_route(r#"server { get "/" { return ["a", "b", "c"].join("") } }"#).unwrap();
    assert_eq!(val.as_str_val(), Some("abc"));
}

#[test]
fn ext_list_flat_already_flat() {
    let val = run_route(r#"server { get "/" { return [1, 2, 3].flat().len() } }"#).unwrap();
    assert_eq!(val.as_number(), Some(3.0));
}

#[test]
fn ext_map_has_after_insert() {
    // insert() returns the new map; verify the new key is present via has()
    // by mutating in-place with field assign instead (insert returns a new map
    // but its runtime type must support has())
    let val = run_route(
        r#"server { get "/" {
            let m = { a: 1 }
            m.b = 2
            return m.has("b")
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn ext_math_pow_fractional_exponent() {
    // 4^0.5 == 2.0 (square root via pow)
    let val = run_route(r#"server { get "/" { return __math_pow(4, 0.5) } }"#).unwrap();
    let n = val.as_number().unwrap();
    assert!((n - 2.0).abs() < 1e-10);
}

#[test]
fn ext_loop_zero_iterations_with_break_condition_initially_true() {
    let val = run_route(
        r#"server { get "/" {
            let ran = false
            loop {
                ran = true
                break
            }
            return ran
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn ext_str_split_and_check_contains() {
    let val = run_route(
        r#"server { get "/" {
            let parts = "hello,world,ryo".split(",")
            return parts.contains("world")
        } }"#,
    )
    .unwrap();
    assert_eq!(val.as_bool(), Some(true));
}

#[test]
fn ext_memo_zero_arg_equivalent() {
    // memo fn with no args called multiple times should return same value
    let val = run_route(
        r#"
        memo fn answer() { return 42 }
        server { get "/" {
            let a = answer()
            let b = answer()
            return a == b
        } }
        "#,
    )
    .unwrap();
    assert_eq!(val.as_bool(), Some(true));
}
