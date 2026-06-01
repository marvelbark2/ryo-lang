//! Evaluation of GraphQL-style fetch blocks (`Type.find(pk) { … }` /
//! `Type.all(args) { … }`) — the read surface of the relational cache
//! (spec/trees-ryo.md §5).
//!
//! A fetch lowers to the cache-aware ORM primitives (§5.11): the base resolves a
//! node or collection via `__orm_find` / the query builder, then the selection
//! set projects the requested scalars and resolves each selected relation
//! (recursively, with optional per-relation filter/sort/page arguments). Because
//! relation resolution goes back through the query builder, the node and
//! collection caches are consulted at every level for free.

use std::collections::HashMap;
use std::sync::Arc;

use ryo_compiler::ast::{Arg, Expr, ExprKind, FieldSel};
use ryo_db::orm::{self, OrmRelation, OrmRelationKind};
use ryo_value::control::RuntimeControl;
use ryo_value::value::{FieldStore, GcCell, RyoMap, StructInstance, StructLayout, Value};

use super::Executor;

impl Executor {
    /// Evaluate a `Fetch { base, selection }` expression.
    pub(super) async fn eval_fetch(
        &mut self,
        base: &Expr,
        selection: &[FieldSel],
    ) -> Result<Value, RuntimeControl> {
        let (value, model) = self.eval_fetch_base(base).await?;
        let model = match model.or_else(|| model_of_value(&value)) {
            Some(m) => m,
            // Not ORM-backed data (or an empty collection) — nothing to resolve.
            None => return Ok(value),
        };
        self.resolve_selection(value, &model, selection).await
    }

    /// Evaluate the base of a fetch. For the direct entries `Type.find(pk)`,
    /// `Type.all(args)` and `Type.first(args)` (receiver is a literal model name)
    /// the arguments are translated into a cache-aware ORM query so root filters
    /// and projection apply. Anything else (e.g. a `query()…all()` chain) is
    /// evaluated normally and its model inferred from the result.
    async fn eval_fetch_base(
        &mut self,
        base: &Expr,
    ) -> Result<(Value, Option<String>), RuntimeControl> {
        if let ExprKind::Call(callee, args) = &base.kind
            && let ExprKind::Member(recv, verb) = &callee.kind
            && let ExprKind::Ident(model) = &recv.kind
            && orm::get_model(model).is_some()
        {
            match verb.as_str() {
                "find" | "get" => {
                    let pk = match args.first() {
                        Some(a) => self.eval_expr(a.expr()).await?,
                        None => Value::null(),
                    };
                    let v = orm_call("__orm_find", &[Value::str(model), pk]).await?;
                    return Ok((v, Some(model.clone())));
                }
                "all" | "first" => {
                    let qb = orm_call("__orm_query", &[Value::str(model)]).await?;
                    self.apply_fetch_args(&qb, args).await?;
                    let terminal = if verb == "first" {
                        "__orm_qb_first"
                    } else {
                        "__orm_qb_fetch"
                    };
                    let v = orm_call(terminal, &[qb]).await?;
                    return Ok((v, Some(model.clone())));
                }
                _ => {}
            }
        }
        // Generic: evaluate the call and infer the model from the result.
        let v = self.eval_expr(base).await?;
        Ok((v, None))
    }

    /// Translate fetch-block arguments onto a query builder: `sort` → order_by,
    /// `first`/`limit` → limit, `offset` → offset, and any other `name: value`
    /// into an equality filter (or `IN` when the value is a list). `after`,
    /// `ttl` and compound `where:` are accepted but not yet honored (v1).
    async fn apply_fetch_args(&mut self, qb: &Value, args: &[Arg]) -> Result<(), RuntimeControl> {
        for arg in args {
            let Arg::Named(name, expr) = arg else {
                continue; // positional args are not meaningful on a collection fetch
            };
            let value = self.eval_expr(expr).await?;
            match name.as_str() {
                "sort" => {
                    if let Some(s) = value.as_str_val() {
                        let (col, dir) = match s.strip_prefix('-') {
                            Some(rest) => (rest, "desc"),
                            None => (s, "asc"),
                        };
                        orm_call(
                            "__orm_qb_order",
                            &[qb.clone(), Value::str(col), Value::str(dir)],
                        )
                        .await?;
                    }
                }
                "first" | "limit" => {
                    let n = value.as_number().unwrap_or(0.0);
                    orm_call("__orm_qb_limit", &[qb.clone(), Value::number(n)]).await?;
                }
                "offset" => {
                    let n = value.as_number().unwrap_or(0.0);
                    orm_call("__orm_qb_offset", &[qb.clone(), Value::number(n)]).await?;
                }
                "ttl" => {
                    // Per-call-site collection TTL override (§5.9). The builtin
                    // accepts a duration or a plain ms number.
                    orm_call("__orm_qb_ttl", &[qb.clone(), value]).await?;
                }
                // Cursor pagination / compound `where:` are out of scope for v1.
                "after" | "where" => {}
                field => {
                    let op = if value.as_list().is_some() { "in" } else { "=" };
                    orm_call(
                        "__orm_qb_where",
                        &[qb.clone(), Value::str(field), Value::str(op), value],
                    )
                    .await?;
                }
            }
        }
        Ok(())
    }

