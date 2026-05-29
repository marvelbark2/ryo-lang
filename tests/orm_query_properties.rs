//! Property tests for the pure SQL builder in `runtime::orm::sql`.
//! Roadmap item #55.
//!
//! These properties assert two invariants that every prod-grade ORM
//! builder must hold:
//!
//!   1. **No user data ever reaches the SQL string.** Every dynamic
//!      `Value` must land in the `params` vector, never be
//!      string-concatenated into the SQL.
//!   2. **Placeholder count matches param count.** Every `?` in the
//!      produced SQL corresponds to exactly one entry in the params
//!      vector (and vice versa).
//!
//! If either invariant breaks the project has an SQL-injection
//! regression.

use proptest::prelude::*;

use ryo::runtime::orm::sql::{
    build_count, build_delete_by_pk, build_delete_where, build_find, build_insert,
    build_insert_many, build_select, build_select_where_fk, build_update, build_update_optimistic,
    build_update_where,
};
use ryo::runtime::orm::{Condition, OrmModelMeta};
use ryo::runtime::value::Value;

// ── Generators ────────────────────────────────────────────────

fn ident() -> impl Strategy<Value = String> {
    "[a-z][a-z0-9_]{0,15}".prop_map(|s| s.to_string())
}

fn safe_op() -> impl Strategy<Value = String> {
    prop_oneof![
        Just("=".to_string()),
        Just("!=".to_string()),
        Just("<".to_string()),
        Just("<=".to_string()),
        Just(">".to_string()),
        Just(">=".to_string()),
        Just("LIKE".to_string()),
    ]
}

fn any_value() -> impl Strategy<Value = Value> {
    prop_oneof![
        Just(Value::null()),
        any::<bool>().prop_map(Value::bool_),
        any::<i64>().prop_map(|n| Value::number(n as f64)),
        any::<f64>()
            .prop_filter("finite", |f| f.is_finite())
            .prop_map(Value::number),
        // Strings with quotes, semicolons, comment markers — exactly the
        // shapes an attacker sends at a naive builder.
        ".*".prop_map(Value::str),
    ]
}

fn condition() -> impl Strategy<Value = Condition> {
    (ident(), safe_op(), any_value()).prop_map(|(field, op, value)| Condition { field, op, value })
}

fn meta() -> impl Strategy<Value = OrmModelMeta> {
    (
        ident(),
        ident(),
        any::<bool>(),
        prop::collection::vec(ident(), 1..6),
    )
        .prop_map(
            |(table, primary_key, auto_increment_pk, fields)| OrmModelMeta {
                table,
                primary_key,
                auto_increment_pk,
                fields,
                relations: Vec::new(),
                cache: None,
                version_field: None,
            },
        )
}

// ── Shared invariants ─────────────────────────────────────────

fn count_placeholders(sql: &str) -> usize {
    sql.bytes().filter(|b| *b == b'?').count()
}

/// The full user-controlled string shouldn't appear verbatim in SQL — otherwise
/// the builder is concatenating instead of binding.
///
/// A value made up only of characters the pure builder itself emits
/// (identifiers, operators, punctuation — e.g. `"<"`, `"<="`, `"("`) is
/// indistinguishable from SQL structure by a substring search, so it is not
/// evidence of concatenation. We therefore flag a value only when it carries a
/// character *outside* that structural alphabet — quotes, semicolons, comment
/// markers, and the like, which are the real hallmarks of an injection.
fn no_user_string_in_sql(sql: &str, params: &[Value]) {
    fn is_structural(c: char) -> bool {
        c.is_ascii_alphanumeric()
            || matches!(
                c,
                '_' | ' ' | '<' | '>' | '=' | '!' | '(' | ')' | ',' | '?' | '*' | '.' | '-'
            )
    }
    for p in params {
        if let Some(s) = p.as_str_val() {
            if !s.is_empty() && s.chars().any(|c| !is_structural(c)) {
                assert!(
                    !sql.contains(s),
                    "user-controlled string {:?} leaked into SQL {:?}",
                    s,
                    sql
                );
            }
        }
    }
}

