/// Pure SQL query builders for the Ryo ORM.
///
/// All functions return SQL strings and a Vec of positional parameters.
/// No database connection is touched here.
use super::{Condition, OrmModelMeta};
use ryo_value::value::Value;

/// Render a conjunctive `WHERE` clause and its bound parameters.
///
/// List-valued `in` / `not in` conditions expand to `field IN (?, ?, …)` with
/// one parameter per element (an empty list folds to the constant `0`/`1`, since
/// `IN ()` is not valid SQL). Every other operator renders as `field op ?`.
/// Returns `("", [])` when there are no conditions; the clause includes its
/// leading space (`" WHERE …"`).
fn render_where(conditions: &[Condition]) -> (String, Vec<Value>) {
    if conditions.is_empty() {
        return (String::new(), Vec::new());
    }
    let mut clauses: Vec<String> = Vec::with_capacity(conditions.len());
    let mut params: Vec<Value> = Vec::new();
    for c in conditions {
        let op = c.op.to_ascii_lowercase();
        if (op == "in" || op == "not in")
            && let Some(list) = c.value.as_list()
        {
            let items: Vec<Value> = list.iter().cloned().collect();
            drop(list);
            if items.is_empty() {
                clauses.push(if op == "in" { "0" } else { "1" }.to_string());
            } else {
                let kw = if op == "not in" { "NOT IN" } else { "IN" };
                let ph = vec!["?"; items.len()].join(", ");
                clauses.push(format!("{} {} ({})", c.field, kw, ph));
                params.extend(items);
            }
        } else {
            clauses.push(format!("{} {} ?", c.field, c.op));
            params.push(c.value.clone());
        }
    }
    (format!(" WHERE {}", clauses.join(" AND ")), params)
}

// ── SELECT builders ───────────────────────────────────────────

/// Build `SELECT * FROM {table} WHERE pk = ?`  
/// Returns `(sql, params)`.
pub fn build_find(meta: &OrmModelMeta, pk: &Value) -> (String, Vec<Value>) {
    let sql = format!(
        "SELECT * FROM {} WHERE {} = ?",
        meta.table, meta.primary_key
    );
    (sql, vec![pk.clone()])
}

/// Build `SELECT * FROM {table}` with optional WHERE / ORDER / LIMIT / OFFSET.
pub fn build_select(
    meta: &OrmModelMeta,
    conditions: &[Condition],
    order_by: Option<&(String, String)>,
    limit: Option<i64>,
    offset: Option<i64>,
) -> (String, Vec<Value>) {
    let mut sql = format!("SELECT * FROM {}", meta.table);
    let (where_sql, params) = render_where(conditions);
    sql.push_str(&where_sql);

    if let Some((field, dir)) = order_by {
        let dir_str = if dir.eq_ignore_ascii_case("desc") {
            "DESC"
        } else {
            "ASC"
        };
        sql.push_str(&format!(" ORDER BY {} {}", field, dir_str));
    }

    if let Some(n) = limit {
        sql.push_str(&format!(" LIMIT {}", n));
    }

    if let Some(n) = offset {
        sql.push_str(&format!(" OFFSET {}", n));
    }

    (sql, params)
}

/// Build `SELECT COUNT(*) FROM {table}` with optional WHERE.
pub fn build_count(meta: &OrmModelMeta, conditions: &[Condition]) -> (String, Vec<Value>) {
    let mut sql = format!("SELECT COUNT(*) as count FROM {}", meta.table);
    let (where_sql, params) = render_where(conditions);
    sql.push_str(&where_sql);
    (sql, params)
}

/// Build `SELECT * FROM {table} WHERE {fk_field} = ?`
/// Used for eager-loading HasMany / HasOne relations.
pub fn build_select_where_fk(
    meta: &OrmModelMeta,
    fk_field: &str,
    fk_val: &Value,
) -> (String, Vec<Value>) {
    let sql = format!("SELECT * FROM {} WHERE {} = ?", meta.table, fk_field);
    (sql, vec![fk_val.clone()])
}

// ── INSERT / UPDATE ───────────────────────────────────────────