    /// Apply a selection set to a fetch result (a node, a collection, or null).
    #[async_recursion::async_recursion]
    async fn resolve_selection(
        &mut self,
        value: Value,
        model: &str,
        selection: &[FieldSel],
    ) -> Result<Value, RuntimeControl> {
        if value.is_null() {
            return Ok(Value::null());
        }
        // A collection resolves as a *batch*: every selected relation is loaded
        // once across all rows (a single `… WHERE <join> IN (…)` query) rather
        // than one query per row, eliminating the N+1 (§5.5). Singular nodes fall
        // through to the per-node path.
        if let Some(list) = value.as_list() {
            let items: Vec<Value> = list.iter().cloned().collect();
            drop(list);
            return Ok(Value::list(
                self.resolve_selection_list(items, model, selection).await?,
            ));
        }
        self.resolve_selection_one(value, model, selection).await
    }

    /// Resolve a selection against a single node. An empty selection returns the
    /// whole node unchanged (§5.1); otherwise the result is projected to exactly
    /// the selected scalars plus each selected relation, resolved recursively.
    async fn resolve_selection_one(
        &mut self,
        node: Value,
        model: &str,
        selection: &[FieldSel],
    ) -> Result<Value, RuntimeControl> {
        if selection.is_empty() {
            return Ok(node);
        }
        let Some(inst) = node.as_struct_instance() else {
            return Ok(node);
        };
        let Some(meta) = orm::get_model(model) else {
            return Ok(node);
        };

        let mut projected = RyoMap::with_capacity(selection.len());
        for field in selection {
            let out_key: Arc<str> = Arc::from(field.alias.as_deref().unwrap_or(&field.name));

            if let Some(rel) = meta.relations.iter().find(|r| r.field == field.name) {
                let related = self.resolve_relation(&node, &meta.primary_key, rel, field).await?;
                projected.insert(out_key, related);
            } else {
                // Scalar projection: copy the column straight off the node.
                let scalar = {
                    let fields = inst.fields.lock().unwrap();
                    fields.get(field.name.as_str()).cloned().unwrap_or(Value::null())
                };
                projected.insert(out_key, scalar);
            }
        }

        Ok(Value::struct_instance(StructInstance {
            type_name: model.into(),
            fields: GcCell::new(projected.into()),
        }))
    }

    /// Load a selected relation off `parent` and resolve its sub-selection. Plural
    /// relations honor the field's filter/sort/page arguments; singular relations
    /// resolve to a node or `null`.
    async fn resolve_relation(
        &mut self,
        parent: &Value,
        parent_pk: &str,
        rel: &OrmRelation,
        field: &FieldSel,
    ) -> Result<Value, RuntimeControl> {
        let related = match rel.kind {
            OrmRelationKind::BelongsTo => {
                let fk = field_of(parent, &rel.fk);
                if fk.is_null() {
                    Value::null()
                } else {
                    orm_call("__orm_find", &[Value::str(&rel.target), fk]).await?
                }
            }
            OrmRelationKind::HasOne | OrmRelationKind::HasMany => {
                let pk = field_of(parent, parent_pk);
                let qb = orm_call("__orm_query", &[Value::str(&rel.target)]).await?;
                orm_call(
                    "__orm_qb_where",
                    &[
                        qb.clone(),
                        Value::str(&rel.fk),
                        Value::str("="),
                        pk,
                    ],
                )
                .await?;
                self.apply_fetch_args(&qb, &field.args).await?;
                if matches!(rel.kind, OrmRelationKind::HasOne) {
                    orm_call("__orm_qb_first", &[qb]).await?
                } else {
                    orm_call("__orm_qb_fetch", &[qb]).await?
                }
            }
        };

        self.resolve_selection(related, &rel.target, &field.selection).await
    }