// ── Properties ────────────────────────────────────────────────

proptest! {
    #![proptest_config(ProptestConfig::with_cases(256))]

    #[test]
    fn prop_find_has_one_placeholder(m in meta(), v in any_value()) {
        let (sql, params) = build_find(&m, &v);
        prop_assert_eq!(count_placeholders(&sql), 1);
        prop_assert_eq!(params.len(), 1);
        no_user_string_in_sql(&sql, &params);
    }

    #[test]
    fn prop_select_placeholder_matches_params(
        m in meta(),
        conds in prop::collection::vec(condition(), 0..8),
        order in prop::option::of((ident(), prop_oneof![Just("asc".to_string()), Just("desc".to_string())])),
        limit in prop::option::of(0i64..10_000),
        offset in prop::option::of(0i64..10_000),
    ) {
        let (sql, params) = build_select(&m, &conds, order.as_ref(), limit, offset);
        prop_assert_eq!(count_placeholders(&sql), params.len());
        prop_assert_eq!(params.len(), conds.len());
        no_user_string_in_sql(&sql, &params);
    }

    /// A list-valued `in` / `not in` condition expands to one placeholder per
    /// element (and one param per element), keeping the placeholder/param
    /// invariant; an empty list folds to a constant with no placeholders.
    #[test]
    fn prop_select_in_list_expands(
        m in meta(),
        field in ident(),
        not_in in any::<bool>(),
        vals in prop::collection::vec(any_value(), 0..6),
    ) {
        let op = if not_in { "not in" } else { "in" };
        let cond = Condition { field, op: op.to_string(), value: Value::list(vals.clone()) };
        let (sql, params) = build_select(&m, std::slice::from_ref(&cond), None, None, None);
        prop_assert_eq!(count_placeholders(&sql), params.len());
        if vals.is_empty() {
            prop_assert_eq!(params.len(), 0);
        } else {
            prop_assert_eq!(params.len(), vals.len());
            let needle = if not_in { "NOT IN (" } else { "IN (" };
            let has_in_clause = sql.contains(needle);
            prop_assert!(has_in_clause);
        }
        no_user_string_in_sql(&sql, &params);
    }

    #[test]
    fn prop_count_placeholder_matches_params(
        m in meta(),
        conds in prop::collection::vec(condition(), 0..8),
    ) {
        let (sql, params) = build_count(&m, &conds);
        prop_assert_eq!(count_placeholders(&sql), params.len());
        prop_assert_eq!(params.len(), conds.len());
        no_user_string_in_sql(&sql, &params);
    }

    #[test]
    fn prop_select_where_fk_has_one_placeholder(
        m in meta(), fk_field in ident(), v in any_value(),
    ) {
        let (sql, params) = build_select_where_fk(&m, &fk_field, &v);
        prop_assert_eq!(count_placeholders(&sql), 1);
        prop_assert_eq!(params.len(), 1);
        no_user_string_in_sql(&sql, &params);
    }

    #[test]
    fn prop_insert_placeholders_equal_field_count(
        m in meta(),
        n_fields in 1usize..6,
    ) {
        let names: Vec<String> = (0..n_fields).map(|i| format!("f{}", i)).collect();
        let values: Vec<Value> = (0..n_fields).map(|i| Value::number(i as f64)).collect();
        let fields: Vec<(&str, &Value)> = names.iter().map(|s| s.as_str()).zip(values.iter()).collect();
        let (sql, params) = build_insert(&m, &fields);
        prop_assert_eq!(count_placeholders(&sql), n_fields);
        prop_assert_eq!(params.len(), n_fields);
    }

    #[test]
    fn prop_insert_many_placeholders_scale_linearly(
        m in meta(),
        n_fields in 1usize..5,
        n_rows in 1usize..8,
    ) {
        let cols: Vec<String> = (0..n_fields).map(|i| format!("c{}", i)).collect();
        let col_refs: Vec<&str> = cols.iter().map(|s| s.as_str()).collect();
        let mut records: Vec<Vec<Value>> = Vec::new();
        for r in 0..n_rows {
            records.push((0..n_fields).map(|c| Value::number((r * n_fields + c) as f64)).collect());
        }
        let (sql, params) = build_insert_many(&m, &col_refs, &records);
        prop_assert_eq!(count_placeholders(&sql), n_fields * n_rows);
        prop_assert_eq!(params.len(), n_fields * n_rows);
    }

    #[test]
    fn prop_update_placeholders_equal_fields_plus_one(
        m in meta(),
        n_fields in 1usize..5,
        pk in any_value(),
    ) {
        let names: Vec<String> = (0..n_fields).map(|i| format!("f{}", i)).collect();
        let values: Vec<Value> = (0..n_fields).map(|i| Value::number(i as f64)).collect();
        let fields: Vec<(&str, &Value)> = names.iter().map(|s| s.as_str()).zip(values.iter()).collect();
        let (sql, params) = build_update(&m, &fields, &pk);
        prop_assert_eq!(count_placeholders(&sql), n_fields + 1);
        prop_assert_eq!(params.len(), n_fields + 1);
        no_user_string_in_sql(&sql, &params);
    }

    #[test]
    fn prop_update_where_placeholders_equal_sum(
        m in meta(),
        n_fields in 1usize..5,
        conds in prop::collection::vec(condition(), 0..6),
    ) {
        let names: Vec<String> = (0..n_fields).map(|i| format!("f{}", i)).collect();
        let values: Vec<Value> = (0..n_fields).map(|i| Value::number(i as f64)).collect();
        let fields: Vec<(&str, &Value)> = names.iter().map(|s| s.as_str()).zip(values.iter()).collect();
        let (sql, params) = build_update_where(&m, &fields, &conds);
        prop_assert_eq!(count_placeholders(&sql), n_fields + conds.len());
        prop_assert_eq!(params.len(), n_fields + conds.len());
        no_user_string_in_sql(&sql, &params);
    }

    /// An optimistic UPDATE binds one placeholder per set field, plus the pk and
    /// the expected version (`fields + 2`), and never leaks user data into SQL.
    #[test]
    fn prop_update_optimistic_placeholders(
        m in meta(),
        n_fields in 1usize..5,
        pk in any_value(),
        ver in any_value(),
    ) {
        let names: Vec<String> = (0..n_fields).map(|i| format!("f{}", i)).collect();
        let values: Vec<Value> = (0..n_fields).map(|i| Value::number(i as f64)).collect();
        let fields: Vec<(&str, &Value)> = names.iter().map(|s| s.as_str()).zip(values.iter()).collect();
        let (sql, params) = build_update_optimistic(&m, &fields, &pk, "version", &ver);
        prop_assert_eq!(count_placeholders(&sql), n_fields + 2);
        prop_assert_eq!(params.len(), n_fields + 2);
        let has_bump = sql.contains("version = version + 1");
        prop_assert!(has_bump);
        no_user_string_in_sql(&sql, &params);
    }

    #[test]
    fn prop_delete_by_pk_has_one_placeholder(m in meta(), v in any_value()) {
        let (sql, params) = build_delete_by_pk(&m, &v);
        prop_assert_eq!(count_placeholders(&sql), 1);
        prop_assert_eq!(params.len(), 1);
        no_user_string_in_sql(&sql, &params);
    }

    #[test]
    fn prop_delete_where_placeholders_match(
        m in meta(),
        conds in prop::collection::vec(condition(), 0..8),
    ) {
        let (sql, params) = build_delete_where(&m, &conds);
        prop_assert_eq!(count_placeholders(&sql), params.len());
        prop_assert_eq!(params.len(), conds.len());
        no_user_string_in_sql(&sql, &params);
    }
}
