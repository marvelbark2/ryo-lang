use ryo_lang::server::query::{extract_path_params, parse_query};

// ═══════════════════════════════════════════════════════════════════════════
// QUERY STRING PARSING TESTS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn parse_empty_query() {
    let result = parse_query("");
    assert!(result.is_empty());
}

#[test]
fn parse_single_param() {
    let result = parse_query("name=Ada");
    assert_eq!(result.get("name").unwrap(), "Ada");
}

#[test]
fn parse_multiple_params() {
    let result = parse_query("a=1&b=2&c=3");
    assert_eq!(result.get("a").unwrap(), "1");
    assert_eq!(result.get("b").unwrap(), "2");
    assert_eq!(result.get("c").unwrap(), "3");
}

#[test]
fn parse_param_no_value() {
    let result = parse_query("key");
    assert_eq!(result.get("key").unwrap(), "");
}

#[test]
fn parse_param_empty_value() {
    let result = parse_query("key=");
    assert_eq!(result.get("key").unwrap(), "");
}

#[test]
fn parse_url_encoded_space_plus() {
    let result = parse_query("name=Ada+Lovelace");
    assert_eq!(result.get("name").unwrap(), "Ada Lovelace");
}

#[test]
fn parse_url_encoded_percent() {
    let result = parse_query("name=Ada%20Lovelace");
    assert_eq!(result.get("name").unwrap(), "Ada Lovelace");
}

#[test]
fn parse_url_encoded_special_chars() {
    let result = parse_query("q=hello%26world");
    assert_eq!(result.get("q").unwrap(), "hello&world");
}

#[test]
fn parse_empty_parts_skipped() {
    let result = parse_query("a=1&&b=2");
    assert_eq!(result.get("a").unwrap(), "1");
    assert_eq!(result.get("b").unwrap(), "2");
}

#[test]
fn parse_duplicate_keys_last_wins() {
    let result = parse_query("a=1&a=2");
    assert_eq!(result.get("a").unwrap(), "2");
}

#[test]
fn parse_complex_query() {
    let result = parse_query("name=Ada&age=30&city=London&active=true");
    assert_eq!(result.len(), 4);
    assert_eq!(result.get("name").unwrap(), "Ada");
    assert_eq!(result.get("age").unwrap(), "30");
    assert_eq!(result.get("city").unwrap(), "London");
    assert_eq!(result.get("active").unwrap(), "true");
}

#[test]
fn parse_query_with_equals_in_value() {
    let result = parse_query("expr=a=b");
    // split_once means key=expr, value=a=b
    assert_eq!(result.get("expr").unwrap(), "a=b");
}

// ═══════════════════════════════════════════════════════════════════════════
// PATH PARAMETER EXTRACTION TESTS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn extract_no_params() {
    let params = extract_path_params("/users", "/users");
    assert!(params.is_empty());
}

#[test]
fn extract_single_param() {
    let params = extract_path_params("/users/{id}", "/users/42");
    assert_eq!(params.get("id").unwrap(), "42");
}

#[test]
fn extract_multiple_params() {
    let params = extract_path_params("/users/{userId}/posts/{postId}", "/users/1/posts/5");
    assert_eq!(params.get("userId").unwrap(), "1");
    assert_eq!(params.get("postId").unwrap(), "5");
}

#[test]
fn extract_param_string_value() {
    let params = extract_path_params("/users/{name}", "/users/Ada");
    assert_eq!(params.get("name").unwrap(), "Ada");
}

#[test]
fn extract_no_match_different_lengths() {
    let params = extract_path_params("/users/{id}", "/users/42/extra");
    // Only extracts matching segments
    assert_eq!(params.get("id").unwrap(), "42");
}

#[test]
fn extract_root_path() {
    let params = extract_path_params("/", "/");
    assert!(params.is_empty());
}

#[test]
fn extract_deeply_nested_params() {
    let params = extract_path_params(
        "/api/{version}/users/{id}/posts/{postId}",
        "/api/v2/users/42/posts/99",
    );
    assert_eq!(params.get("version").unwrap(), "v2");
    assert_eq!(params.get("id").unwrap(), "42");
    assert_eq!(params.get("postId").unwrap(), "99");
}