    /// Batched projection of a collection. Scalars are copied per row; each
    /// selected relation is resolved **once across the whole batch** (one
    /// `… WHERE <join> IN (…)` query, then grouped back to each row), so a
    /// fetch over N rows with relations costs O(depth) queries, not O(N).
    #[async_recursion::async_recursion]
    async fn resolve_selection_list(
        &mut self,
        items: Vec<Value>,
        model: &str,
        selection: &[FieldSel],
    ) -> Result<Vec<Value>, RuntimeControl> {
        if items.is_empty() || selection.is_empty() {
            return Ok(items);
        }
        let Some(meta) = orm::get_model(model) else {
            return Ok(items);
        };

        // Compiled projection plan, built once for the whole batch (#3): the
        // output field names (selection order) become a single shared slot
        // layout, so every projected row stores only a `[Value]` slot array —
        // no per-row keys, no per-field relation scan, no per-row type-name.
        let ty: Arc<str> = Arc::from(model);
        let out_keys: Vec<Arc<str>> = selection
            .iter()
            .map(|f| Arc::from(f.alias.as_deref().unwrap_or(&f.name)))
            .collect();
        let layout = StructLayout::new(ty.clone(), out_keys.iter().cloned());
        // Per slot: the source scalar field, or `None` for a relation (pass 2).
        let scalar_srcs: Vec<Option<&str>> = selection
            .iter()
            .map(|f| {
                if meta.relations.iter().any(|r| r.field == f.name) {
                    None
                } else {
                    Some(f.name.as_str())
                }
            })
            .collect();

        // Pass 1: per-row slot array; scalars filled, relation slots left null. A
        // non-struct element (e.g. null) gets no projection and passes through.
        let mut rows: Vec<Option<Box<[Value]>>> = items
            .iter()
            .map(|item| {
                let inst = item.as_struct_instance()?;
                let fields = inst.fields.lock().unwrap();
                let mut vals: Box<[Value]> =
                    (0..selection.len()).map(|_| Value::null()).collect();
                for (i, src) in scalar_srcs.iter().enumerate() {
                    if let Some(src) = src {
                        vals[i] = fields.get(src).cloned().unwrap_or(Value::null());
                    }
                }
                Some(vals)
            })
            .collect();

        // Pass 2: one batched load per selected relation, filling its slot.
        for (i, field) in selection.iter().enumerate() {
            let Some(rel) = meta.relations.iter().find(|r| r.field == field.name) else {
                continue;
            };
            let resolved = self
                .resolve_relation_batched(&items, &meta.primary_key, rel, field)
                .await?;
            for (row, val) in rows.iter_mut().zip(resolved) {
                if let Some(vals) = row {
                    vals[i] = val;
                }
            }
        }

        Ok(rows
            .into_iter()
            .zip(items)
            .map(|(slot, original)| match slot {
                Some(vals) => Value::struct_instance(StructInstance {
                    type_name: ty.clone(),
                    fields: GcCell::new(FieldStore::from_slots(layout.clone(), vals)),
                }),
                None => original,
            })
            .collect())
    }

