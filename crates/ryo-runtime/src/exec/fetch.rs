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

use std::sync::Arc;

use ryo_compiler::ast::{Arg, Expr, ExprKind, FieldSel};
use ryo_db::orm::{self, OrmRelation, OrmRelationKind};
use ryo_value::control::RuntimeControl;
use ryo_value::value::{GcCell, RyoMap, StructInstance, Value};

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
        // A collection resolves element-wise.
        if let Some(list) = value.as_list() {
            let items: Vec<Value> = list.iter().cloned().collect();
            drop(list);
            let mut out = Vec::with_capacity(items.len());
            for item in items {
                out.push(self.resolve_selection_one(item, model, selection).await?);
            }
            return Ok(Value::list(out));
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
            type_name: model.to_string(),
            fields: GcCell::new(projected),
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
        return Some(inst.type_name.clone());
    }
    if let Some(list) = value.as_list() {
        return list
            .iter()
            .find_map(|v| v.as_struct_instance().map(|i| i.type_name.clone()));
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