/// Build `INSERT INTO {table} (fields...) VALUES (?, ?, ...)`
pub fn build_insert(meta: &OrmModelMeta, fields: &[(&str, &Value)]) -> (String, Vec<Value>) {
    let col_names: Vec<&str> = fields.iter().map(|(k, _)| *k).collect();
    let placeholders = vec!["?"; col_names.len()].join(", ");
    let sql = format!(
        "INSERT INTO {} ({}) VALUES ({})",
        meta.table,
        col_names.join(", "),
        placeholders
    );
    let params: Vec<Value> = fields.iter().map(|(_, v)| (*v).clone()).collect();
    (sql, params)
}

/// Build `INSERT INTO {table} (fields...) VALUES (?, ?, ...), (?, ?, ...)`
pub fn build_insert_many(
    meta: &OrmModelMeta,
    columns: &[&str],
    records: &[Vec<Value>],
) -> (String, Vec<Value>) {
    let placeholders = format!("({})", vec!["?"; columns.len()].join(", "));
    let all_placeholders = vec![placeholders; records.len()].join(", ");

    let sql = format!(
        "INSERT INTO {} ({}) VALUES {}",
        meta.table,
        columns.join(", "),
        all_placeholders
    );

    let mut params = Vec::with_capacity(columns.len() * records.len());
    for record in records {
        for val in record {
            params.push(val.clone());
        }
    }

    (sql, params)
}

/// Build `UPDATE {table} SET field=?, ... WHERE pk = ?`
pub fn build_update(
    meta: &OrmModelMeta,
    fields: &[(&str, &Value)],
    pk_value: &Value,
) -> (String, Vec<Value>) {
    let sets: Vec<String> = fields.iter().map(|(k, _)| format!("{} = ?", k)).collect();
    let sql = format!(
        "UPDATE {} SET {} WHERE {} = ?",
        meta.table,
        sets.join(", "),
        meta.primary_key
    );
    let mut params: Vec<Value> = fields.iter().map(|(_, v)| (*v).clone()).collect();
    params.push(pk_value.clone());
    (sql, params)
}

/// Build an optimistic-locking UPDATE (spec §6.5):
/// `UPDATE t SET …, version = version + 1 WHERE pk = ? AND version = ?`.
/// `fields` must exclude both the primary key and the version column. Params are
/// the field values, then the pk, then the expected version. Pair with a
/// `changes == 0` check to detect a lost update (`E-RCACHE-030`).
pub fn build_update_optimistic(
    meta: &OrmModelMeta,
    fields: &[(&str, &Value)],
    pk_value: &Value,
    version_field: &str,
    expected_version: &Value,
) -> (String, Vec<Value>) {
    let mut sets: Vec<String> = fields.iter().map(|(k, _)| format!("{} = ?", k)).collect();
    sets.push(format!("{vf} = {vf} + 1", vf = version_field));
    let sql = format!(
        "UPDATE {} SET {} WHERE {} = ? AND {} = ?",
        meta.table,
        sets.join(", "),
        meta.primary_key,
        version_field
    );
    let mut params: Vec<Value> = fields.iter().map(|(_, v)| (*v).clone()).collect();
    params.push(pk_value.clone());
    params.push(expected_version.clone());
    (sql, params)
}

/// Build `DELETE FROM {table} WHERE pk = ?`
pub fn build_delete_by_pk(meta: &OrmModelMeta, pk_value: &Value) -> (String, Vec<Value>) {
    let sql = format!("DELETE FROM {} WHERE {} = ?", meta.table, meta.primary_key);
    (sql, vec![pk_value.clone()])
}

/// Build `DELETE FROM {table}` with optional WHERE conditions.
pub fn build_delete_where(meta: &OrmModelMeta, conditions: &[Condition]) -> (String, Vec<Value>) {
    let mut sql = format!("DELETE FROM {}", meta.table);
    let (where_sql, params) = render_where(conditions);
    sql.push_str(&where_sql);
    (sql, params)
}

/// Build `UPDATE {table} SET field=?, ... WHERE conditions`
pub fn build_update_where(
    meta: &OrmModelMeta,
    update_fields: &[(&str, &Value)],
    conditions: &[Condition],
) -> (String, Vec<Value>) {
    let sets: Vec<String> = update_fields
        .iter()
        .map(|(k, _)| format!("{} = ?", k))
        .collect();
    let mut sql = format!("UPDATE {} SET {}", meta.table, sets.join(", "));
    let mut params: Vec<Value> = update_fields.iter().map(|(_, v)| (*v).clone()).collect();

    let (where_sql, where_params) = render_where(conditions);
    sql.push_str(&where_sql);
    params.extend(where_params);

    (sql, params)
}