    /// Resolve one selected relation for an entire batch of `parents` at once,
    /// returning one value per parent (aligned by index). Issues a single
    /// `WHERE <join> IN (…)` query, then maps/groups the rows back.
    #[async_recursion::async_recursion]
    async fn resolve_relation_batched(
        &mut self,
        parents: &[Value],
        parent_pk: &str,
        rel: &OrmRelation,
        field: &FieldSel,
    ) -> Result<Vec<Value>, RuntimeControl> {
        let rargs = self.parse_relation_args(&field.args).await?;
        match rel.kind {
            // many-to-one: gather each parent's FK, load the referenced targets in
            // one query keyed by the target's primary key, map back.
            OrmRelationKind::BelongsTo => {
                let keys: Vec<Value> = parents.iter().map(|p| field_of(p, &rel.fk)).collect();
                let distinct = distinct_non_null(&keys);
                let target_pk = orm::get_model(&rel.target)
                    .map(|m| m.primary_key)
                    .unwrap_or_else(|| "id".to_string());
                let children = if distinct.is_empty() {
                    Vec::new()
                } else {
                    self.batched_query(&rel.target, &target_pk, &distinct, &rargs.filters, None, &rargs.ttl)
                        .await?
                };
                let index = index_by_key(&children, &target_pk);
                let aligned: Vec<Value> = keys
                    .iter()
                    .map(|k| index.get(&key_string(k)).cloned().unwrap_or(Value::null()))
                    .collect();
                self.resolve_selection_list(aligned, &rel.target, &field.selection)
                    .await
            }
            // one-to-many / one-to-one: load all children whose FK is in the parent
            // PK set in one query, group by FK, then page each group in memory
            // (a single batched LIMIT can't express a per-parent limit).
            OrmRelationKind::HasMany | OrmRelationKind::HasOne => {
                let pks: Vec<Value> = parents.iter().map(|p| field_of(p, parent_pk)).collect();
                let distinct = distinct_non_null(&pks);
                let children = if distinct.is_empty() {
                    Vec::new()
                } else {
                    self.batched_query(&rel.target, &rel.fk, &distinct, &rargs.filters, rargs.order.clone(), &rargs.ttl)
                        .await?
                };
                let groups = group_by_key(children, &rel.fk);

                // Build each parent's paged group, flattened so the sub-selection
                // recurses across all children at once; remember the chunk sizes.
                let mut counts: Vec<usize> = Vec::with_capacity(pks.len());
                let mut flat: Vec<Value> = Vec::new();
                for pk in &pks {
                    let mut g = groups.get(&key_string(pk)).cloned().unwrap_or_default();
                    if let Some(off) = rargs.offset.filter(|o| *o > 0) {
                        let off = (off as usize).min(g.len());
                        g.drain(0..off);
                    }
                    if let Some(lim) = rargs.limit {
                        g.truncate(lim.max(0) as usize);
                    }
                    counts.push(g.len());
                    flat.extend(g);
                }
                let resolved = self
                    .resolve_selection_list(flat, &rel.target, &field.selection)
                    .await?;

                let mut it = resolved.into_iter();
                let is_one = matches!(rel.kind, OrmRelationKind::HasOne);
                Ok(counts
                    .into_iter()
                    .map(|c| {
                        let chunk: Vec<Value> = it.by_ref().take(c).collect();
                        if is_one {
                            chunk.into_iter().next().unwrap_or(Value::null())
                        } else {
                            Value::list(chunk)
                        }
                    })
                    .collect())
            }
        }
    }

    /// Parse relation arguments into uniform parts (filters/sort/ttl apply to the
    /// batched query; first/limit/offset are per-parent, applied after grouping).
    async fn parse_relation_args(&mut self, args: &[Arg]) -> Result<RelArgs, RuntimeControl> {
        let mut r = RelArgs::default();
        for arg in args {
            let Arg::Named(name, expr) = arg else {
                continue;
            };
            let value = self.eval_expr(expr).await?;
            match name.as_str() {
                "sort" => {
                    if let Some(s) = value.as_str_val() {
                        r.order = Some(match s.strip_prefix('-') {
                            Some(rest) => (rest.to_string(), "desc".to_string()),
                            None => (s.to_string(), "asc".to_string()),
                        });
                    }
                }
                "first" | "limit" => r.limit = value.as_number().map(|n| n as i64),
                "offset" => r.offset = value.as_number().map(|n| n as i64),
                "ttl" => r.ttl = Some(value),
                "after" | "where" => {}
                field => {
                    let op = if value.as_list().is_some() { "in" } else { "=" };
                    r.filters.push((field.to_string(), op.to_string(), value));
                }
            }
        }
        Ok(r)
    }

    /// Run one `SELECT … WHERE <in_col> IN (in_vals) [filters] [order] [ttl]`
    /// through the cache-aware query builder, returning the rows.
    async fn batched_query(
        &mut self,
        target: &str,
        in_col: &str,
        in_vals: &[Value],
        filters: &[(String, String, Value)],
        order: Option<(String, String)>,
        ttl: &Option<Value>,
    ) -> Result<Vec<Value>, RuntimeControl> {
        let qb = orm_call("__orm_query", &[Value::str(target)]).await?;
        orm_call(
            "__orm_qb_where",
            &[
                qb.clone(),
                Value::str(in_col),
                Value::str("in"),
                Value::list(in_vals.to_vec()),
            ],
        )
        .await?;
        for (f, op, v) in filters {
            orm_call(
                "__orm_qb_where",
                &[qb.clone(), Value::str(f), Value::str(op), v.clone()],
            )
            .await?;
        }
        if let Some((col, dir)) = order {
            orm_call(
                "__orm_qb_order",
                &[qb.clone(), Value::str(&col), Value::str(&dir)],
            )
            .await?;
        }
        if let Some(t) = ttl {
            orm_call("__orm_qb_ttl", &[qb.clone(), t.clone()]).await?;
        }
        let result = orm_call("__orm_qb_fetch", &[qb]).await?;
        Ok(result
            .as_list()
            .map(|l| l.iter().cloned().collect())
            .unwrap_or_default())
    }
}

/// Uniform (batch-applicable) relation arguments, separated from the per-parent
/// paging args (`first`/`offset`) which are applied after grouping.
#[derive(Default)]
struct RelArgs {
    order: Option<(String, String)>,
    limit: Option<i64>,
    offset: Option<i64>,
    ttl: Option<Value>,
    filters: Vec<(String, String, Value)>,
}

/// Read a scalar field off a struct-instance value (`null` if absent).
fn field_of(value: &Value, name: &str) -> Value {
    value
        .as_struct_instance()
        .map(|inst| {
            inst.fields
                .lock()
                .unwrap()
                .get(name)
                .cloned()
                .unwrap_or(Value::null())
        })
        .unwrap_or(Value::null())
}

/// Infer the ORM model backing a fetch result from a struct instance's type
/// name, or the first element of a collection.
fn model_of_value(value: &Value) -> Option<String> {
    if let Some(inst) = value.as_struct_instance() {
        return Some(inst.type_name.to_string());
    }
    if let Some(list) = value.as_list() {
        return list
            .iter()
            .find_map(|v| v.as_struct_instance().map(|i| i.type_name.to_string()));
    }
    None
}

/// Invoke an ORM builtin, flattening its `Option<Result<…>>` into a single
/// `RuntimeControl`-typed result.
async fn orm_call(name: &str, args: &[Value]) -> Result<Value, RuntimeControl> {
    ryo_db::orm_builtins::call(name, args)
        .await
        .ok_or_else(|| RuntimeControl::Error(format!("ORM builtin {name} returned None")))?
        .map_err(RuntimeControl::Error)
}

/// Stable string key for a join value, used to map/group batched relation rows.
/// Numbers and strings (the only legal key types) compare by value; integral
/// floats normalize so a parent PK and a child FK read from SQLite match.
fn key_string(v: &Value) -> String {
    if let Some(n) = v.as_number() {
        if n.is_finite() && n.fract() == 0.0 {
            return (n as i64).to_string();
        }
        return n.to_string();
    }
    if let Some(s) = v.as_str_val() {
        return s.to_string();
    }
    if v.is_null() {
        return "\u{0}null".to_string();
    }
    v.stringify()
}

/// Distinct, non-null join keys (preserving first-seen order) for an `IN (…)`.
fn distinct_non_null(keys: &[Value]) -> Vec<Value> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for k in keys {
        if !k.is_null() && seen.insert(key_string(k)) {
            out.push(k.clone());
        }
    }
    out
}

/// Index rows by a column's value (last write wins; used for unique-PK targets).
fn index_by_key(rows: &[Value], col: &str) -> HashMap<String, Value> {
    let mut m = HashMap::with_capacity(rows.len());
    for row in rows {
        let k = field_of(row, col);
        if !k.is_null() {
            m.insert(key_string(&k), row.clone());
        }
    }
    m
}

/// Group rows by a column's value (used to fan child rows back to their parent).
fn group_by_key(rows: Vec<Value>, col: &str) -> HashMap<String, Vec<Value>> {
    let mut m: HashMap<String, Vec<Value>> = HashMap::new();
    for row in rows {
        let k = field_of(&row, col);
        if !k.is_null() {
            m.entry(key_string(&k)).or_default().push(row);
        }
    }
    m
}
