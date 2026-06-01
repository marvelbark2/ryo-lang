use std::collections::HashMap;
use std::sync::Arc;

use rustc_hash::FxHashMap;
use ryo_builtins::call_builtin;
use ryo_compiler::ast::*;
use ryo_value::control::RuntimeControl;
use ryo_value::protocol::TelemetryNamespace;
use ryo_value::value::{LambdaDef, LazyOp, LazyStreamDef, ResourceKind, RyoMap, StreamDef, Value};

use ryo_value::value::StructInstance;

use super::helpers::{eval_binary, member_target_hint, truthy};
use super::{Executor, VarRef, static_sql_arg};

impl Executor {
    pub(super) fn eval_simple(&self, expr: &Expr) -> Option<Value> {
        use ExprKind::*;
        match &expr.kind {
            Null => Some(Value::null()),
            Bool(b) => Some(Value::bool_(*b)),
            Number(n) => Some(Value::number(*n)),
            Str(s) => Some(Value::str(s.as_str())),
            Ident(_name) => {
                let id: usize = expr.id.0 as usize;
                if id < self.resolutions.len()
                    && let Some(VarRef::Local(slot)) = self.resolutions[id]
                        && let Some(frame) = self.frames.last() {
                            return Some(self.locals_slab[frame.base + slot as usize].clone());
                        }
                None
            }
            // Binary op where both sides are also simple — avoids 2× Box<Future>.
            // Only handles non-short-circuit numeric / comparison ops.
            Binary(left, op, right) => {
                use BinOp::*;
                // Skip short-circuit ops (need proper lazy eval).
                match op {
                    And | Or => return None,
                    _ => {}
                }
                let l = self.eval_simple(left)?;
                let r = self.eval_simple(right)?;
                // Fast numeric paths only; fall back to full eval_expr for strings/durations.
                let (lv, rv) = match (l.as_number(), r.as_number()) {
                    (Some(a), Some(b)) => (a, b),
                    _ => {
                        // String equality/inequality fast path.
                        match op {
                            Eq => {
                                return Some(Value::bool_(l == r));
                            }
                            Ne => {
                                return Some(Value::bool_(l != r));
                            }
                            _ => return None,
                        }
                    }
                };
                match op {
                    Add => Some(Value::number(lv + rv)),
                    Sub => Some(Value::number(lv - rv)),
                    Mul => Some(Value::number(lv * rv)),
                    Div => {
                        if rv == 0.0 {
                            None // let full eval_expr report the error
                        } else {
                            Some(Value::number(lv / rv))
                        }
                    }
                    Mod => Some(Value::number(lv % rv)),
                    Eq => Some(Value::bool_(lv == rv)),
                    Ne => Some(Value::bool_(lv != rv)),
                    Lt => Some(Value::bool_(lv < rv)),
                    Lte => Some(Value::bool_(lv <= rv)),
                    Gt => Some(Value::bool_(lv > rv)),
                    Gte => Some(Value::bool_(lv >= rv)),
                    And | Or => unreachable!(),
                }
            }
            // Unary negation/not where the operand is also simple.
            Unary(op, rhs) => {
                let v = self.eval_simple(rhs)?;
                match op {
                    UnOp::Not => Some(Value::bool_(!truthy(&v))),
                    UnOp::Neg => v.as_number().map(|n| Value::number(-n)),
                }
            }
            // Map/struct field access on a simple object — covers `user.name`, `req.body`, etc.
            // Only handles map and struct_instance (most common cases); falls through for
            // method calls (those go to eval_expr which has the full dispatch table).
            Member(obj, field) => {
                let base = self.eval_simple(obj)?;
                if let Some(m) = base.as_map() {
                    return Some(m.get(field.as_str()).cloned().unwrap_or(Value::null()));
                }
                if let Some(inst) = base.as_struct_instance() {
                    let fields = inst.fields.lock().unwrap();
                    return Some(fields.get(field.as_str()).cloned().unwrap_or(Value::null()));
                }
                None
            }
            _ => None,
        }
    }

    #[async_recursion::async_recursion]
    pub async fn eval_expr(&mut self, expr: &Expr) -> Result<Value, RuntimeControl> {
        use ExprKind::*;

        // Per-expression trace: shows which ExprKind reaches the full async interpreter.
        // eval_simple handles the common fast cases (literals, local reads, arithmetic,
        // comparisons) so only complex expressions (calls, member access, etc.) appear here.
        #[cfg(feature = "trace")]
        {
            let kind_name = match &expr.kind {
                ExprKind::Null => "Null",
                ExprKind::Bool(_) => "Bool",
                ExprKind::Number(_) => "Number",
                ExprKind::Duration(_) => "Duration",
                ExprKind::Str(_) => "Str",
                ExprKind::InterpolatedStr(_) => "InterpolatedStr",
                ExprKind::Ident(_) => "Ident",
                ExprKind::Binary(_, _, _) => "Binary",
                ExprKind::Unary(_, _) => "Unary",
                ExprKind::Call(_, _) => "Call",
                ExprKind::Member(_, _) => "Member",
                ExprKind::Index(_, _) => "Index",
                ExprKind::List(_) => "List",
                ExprKind::Map(_) => "Map",
                ExprKind::Lambda(_, _) => "Lambda",
                ExprKind::Pipe(_, _) => "Pipe",
                ExprKind::Stream(_) => "Stream",
                ExprKind::ParallelStream { .. } => "ParallelStream",
                ExprKind::Html(_) => "Html",
                ExprKind::IsType(_, _) => "IsType",
                ExprKind::Assign(_, _) => "Assign",
                ExprKind::TraceBlock { .. } => "TraceBlock",
                ExprKind::ForceThrow(_) => "ForceThrow",
                ExprKind::Coalesce(_, _) => "Coalesce",
                ExprKind::Catch(_, _) => "Catch",
                ExprKind::Match { .. } => "Match",
                ExprKind::StructInit(_, _) => "StructInit",
                ExprKind::FieldAssign(_, _, _) => "FieldAssign",
                ExprKind::IndexAssign(_, _, _) => "IndexAssign",
                ExprKind::OptMember(_, _) => "OptMember",
                ExprKind::ShCmd { .. } => "ShCmd",
                ExprKind::ShBlock { .. } => "ShBlock",
                _ => "Other",
            };
            eprintln!("[TRACE][EXPR  ] {kind_name}");
        }

        self.check_cancelled()?;
        match &expr.kind {
            Null => Ok(Value::null()),
            Bool(b) => Ok(Value::bool_(*b)),
            Number(n) => Ok(Value::number(*n)),
            Duration(nanos) => Ok(Value::duration(*nanos)),
            Str(s) => Ok(Value::str(s.as_str())),

            InterpolatedStr(exprs) => {
                let mut result = String::new();
                for e in exprs {
                    match &e.kind {
                        ExprKind::Str(s) => result.push_str(s),
                        _ => {
                            let val: Value = match self.eval_simple(e) {
                                Some(v) => v,
                                None => self.eval_expr(e).await?,
                            };
                            result.push_str(&val.stringify());
                        }
                    }
                }
                Ok(Value::str(result))
            }

            Ident(name) => {
                // 1) If the resolver mapped this expr to a local slot, read locals first.
                let id: usize = expr.id.0 as usize;
                if id < self.resolutions.len()
                    && let Some(VarRef::Local(slot)) = self.resolutions[id]
                    && let Some(frame) = self.frames.last()
                {
                    let idx = frame.base + slot as usize;
                    // Guard against out-of-bounds access caused by stale resolver
                    // slots in streaming/eval contexts where locals_slab is
                    // shorter than expected.
                    if idx < self.locals_slab.len() {
                        return Ok(self.locals_slab[idx].copy_ref());
                    }
                }

                // 2) Otherwise, fallback to env (globals/top-level)
                if let Some(val) = self.env.get(name) {
                    return Ok(val.copy_ref());
                }

                // 3) ORM model name: `User`, `Post`, etc. evaluate to an OrmModel resource
                //    so that `User.find(1)` dispatches to the ORM builtins.
                if ryo_db::orm::get_model(name).is_some() {
                    use ryo_value::value::ResourceDef;
                    let mut fields = HashMap::new();
                    fields.insert(Arc::from("name"), Value::str(name));
                    return Ok(Value::resource(ResourceDef {
                        kind: ResourceKind::OrmModel,
                        fields: ryo_value::value::GcCell::new(fields),
                        handle: Arc::new(std::sync::Mutex::new(None)),
                    }));
                }

                // 4) HTTP client name: `StripeAPI`, `GitHub`, etc. evaluate to an
                //    HttpClient resource so that `StripeAPI.getCustomer(...)` dispatches.
                if ryo_http_client::is_client(name) {
                    use ryo_value::value::ResourceDef;
                    let mut fields = HashMap::new();
                    fields.insert(Arc::from("name"), Value::str(name));
                    return Ok(Value::resource(ResourceDef {
                        kind: ResourceKind::HttpClient,
                        fields: ryo_value::value::GcCell::new(fields),
                        handle: Arc::new(std::sync::Mutex::new(None)),
                    }));
                }

                // 5) Telemetry namespaces: trace, metric, log
                if let Some(ns) = TelemetryNamespace::parse(name.as_str()) {
                    use ryo_value::value::ResourceDef;
                    let mut fields = HashMap::new();
                    fields.insert(Arc::from("name"), Value::str(name));
                    let telemetry_kind = match ns {
                        TelemetryNamespace::Trace => ResourceKind::TelemetryNsTrace,
                        TelemetryNamespace::Metric => ResourceKind::TelemetryNsMetric,
                        TelemetryNamespace::Log => ResourceKind::TelemetryNsLog,
                    };
                    return Ok(Value::resource(ResourceDef {
                        kind: telemetry_kind,
                        fields: ryo_value::value::GcCell::new(fields),
                        handle: Arc::new(std::sync::Mutex::new(None)),
                    }));
                }

                // 6) Shell namespace: sh
                if name.as_str() == "sh" {
                    use ryo_value::value::ResourceDef;
                    return Ok(Value::resource(ResourceDef {
                        kind: ResourceKind::ShNs,
                        fields: ryo_value::value::GcCell::new(HashMap::new()),
                        handle: Arc::new(std::sync::Mutex::new(None)),
                    }));
                }

                // 7) Mail namespace: mail
                // Always available; method calls will error at runtime if no config registered.
                if name.as_str() == "mail" {
                    use ryo_value::value::ResourceDef;
                    return Ok(Value::resource(ResourceDef {
                        kind: ResourceKind::MailNs,
                        fields: ryo_value::value::GcCell::new(HashMap::new()),
                        handle: Arc::new(std::sync::Mutex::new(None)),
                    }));
                }

                // 7b) Upload namespace: upload (for upload.fixture())
                if name.as_str() == "upload" {
                    use ryo_value::value::ResourceDef;
                    return Ok(Value::resource(ResourceDef {
                        kind: ResourceKind::UploadNs,
                        fields: ryo_value::value::GcCell::new(HashMap::new()),
                        handle: Arc::new(std::sync::Mutex::new(None)),
                    }));
                }

                // 7c) Duration namespace: duration (for duration.from_seconds() etc.)
                if name.as_str() == "duration" {
                    use ryo_value::value::ResourceDef;
                    return Ok(Value::resource(ResourceDef {
                        kind: ResourceKind::DurationNs,
                        fields: ryo_value::value::GcCell::new(HashMap::new()),
                        handle: Arc::new(std::sync::Mutex::new(None)),
                    }));
                }

                // 8) Config service namespaces: database, cache, queue, storage, secrets
                //    Resolves to a ConfigServiceNs resource with the kind name.
                if ryo_value::config_registry::has_kind(name) {
                    use ryo_value::value::ResourceDef;
                    let mut fields = HashMap::new();
                    fields.insert(Arc::from("kind"), Value::str(name));
                    return Ok(Value::resource(ResourceDef {
                        kind: ResourceKind::ConfigServiceNs,
                        fields: ryo_value::value::GcCell::new(fields),
                        handle: Arc::new(std::sync::Mutex::new(None)),
                    }));
                }

                Err(RuntimeControl::Error(format!(
                    "Undefined variable '{name}'"
                )))
            }

            Unary(op, rhs) => {
                let v = match self.eval_simple(rhs) {
                    Some(v) => v,
                    None => self.eval_expr(rhs).await?,
                };
                match op {
                    UnOp::Not => Ok(Value::bool_(!truthy(&v))),
                    UnOp::Neg => {
                        if let Some(n) = v.as_duration_nanos() {
                            return Ok(Value::duration(-n));
                        }
                        match v.as_number() {
                            Some(n) => Ok(Value::number(-n)),
                            None => Err(RuntimeControl::Error(
                                "Unary '-' expects number or duration".into(),
                            )),
                        }
                    }
                }
            }

            Binary(left, op, right) => {
                // Short-circuit for logical operators: don't evaluate rhs
                // if lhs already determines the result.
                match op {
                    BinOp::Or => {
                        let l = match self.eval_simple(left) {
                            Some(v) => v,
                            None => self.eval_expr(left).await?,
                        };
                        if truthy(&l) {
                            return Ok(l);
                        }
                        return match self.eval_simple(right) {
                            Some(v) => Ok(v),
                            None => self.eval_expr(right).await,
                        };
                    }
                    BinOp::And => {
                        let l = match self.eval_simple(left) {
                            Some(v) => v,
                            None => self.eval_expr(left).await?,
                        };
                        if !truthy(&l) {
                            return Ok(l);
                        }
                        return match self.eval_simple(right) {
                            Some(v) => Ok(v),
                            None => self.eval_expr(right).await,
                        };
                    }
                    _ => {}
                }
                // Use sync fast-path for simple operands to avoid Box<dyn Future> allocs.
                let l = match self.eval_simple(left) {
                    Some(v) => v,
                    None => self.eval_expr(left).await?,
                };
                let r = match self.eval_simple(right) {
                    Some(v) => v,
                    None => self.eval_expr(right).await?,
                };
                eval_binary(op, l, r)
            }

            Call(callee, args) => {
                let has_named = args.iter().any(|a| a.is_named());

                // FAST PATH: pre-resolved user function index (no string hash)
                let call_id = expr.id.0 as usize;
                let fn_idx_opt = if call_id < self.call_resolutions.len() {
                    self.call_resolutions[call_id]
                } else {
                    None
                };

                // Ultra-fast path: pre-resolved function with ≤8 positional args — use
                // a stack buffer to avoid a heap Vec allocation entirely.
                if let Some(fn_idx) = fn_idx_opt
                    && !has_named
                    && args.len() <= 8
                {
                    let mut buf = [
                        Value::null(),
                        Value::null(),
                        Value::null(),
                        Value::null(),
                        Value::null(),
                        Value::null(),
                        Value::null(),
                        Value::null(),
                    ];
                    let n = args.len();
                    for (i, a) in args.iter().enumerate() {
                        buf[i] = match self.eval_simple(a.expr()) {
                            Some(v) => v,
                            None => self.eval_expr(a.expr()).await?,
                        };
                    }
                    return self.execute_user_fn(fn_idx, &buf[..n]).await;
                }

                // Fast path for builtin Ident calls with ≤8 positional args —
                // use a stack buffer and bypass the Vec allocation.
                if fn_idx_opt.is_none()
                    && !has_named
                    && args.len() <= 8
                    && matches!(callee.kind, ExprKind::Ident(_))
                {
                    let mut buf = [
                        Value::null(),
                        Value::null(),
                        Value::null(),
                        Value::null(),
                        Value::null(),
                        Value::null(),
                        Value::null(),
                        Value::null(),
                    ];
                    let n = args.len();
                    for (i, a) in args.iter().enumerate() {
                        // Inline Map literal construction to avoid an AR-boxed
                        // eval_expr call for the very common `builtin({...})` pattern.
                        buf[i] = if let ExprKind::Map(entries) = &a.expr().kind {
                            let mut map = RyoMap::with_capacity(entries.len());
                            for (k, vexpr) in entries {
                                let key: Arc<str> = match k {
                                    MapKey::Ident(s) => s.clone(),
                                    MapKey::Str(s) => s.clone(),
                                };
                                let val = match self.eval_simple(vexpr) {
                                    Some(v) => v,
                                    None => {
                                        // Fast path: pre-resolved user fn call with ≤8
                                        // all-positional simple args — call execute_user_fn
                                        // directly to skip the AR BoxFuture allocation.
                                        if let ExprKind::Call(inner_callee, inner_args) =
                                            &vexpr.kind
                                            && inner_args.len() <= 8
                                            && inner_args.iter().all(|a| !a.is_named())
                                        {
                                            let cid = vexpr.id.0 as usize;
                                            if let Some(fn_idx) =
                                                self.call_resolutions.get(cid).copied().flatten()
                                            {
                                                let _ = inner_callee; // callee already resolved
                                                let mut cbuf = [
                                                    Value::null(),
                                                    Value::null(),
                                                    Value::null(),
                                                    Value::null(),
                                                    Value::null(),
                                                    Value::null(),
                                                    Value::null(),
                                                    Value::null(),
                                                ];
                                                let cn = inner_args.len();
                                                let mut all_simple = true;
                                                for (j, ca) in inner_args.iter().enumerate() {
                                                    match self.eval_simple(ca.expr()) {
                                                        Some(v) => cbuf[j] = v,
                                                        None => {
                                                            all_simple = false;
                                                            break;
                                                        }
                                                    }
                                                }
                                                if all_simple {
                                                    // Try sync first — avoids ~20ns BoxFuture allocation.
                                                    if let Some(v) = self.try_execute_user_fn_sync(
                                                        fn_idx,
                                                        &cbuf[..cn],
                                                    ) {
                                                        v
                                                    } else {
                                                        self.execute_user_fn(fn_idx, &cbuf[..cn])
                                                            .await?
                                                    }
                                                } else {
                                                    self.eval_expr(vexpr).await?
                                                }
                                            } else {
                                                self.eval_expr(vexpr).await?
                                            }
                                        } else {
                                            self.eval_expr(vexpr).await?
                                        }
                                    }
                                };
                                map.insert_new(key, val);
                            }
                            Value::map(map)
                        } else {
                            match self.eval_simple(a.expr()) {
                                Some(v) => v,
                                None => self.eval_expr(a.expr()).await?,
                            }
                        };
                    }
                    let arg_slice = &buf[..n];
                    if let ExprKind::Ident(name) = &callee.kind {
                        if name == "take" && n == 2 {
                            let take_n = arg_slice[1].as_number().ok_or_else(|| {
                                RuntimeControl::Error(
                                    "take() second argument must be a number".into(),
                                )
                            })? as usize;
                            if arg_slice[0].as_lazy_stream().is_some() {
                                let items = self
                                    .materialize_pipeline(&arg_slice[0], &[], Some(take_n))
                                    .await?;
                                return Ok(Value::list(items));
                            } else if arg_slice[0].as_stream().is_some() {
                                let items = self
                                    .collect_stream_items(&arg_slice[0], Some(take_n))
                                    .await?;
                                return Ok(Value::list(items));
                            } else if arg_slice[0].as_list().is_some() {
                                let list = arg_slice[0].as_list().unwrap().clone();
                                let taken: Vec<Value> = list.into_iter().take(take_n).collect();
                                return Ok(Value::list(taken));
                            }
                        }
                        if let Some(result) = self.handle_pipeline_builtin(name, arg_slice).await? {
                            return Ok(result);
                        }
                        if let Some(res) = call_builtin(name, arg_slice).await {
                            #[cfg(feature = "trace")]
                            eprintln!("[TRACE][BASYNC] {name}(arity={})", arg_slice.len());
                            let val = res.map_err(RuntimeControl::Error)?;
                            if name == "reject" {
                                return Err(RuntimeControl::Return(val));
                            }
                            return Ok(val);
                        }
                        if let Some(fn_idx) = self.funcs.get_index(name) {
                            return self.execute_user_fn(fn_idx, arg_slice).await;
                        }
                        if let Some(store_decl) = self.funcs.store_defs.get(name.as_str()).cloned()
                        {
                            return self.instantiate_store(&store_decl).await;
                        }
                    }
                    // Fall through to general path if nothing matched
                }

                let arg_vals: Vec<Value> = if !has_named {
                    // Fast path: all positional, no reordering needed
                    let mut vals = Vec::with_capacity(args.len());
                    for a in args {
                        let v = match self.eval_simple(a.expr()) {
                            Some(v) => v,
                            None => self.eval_expr(a.expr()).await?,
                        };
                        vals.push(v);
                    }
                    vals
                } else {
                    // Named args: evaluate all, then reorder to match parameter positions
                    let mut evaled: Vec<(Option<String>, Value)> = Vec::with_capacity(args.len());
                    for a in args {
                        let val = match self.eval_simple(a.expr()) {
                            Some(v) => v,
                            None => self.eval_expr(a.expr()).await?,
                        };
                        evaled.push((a.name().map(|s| s.to_string()), val));
                    }
                    if let Some(fn_idx) = fn_idx_opt {
                        let params: Vec<String> = self
                            .funcs
                            .get(fn_idx)
                            .params
                            .iter()
                            .map(|p| p.name.clone())
                            .collect();
                        let mut result = vec![Value::null(); params.len().max(evaled.len())];
                        let mut pos_idx = 0;
                        for (name, val) in &evaled {
                            if name.is_none() {
                                result[pos_idx] = val.clone();
                                pos_idx += 1;
                            }
                        }
                        for (name, val) in evaled {
                            if let Some(n) = name
                                && let Some(idx) = params.iter().position(|p| p == &n) {
                                    result[idx] = val;
                                }
                        }
                        // Trim trailing nulls that are beyond param count
                        result.truncate(params.len());
                        result
                    } else {
                        // Unknown function, just use positional order of values
                        evaled.into_iter().map(|(_, v)| v).collect()
                    }
                };

                // FAST PATH: pre-resolved user function index (no string hash)
                if let Some(fn_idx) = fn_idx_opt {
                    return self.execute_user_fn(fn_idx, &arg_vals).await;
                }

                // declared function with builtin function
                if let ExprKind::Ident(name) = &callee.kind {
                    // Special handling for take() on streams/lazy/lists
                    if name == "take" && arg_vals.len() == 2 {
                        let n = arg_vals[1].as_number().ok_or_else(|| {
                            RuntimeControl::Error("take() second argument must be a number".into())
                        })? as usize;
                        if arg_vals[0].as_lazy_stream().is_some() {
                            let items = self
                                .materialize_pipeline(&arg_vals[0], &[], Some(n))
                                .await?;
                            return Ok(Value::list(items));
                        } else if arg_vals[0].as_stream().is_some() {
                            let items = self.collect_stream_items(&arg_vals[0], Some(n)).await?;
                            return Ok(Value::list(items));
                        } else if arg_vals[0].as_list().is_some() {
                            let list = arg_vals[0].as_list().unwrap().clone();
                            let taken: Vec<Value> = list.into_iter().take(n).collect();
                            return Ok(Value::list(taken));
                        }
                    }

                    // Handle pipeline builtins
                    if let Some(result) = self.handle_pipeline_builtin(name, &arg_vals).await? {
                        return Ok(result);
                    }

                    // Fallback: builtin or unresolved call
                    if let Some(res) = call_builtin(name, &arg_vals).await {
                        let val = res.map_err(RuntimeControl::Error)?;
                        // reject() short-circuits: immediately return from current fn
                        if name == "reject" {
                            return Err(RuntimeControl::Return(val));
                        }
                        return Ok(val);
                    }
                    // Last-resort: dynamic user fn lookup (shouldn't happen if resolver ran)
                    if let Some(fn_idx) = self.funcs.get_index(name) {
                        return self.execute_user_fn(fn_idx, &arg_vals).await;
                    }

                    // Store instantiation: Counter() → Value::Store
                    if let Some(store_decl) = self.funcs.store_defs.get(name.as_str()).cloned() {
                        return self.instantiate_store(&store_decl).await;
                    }
                }

                // DataType functions (e.g. List, String, number literals) are not supported as builtins yet, so we can hit this for calls like List(...).
                // Member calls (e.g. obj.method()) also hit this because we don't resolve them at all — only direct idents.

                if let ExprKind::Member(obj, func_name) = &callee.kind {
                    let receiver = self.eval_expr(obj).await?;
                    if let Some(sql) = static_sql_arg(args)
                        && let Some(value) = self
                            .try_dispatch_database_plan(
                                expr.id.0, &receiver, func_name, &arg_vals, sql,
                            )
                            .await?
                    {
                        return Ok(value);
                    }
                    return self
                        .dispatch_method_call(&receiver, func_name, &arg_vals)
                        .await;
                } else if let ExprKind::OptMember(obj, func_name) = &callee.kind {
                    let receiver = self.eval_expr(obj).await?;
                    if receiver.is_null() {
                        return Ok(Value::null());
                    }
                    if let Some(sql) = static_sql_arg(args)
                        && let Some(value) = self
                            .try_dispatch_database_plan(
                                expr.id.0, &receiver, func_name, &arg_vals, sql,
                            )
                            .await?
                    {
                        return Ok(value);
                    }
                    return self
                        .dispatch_method_call(&receiver, func_name, &arg_vals)
                        .await;
                }

                // Evaluate the callee as a value to handle lambdas stored in variables
                // (e.g. `let f = x => x + 1; f(2)`).
                // Only attempt this for Ident callees to avoid double-evaluating
                // side-effectful expressions.  Member/OptMember are already handled above.
                if let ExprKind::Ident(_) = &callee.kind
                    && let Ok(callee_val) = self.eval_expr(callee).await
                    && let Some(lambda) = callee_val.as_lambda()
                {
                    let lambda = lambda.clone();
                    return self.call_lambda(&lambda, &arg_vals).await;
                }

                Err(RuntimeControl::Error(format!(
                    "Unsupported function call: {:?}",
                    callee.kind
                )))
            }

            Coalesce(left, right) => {
                let l = match self.eval_simple(left) {
                    Some(v) => v,
                    None => self.eval_expr(left).await?,
                };
                if l.is_null() {
                    match self.eval_simple(right) {
                        Some(v) => Ok(v),
                        None => self.eval_expr(right).await,
                    }
                } else {
                    Ok(l)
                }
            }

            // `expr!` — force-throw bypass: at runtime just evaluate the inner expression
            // transparently; the `!` is a compile-time-only annotation.
            ForceThrow(inner) => self.eval_expr(inner).await,

            Catch(inner, handler) => match self.eval_expr(inner).await {
                Ok(v) => Ok(v),
                Err(RuntimeControl::Error(err)) => {
                    let mut error_map = HashMap::new();
                    error_map.insert(Arc::<str>::from("code"), Value::str("RUNTIME_ERROR"));
                    error_map.insert(Arc::<str>::from("message"), Value::str(&err));
                    let error_val = Value::map(error_map);
                    self.run_catch_handler(handler, error_val).await
                }
                Err(RuntimeControl::Throw(val)) => self.run_catch_handler(handler, val).await,
                Err(other) => Err(other),
            },

            List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for it in items {
                    let v = match self.eval_simple(it) {
                        Some(v) => v,
                        None => self.eval_expr(it).await?,
                    };
                    out.push(v);
                }
                Ok(Value::list(out))
            }

            Map(entries) => {
                // Keys in a map literal are unique by construction (AST enforces this),
                // so use RyoMap::with_capacity + insert_new to skip duplicate scans
                // and avoid an intermediate HashMap allocation.
                let mut map = RyoMap::with_capacity(entries.len());
                for (k, vexpr) in entries {
                    let key: Arc<str> = match k {
                        MapKey::Ident(s) => s.clone(),
                        MapKey::Str(s) => s.clone(),
                    };
                    let val = match self.eval_simple(vexpr) {
                        Some(v) => v,
                        None => self.eval_expr(vexpr).await?,
                    };
                    map.insert_new(key, val);
                }
                Ok(Value::map(map))
            }

            Member(obj, name) => {
                let base = match self.eval_simple(obj) {
                    Some(v) => v,
                    None => self.eval_expr(obj).await?,
                };
                let target_hint = member_target_hint(obj);
                if let Some(m) = base.as_map() {
                    Ok(m.get(name.as_str()).cloned().unwrap_or(Value::null()))
                } else if let Some(inst) = base.as_struct_instance() {
                    let fields = inst.fields.lock().unwrap();
                    Ok(fields.get(name.as_str()).cloned().unwrap_or(Value::null()))
                } else if let Some(res) = base.as_resource() {
                    // ── MailNs member access: mail.support → MailClient("support") ──
                    //    mail.sent → sent log (memory transport)
                    //    mail.incoming → MailIncomingNs (config_name = "default")
                    if res.kind == ResourceKind::MailNs {
                        // Special members
                        if name.as_str() == "sent" {
                            // mail.sent → returns list of sent messages (memory transport)
                            return call_builtin("__mail_sent", &[])
                                .await
                                .ok_or_else(|| {
                                    RuntimeControl::Error("__mail_sent returned None".into())
                                })?
                                .map_err(RuntimeControl::Error);
                        }
                        if name.as_str() == "incoming" {
                            // mail.incoming → MailIncomingNs with config_name="default"
                            use ryo_value::value::ResourceDef;
                            let mut fields = std::collections::HashMap::new();
                            fields.insert(
                                std::sync::Arc::<str>::from("config_name"),
                                Value::str("default"),
                            );
                            return Ok(Value::resource(ResourceDef {
                                kind: ResourceKind::MailIncomingNs,
                                fields: ryo_value::value::GcCell::new(fields),
                                handle: std::sync::Arc::new(std::sync::Mutex::new(None)),
                            }));
                        }
                        // Otherwise: mail.<name> → MailClient("name")
                        use ryo_value::value::ResourceDef;
                        let mut fields = std::collections::HashMap::new();
                        fields.insert(
                            std::sync::Arc::<str>::from("config_name"),
                            Value::str(name.as_str()),
                        );
                        return Ok(Value::resource(ResourceDef {
                            kind: ResourceKind::MailClient,
                            fields: ryo_value::value::GcCell::new(fields),
                            handle: std::sync::Arc::new(std::sync::Mutex::new(None)),
                        }));
                    }
                    // ── MailClient member access ─────────────────────────────
                    //    mail.billing.sent → sent log (convenience alias)
                    //    mail.billing.incoming → MailIncomingNs with config_name
                    if res.kind == ResourceKind::MailClient {
                        let config_name = {
                            let f = res.fields.lock().unwrap();
                            f.get("config_name")
                                .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                                .unwrap_or_else(|| "default".to_string())
                        };
                        if name.as_str() == "sent" {
                            return call_builtin("__mail_sent", &[])
                                .await
                                .ok_or_else(|| {
                                    RuntimeControl::Error("__mail_sent returned None".into())
                                })?
                                .map_err(RuntimeControl::Error);
                        }
                        if name.as_str() == "incoming" {
                            use ryo_value::value::ResourceDef;
                            let mut fields = std::collections::HashMap::new();
                            fields.insert(
                                std::sync::Arc::<str>::from("config_name"),
                                Value::str(&config_name),
                            );
                            return Ok(Value::resource(ResourceDef {
                                kind: ResourceKind::MailIncomingNs,
                                fields: ryo_value::value::GcCell::new(fields),
                                handle: std::sync::Arc::new(std::sync::Mutex::new(None)),
                            }));
                        }
                        // Fall through to generic field access
                    }
                    // ── MailIncomingNs member: mail.incoming.support → MailIncomingSource ──
                    if res.kind == ResourceKind::MailIncomingNs {
                        let config_name = {
                            let f = res.fields.lock().unwrap();
                            f.get("config_name")
                                .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                                .unwrap_or_else(|| "default".to_string())
                        };
                        use ryo_value::value::ResourceDef;
                        let mut fields = std::collections::HashMap::new();
                        fields.insert(
                            std::sync::Arc::<str>::from("config_name"),
                            Value::str(&config_name),
                        );
                        fields.insert(
                            std::sync::Arc::<str>::from("source"),
                            Value::str(name.as_str()),
                        );
                        return Ok(Value::resource(ResourceDef {
                            kind: ResourceKind::MailIncomingSource,
                            fields: ryo_value::value::GcCell::new(fields),
                            handle: std::sync::Arc::new(std::sync::Mutex::new(None)),
                        }));
                    }
                    // ── ConfigServiceNs member: database.reports → ConfigServiceClient ──
                    if res.kind == ResourceKind::ConfigServiceNs {
                        let kind = {
                            let f = res.fields.lock().unwrap();
                            f.get("kind")
                                .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                                .unwrap_or_default()
                        };
                        use ryo_value::value::ResourceDef;
                        let mut fields = std::collections::HashMap::new();
                        fields.insert(std::sync::Arc::<str>::from("kind"), Value::str(&kind));
                        fields.insert(
                            std::sync::Arc::<str>::from("config_name"),
                            Value::str(name.as_str()),
                        );
                        return Ok(Value::resource(ResourceDef {
                            kind: ResourceKind::ConfigServiceClient,
                            fields: ryo_value::value::GcCell::new(fields),
                            handle: std::sync::Arc::new(std::sync::Mutex::new(None)),
                        }));
                    }
                    let fields = res.fields.lock().unwrap();
                    Ok(fields.get(name.as_str()).cloned().unwrap_or(Value::null()))
                } else if let Some(r) = base.as_shell_result() {
                    let val = match name.as_str() {
                        "ok" => Value::bool_(r.ok),
                        "code" => Value::number(r.code as f64),
                        "stdout" => Value::str(&r.stdout),
                        "stderr" => Value::str(&r.stderr),
                        other => {
                            return Err(RuntimeControl::Error(format!(
                                "shell_result has no field '{other}'"
                            )));
                        }
                    };
                    Ok(val)
                } else if base.as_module().is_some() {
                    Err(RuntimeControl::Error(format!(
                        "Module member access{} must be a call: use <module>.{}() instead of <module>.{}",
                        target_hint, name, name
                    )))
                } else if let Some(u) = base.as_upload() {
                    match name.as_str() {
                        "filename" => Ok(Value::str(&u.filename)),
                        "raw_filename" => {
                            Ok(u.raw_filename.as_deref().map_or(Value::null(), Value::str))
                        }
                        "content_type" => Ok(Value::str(&u.content_type)),
                        "detected_type" => {
                            Ok(u.detected_type.as_deref().map_or(Value::null(), Value::str))
                        }
                        "size" => Ok(Value::number(u.size as f64)),
                        "field_name" => Ok(Value::str(&u.field_name)),
                        "temp_path" => {
                            Ok(u.temp_path().as_deref().map_or(Value::null(), Value::str))
                        }
                        other => Err(RuntimeControl::Error(format!(
                            "Upload has no field '{other}'. \
                             Available fields: filename, raw_filename, content_type, detected_type, size, field_name, temp_path. \
                             Use `upload.bytes()` or `upload.read_text()` for payload."
                        ))),
                    }
                } else {
                    Err(RuntimeControl::Error(format!(
                        "(exec): Member access{} .{} is only supported on maps and structs, got {:?}",
                        target_hint, name, base
                    )))
                }
            }

            OptMember(obj, name) => {
                let base = match self.eval_simple(obj) {
                    Some(v) => v,
                    None => self.eval_expr(obj).await?,
                };
                let target_hint = member_target_hint(obj);
                if base.is_null() {
                    Ok(Value::null())
                } else if let Some(m) = base.as_map() {
                    Ok(m.get(name.as_str()).cloned().unwrap_or(Value::null()))
                } else if let Some(inst) = base.as_struct_instance() {
                    let fields = inst.fields.lock().unwrap();
                    Ok(fields.get(name.as_str()).cloned().unwrap_or(Value::null()))
                } else if let Some(res) = base.as_resource() {
                    let fields = res.fields.lock().unwrap();
                    Ok(fields.get(name.as_str()).cloned().unwrap_or(Value::null()))
                } else {
                    Err(RuntimeControl::Error(format!(
                        "Optional member access{} ?.{name} is only supported on maps/structs/null",
                        target_hint
                    )))
                }
            }

            Index(obj, idx) => {
                let base = match self.eval_simple(obj) {
                    Some(v) => v,
                    None => self.eval_expr(obj).await?,
                };
                let index = match self.eval_simple(idx) {
                    Some(v) => v,
                    None => self.eval_expr(idx).await?,
                };
                if let (Some(list), Some(n)) = (base.as_list(), index.as_number()) {
                    let i = n as usize;
                    if i < list.len() {
                        Ok(list[i].clone())
                    } else {
                        Ok(Value::null())
                    }
                } else if let Some(map) = base.as_map() {
                    Ok(map.get_value(&index).cloned().unwrap_or(Value::null()))
                } else {
                    Err(RuntimeControl::Error(
                        "[Runtime control error] Invalid index operation".into(),
                    ))
                }
            }

            Assign(name, rhs) => {
                let val = match self.eval_simple(rhs) {
                    Some(v) => v,
                    None => self.eval_expr(rhs).await?,
                };

                // FAST PATH: locals by slot (direct array index)
                let id = expr.id.0 as usize;
                if id < self.resolutions.len()
                    && let Some(VarRef::Local(slot)) = self.resolutions[id]
                    && let Some(frame) = self.frames.last()
                {
                    self.locals_slab[frame.base + slot as usize] = val.clone();
                    return Ok(val);
                }
                // No frame: fall through to env assignment.

                // fallback: globals/env
                if self.env.assign(name, val.clone()) {
                    Ok(val)
                } else {
                    Err(RuntimeControl::Error(format!(
                        "Undefined variable '{name}' in assignment"
                    )))
                }
            }

            Match { value, arms } => {
                let val = self.eval_expr(value).await?;

                let mut fallback_arm: Option<&Expr> = None;
                for (pat, arm_expr) in arms {
                    let pat_matches = match pat {
                        Pattern::Wildcard => false,
                        Pattern::Bool(x) => val.as_bool() == Some(*x),
                        Pattern::Number(n) => val.as_number() == Some(*n),
                        Pattern::Duration(n) => val.as_duration_nanos() == Some(*n),
                        Pattern::Str(s) => val.as_str_val() == Some(s.as_str()),
                        Pattern::Null => val.is_null(),
                        Pattern::IStr(s) => val.as_str_val() == Some(s.as_str()),
                    };
                    if pat_matches {
                        return self.eval_expr(arm_expr).await;
                    } else if matches!(pat, Pattern::Wildcard) {
                        fallback_arm = Some(arm_expr);
                    }
                }

                if let Some(fallback) = fallback_arm {
                    return self.eval_expr(fallback).await;
                }

                Err(RuntimeControl::Error(
                    "No match found and no fallback arm".into(),
                ))
            }

            Stream(body) => {
                // Create a stream value capturing the block, current env, and locals
                let locals_snap: Arc<[Value]> = if let Some(frame) = self.frames.last() {
                    self.locals_slab[frame.base..].iter().cloned().collect()
                } else {
                    Arc::from([])
                };
                let def = StreamDef {
                    body: Arc::new(body.clone()),
                    env_snapshot: self.env.clone(),
                    locals_snapshot: locals_snap,
                };
                Ok(Value::stream(def))
            }

            ParallelStream {
                source,
                limit,
                keep_order,
                param,
                body,
            } => {
                self.execute_parallel_stream(source, limit.as_deref(), *keep_order, param, body)
                    .await
            }

            Lambda(params, body) => {
                // Capture current env and locals into a LambdaDef
                let locals_snap: Arc<[Value]> = if let Some(frame) = self.frames.last() {
                    self.locals_slab[frame.base..].iter().cloned().collect()
                } else {
                    Arc::from([])
                };
                let def = LambdaDef {
                    params: params.clone(),
                    body: Arc::new(*body.clone()),
                    env_snapshot: self.env.clone(),
                    locals_snapshot: locals_snap,
                };
                Ok(Value::lambda(def))
            }

            StructInit(name, field_exprs) => {
                let layout = self
                    .funcs
                    .get_struct_layout(name)
                    .ok_or_else(|| RuntimeControl::Error(format!("Unknown struct '{}'", name)))?
                    .clone();

                // Fast path (#3): the provided fields are exactly the declared
                // ones (any order) → build a slot-backed instance directly. The
                // name check is static (no eval), so it's free.
                let exact = field_exprs.len() == layout.len()
                    && field_exprs
                        .iter()
                        .all(|(fname, _)| layout.slot_of(fname).is_some());

                if exact {
                    let mut vals: Box<[ryo_value::value::Value]> =
                        (0..layout.len()).map(|_| Value::null()).collect();
                    for (fname, fexpr) in field_exprs {
                        let val = self.eval_expr(fexpr).await?;
                        // safe: `exact` guarantees every name resolves to a slot
                        if let Some(i) = layout.slot_of(fname) {
                            vals[i] = val;
                        }
                    }
                    return Ok(Value::struct_instance(StructInstance {
                        type_name: name.as_str().into(),
                        fields: ryo_value::value::GcCell::new(
                            ryo_value::value::FieldStore::from_slots(layout, vals),
                        ),
                    }));
                }

                // Fallback: map-backed, preserving the original missing-field
                // validation and tolerance of extra fields.
                let struct_fields = self
                    .funcs
                    .get_struct_fields(name)
                    .ok_or_else(|| RuntimeControl::Error(format!("Unknown struct '{}'", name)))?
                    .clone();

                let mut fields = RyoMap::with_capacity(field_exprs.len());
                for (field_name, fexpr) in field_exprs {
                    let val = self.eval_expr(fexpr).await?;
                    fields.insert_new(Arc::<str>::from(field_name.as_str()), val);
                }

                for sf in &struct_fields {
                    if fields.get(sf.as_str()).is_none() {
                        return Err(RuntimeControl::Error(format!(
                            "Missing field '{}' in struct '{}' initialization",
                            sf, name
                        )));
                    }
                }

                Ok(Value::struct_instance(StructInstance {
                    type_name: name.as_str().into(),
                    fields: ryo_value::value::GcCell::new(fields.into()),
                }))
            }

            Fetch { base, selection } => self.eval_fetch(base, selection).await,

            FieldAssign(obj, field, rhs) => {
                let base = self.eval_expr(obj).await?;
                let val = self.eval_expr(rhs).await?;
                if let Some(inst) = base.as_struct_instance() {
                    match Value::struct_fields_mut_checked(inst) {
                        Ok(mut fields) => {
                            fields.insert(Arc::<str>::from(field.as_str()), val.clone());
                            if val.is_gc_container_value() {
                                drop(fields);
                                base.gc_promote();
                            }
                            Ok(val)
                        }
                        Err(_) => Err(RuntimeControl::Error(format!(
                            "Cannot assign to '.{field}': value belongs to immutable server state. Use a Store for mutable shared data"
                        ))),
                    }
                } else if let Some(res) = base.as_resource() {
                    match Value::resource_fields_mut_checked(res) {
                        Ok(mut fields) => {
                            fields.insert(Arc::<str>::from(field.as_str()), val.clone());
                            if val.is_gc_container_value() {
                                drop(fields);
                                base.gc_promote();
                            }
                            Ok(val)
                        }
                        Err(_) => Err(RuntimeControl::Error(format!(
                            "Cannot assign to '.{field}': value belongs to immutable server state. Use a Store for mutable shared data"
                        ))),
                    }
                } else if base.as_map().is_some() {
                    match base.as_map_mut_checked() {
                        Some(Ok(mut map)) => {
                            map.insert(Arc::<str>::from(field.as_str()), val.clone());
                            if val.is_gc_container_value() {
                                drop(map);
                                base.gc_promote();
                            }
                            Ok(val)
                        }
                        Some(Err(_)) => Err(RuntimeControl::Error(format!(
                            "Cannot assign to '.{field}': value belongs to immutable server state. Use a Store for mutable shared data"
                        ))),
                        None => Err(RuntimeControl::Error(format!(
                            "Field assignment .{} is only supported on struct instances, resources, and maps",
                            field
                        ))),
                    }
                } else {
                    Err(RuntimeControl::Error(format!(
                        "Field assignment .{} is only supported on struct instances, resources, and maps",
                        field
                    )))
                }
            }

            IndexAssign(obj, idx, rhs) => {
                let base = self.eval_expr(obj).await?;
                let index = self.eval_expr(idx).await?;
                let val = self.eval_expr(rhs).await?;
                // Try list index assign (checked for frozen state)
                if let Some(check) = base.as_list_mut_checked() {
                    match check {
                        Ok(mut list) => {
                            let n = index.as_number().ok_or_else(|| {
                                RuntimeControl::Error("List index must be a number".into())
                            })?;
                            let i = n as usize;
                            if i < list.len() {
                                list[i] = val.clone();
                                if val.is_gc_container_value() {
                                    drop(list);
                                    base.gc_promote();
                                }
                                return Ok(val);
                            } else {
                                return Err(RuntimeControl::Error(format!(
                                    "Index {} out of bounds for list of length {}",
                                    i,
                                    list.len()
                                )));
                            }
                        }
                        Err(_) => {
                            return Err(RuntimeControl::Error(
                                "Cannot index-assign: value belongs to immutable server state. Use a Store for mutable shared data".into(),
                            ));
                        }
                    }
                }
                // Try map index assign (checked for frozen state)
                if let Some(check) = base.as_map_mut_checked() {
                    match check {
                        Ok(mut map) => {
                            map.insert_value(index.clone(), val.clone());
                            if val.is_gc_container_value() {
                                drop(map);
                                base.gc_promote();
                            }
                            return Ok(val);
                        }
                        Err(_) => {
                            return Err(RuntimeControl::Error(
                                "Cannot index-assign: value belongs to immutable server state. Use a Store for mutable shared data".into(),
                            ));
                        }
                    }
                }
                Err(RuntimeControl::Error(
                    "Index assignment is only supported on lists and maps".into(),
                ))
            }

            IsType(inner, type_name) => {
                let val = self.eval_expr(inner).await?;
                let matches = match type_name.as_str() {
                    "str" => val.as_str_val().is_some(),
                    "num" => val.is_number(),
                    "bool" => val.is_bool(),
                    "null" => val.is_null(),
                    "list" => val.as_list().is_some(),
                    "map" => val.as_map().is_some(),
                    "fn" | "lambda" => val.as_lambda().is_some(),
                    "stream" => val.as_stream().is_some(),
                    "module" => val.as_module().is_some(),
                    "html" => val.as_html().is_some(),
                    "resource" => val.as_resource().is_some(),
                    "store" => val.as_store().is_some(),
                    "duration" => val.as_duration_nanos().is_some(),
                    name => {
                        // Check struct instance type name
                        if let Some(si) = val.as_struct_instance() {
                            si.type_name.as_ref() == name
                        } else if let Some(r) = val.as_resource() {
                            r.kind.as_str() == name
                        } else {
                            false
                        }
                    }
                };
                Ok(Value::bool_(matches))
            }

            Html(nodes) => {
                let mut buf = String::new();
                let is_outermost = self.record_html_chunks && self.html_render_depth == 0;
                self.html_render_depth += 1;
                self.render_html_nodes(nodes, &mut buf).await?;
                self.html_render_depth -= 1;

                // At the outermost level, process any queued deferred components.
                if is_outermost && !self.deferred_queue.is_empty() {
                    // Flush the page shell (contains placeholders) as the first chunk.
                    if !buf.is_empty() {
                        self.flush_html_chunk(std::mem::take(&mut buf)).await;
                    }
                    self.process_deferred_queue().await?;
                } else if is_outermost && self.html_has_chunks && !buf.is_empty() {
                    self.flush_html_chunk(buf.clone()).await;
                }

                Ok(Value::html(buf))
            }

            TraceBlock { name, body } => {
                // Evaluate the span name
                let span_name = self.eval_expr(name).await?;
                let span_name_str = span_name
                    .as_str_val()
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| span_name.stringify());

                // Create a span resource via the telemetry intrinsic
                let span_val =
                    call_builtin("__telemetry_span_start", &[Value::str(&span_name_str)])
                        .await
                        .unwrap_or_else(|| Ok(Value::null()))
                        .map_err(RuntimeControl::Error)?;

                // Push onto active span stack
                ryo_builtins::telemetry::push_active_span(span_val.clone());

                // Execute the trace block body (returns last expression value)
                let result = self.execute_block_val(body).await;

                // Pop from active span stack
                ryo_builtins::telemetry::pop_active_span();

                // End the span (records timing, auto-prints to console if active)
                let end_result = call_builtin("__telemetry_span_end", &[span_val.clone()])
                    .await
                    .unwrap_or_else(|| Ok(Value::null()))
                    .map_err(RuntimeControl::Error)?;

                // Record in telemetry trace block entries for server auto-instrumentation
                let dur_us = end_result
                    .as_map()
                    .and_then(|m| m.get("duration_us").cloned())
                    .and_then(|v| v.as_number());
                if let Some(dur_us) = dur_us {
                    ryo_builtins::telemetry::push_trace_block_entry(&span_name_str, dur_us as u128);
                }

                result
            }

            ShCmd { parts, opts: _ } => self.eval_sh_cmd(parts).await,

            ShBlock { lines, opts: _ } => {
                let mut last = Value::null();
                for line_parts in lines {
                    let result = self.eval_sh_cmd(line_parts).await?;
                    let ok = result.as_shell_result().map(|r| r.ok).unwrap_or(false);
                    last = result;
                    if !ok {
                        break; // fail-fast
                    }
                }
                Ok(last)
            }

            Pipe(left, right) => {
                // Evaluate left side (should produce a stream, lazy stream, or list)
                let source = self.eval_expr(left).await?;

                // Right side should be a function call expression.
                // We pass the source as the first argument.
                match &right.kind {
                    ExprKind::Call(callee, args) => {
                        // Eval existing args
                        let mut arg_vals = vec![source];
                        for a in args {
                            arg_vals.push(self.eval_expr(a.expr()).await?);
                        }

                        if let ExprKind::Ident(name) = &callee.kind {
                            // take() with lazy/stream/list support
                            if name == "take" && arg_vals.len() == 2 {
                                let n = arg_vals[1].as_number().ok_or_else(|| {
                                    RuntimeControl::Error(
                                        "take() second argument must be a number".into(),
                                    )
                                })? as usize;
                                if arg_vals[0].as_lazy_stream().is_some() {
                                    let existing = arg_vals[0].as_lazy_stream().unwrap();
                                    let lazy_stream_def = LazyStreamDef {
                                        source: existing.source.clone(),
                                        ops: vec![LazyOp::Take(n)],
                                    };

                                    return Ok(Value::lazy_stream(lazy_stream_def));
                                } else if arg_vals[0].as_stream().is_some() {
                                    let existing = arg_vals[0].as_stream().unwrap();
                                    let lazy_stream = LazyStreamDef {
                                        source: Value::stream(existing.clone()),
                                        ops: vec![LazyOp::Take(n)],
                                    };

                                    return Ok(Value::lazy_stream(lazy_stream));
                                } else if arg_vals[0].as_list().is_some() {
                                    let list = arg_vals[0].as_list().unwrap().clone();

                                    let lazy_stream_def = LazyStreamDef {
                                        source: Value::list(list),
                                        ops: vec![LazyOp::Take(n)],
                                    };

                                    return Ok(Value::lazy_stream(lazy_stream_def));
                                }
                            }

                            // Pipeline builtins: map, filter, collect, reduce, sum, count, group_by
                            if let Some(result) =
                                self.handle_pipeline_builtin(name, &arg_vals).await?
                            {
                                return Ok(result);
                            }
                        }

                        // Resolve the callee
                        let call_id = right.id.0 as usize;
                        if call_id < self.call_resolutions.len()
                            && let Some(fn_idx) = self.call_resolutions[call_id]
                        {
                            return self.execute_user_fn(fn_idx, &arg_vals).await;
                        }

                        if let ExprKind::Ident(name) = &callee.kind {
                            if let Some(res) = call_builtin(name, &arg_vals).await {
                                let val = res.map_err(RuntimeControl::Error)?;
                                if name == "reject" {
                                    return Err(RuntimeControl::Return(val));
                                }
                                return Ok(val);
                            }
                            if let Some(fn_idx) = self.funcs.get_index(name) {
                                return self.execute_user_fn(fn_idx, &arg_vals).await;
                            }
                        }

                        Err(RuntimeControl::Error(format!(
                            "Pipe: cannot resolve function in pipe rhs: {:?}",
                            right.kind
                        )))
                    }
                    ExprKind::Ident(name) => {
                        // Simple ident on RHS: call as function with source as only arg
                        let arg_vals = vec![source];

                        // Pipeline builtins
                        if let Some(result) = self.handle_pipeline_builtin(name, &arg_vals).await? {
                            return Ok(result);
                        }

                        if let Some(res) = call_builtin(name, &arg_vals).await {
                            let val = res.map_err(RuntimeControl::Error)?;
                            if name == "reject" {
                                return Err(RuntimeControl::Return(val));
                            }
                            return Ok(val);
                        }
                        if let Some(fn_idx) = self.funcs.get_index(name) {
                            return self.execute_user_fn(fn_idx, &arg_vals).await;
                        }

                        Err(RuntimeControl::Error(format!(
                            "Pipe: unknown function '{name}'"
                        )))
                    }
                    _ => Err(RuntimeControl::Error(
                        "Pipe operator |> expects a function call on the right side".into(),
                    )),
                }
            }
        }
    }

    /// Handle pipeline / functional builtins: map, filter, collect, reduce, sum, count, group_by.
    /// Returns Some(value) if handled, None if not a pipeline builtin.
    #[async_recursion::async_recursion]
    pub(super) async fn handle_pipeline_builtin(
        &mut self,
        name: &str,
        args: &[Value],
    ) -> Result<Option<Value>, RuntimeControl> {
        match name {
            "map" if args.len() == 2 => {
                let source = &args[0];
                let lambda = args[1]
                    .as_lambda()
                    .ok_or_else(|| {
                        RuntimeControl::Error("map() second argument must be a lambda".into())
                    })?
                    .clone();

                // If source is list and no existing lazy ops, stay eager for backwards compat
                // Actually, always create lazy stream for stream & lazy inputs
                if source.as_stream().is_some() || source.as_lazy_stream().is_some() {
                    // Append Map op to lazy pipeline
                    if let Some(existing) = source.as_lazy_stream() {
                        let mut ops = existing.ops.clone();
                        ops.push(LazyOp::Map(lambda));
                        Ok(Some(Value::lazy_stream(LazyStreamDef {
                            source: existing.source.clone(),
                            ops,
                        })))
                    } else {
                        Ok(Some(Value::lazy_stream(LazyStreamDef {
                            source: source.clone(),
                            ops: vec![LazyOp::Map(lambda)],
                        })))
                    }
                } else if source.as_list().is_some() {
                    // Eager map on lists
                    let items = source.as_list().unwrap().clone();
                    let mut result = Vec::with_capacity(items.len());
                    for item in items.iter() {
                        result.push(
                            self.call_lambda(&lambda, std::slice::from_ref(item))
                                .await?,
                        );
                    }
                    Ok(Some(Value::list(result)))
                } else {
                    Err(RuntimeControl::Error(
                        "map() first argument must be a list, stream, or lazy stream".into(),
                    ))
                }
            }

            "filter" if args.len() == 2 => {
                let source = &args[0];
                let lambda = args[1]
                    .as_lambda()
                    .ok_or_else(|| {
                        RuntimeControl::Error("filter() second argument must be a lambda".into())
                    })?
                    .clone();

                if source.as_stream().is_some() || source.as_lazy_stream().is_some() {
                    if let Some(existing) = source.as_lazy_stream() {
                        let mut ops = existing.ops.clone();
                        ops.push(LazyOp::Filter(lambda));
                        Ok(Some(Value::lazy_stream(LazyStreamDef {
                            source: existing.source.clone(),
                            ops,
                        })))
                    } else {
                        Ok(Some(Value::lazy_stream(LazyStreamDef {
                            source: source.clone(),
                            ops: vec![LazyOp::Filter(lambda)],
                        })))
                    }
                } else if source.as_list().is_some() {
                    // Eager filter on lists — but create lazy so take() can short-circuit
                    Ok(Some(Value::lazy_stream(LazyStreamDef {
                        source: source.clone(),
                        ops: vec![LazyOp::Filter(lambda)],
                    })))
                } else {
                    println!(
                        "filter() error: source is not list/stream/lazy_stream, got {:?}",
                        source
                    );
                    Err(RuntimeControl::Error(
                        "filter() first argument must be a list, stream, or lazy stream".into(),
                    ))
                }
            }

            "collect" if args.len() == 1 => {
                let source = &args[0];
                if source.as_lazy_stream().is_some() {
                    let items = self.materialize_pipeline(source, &[], None).await?;
                    Ok(Some(Value::list(items)))
                } else if source.as_stream().is_some() {
                    let items = self.collect_stream_items(source, None).await?;
                    Ok(Some(Value::list(items)))
                } else if source.as_list().is_some() {
                    Ok(Some(source.clone()))
                } else {
                    Err(RuntimeControl::Error(
                        "collect() expects a stream, lazy stream, or list".into(),
                    ))
                }
            }

            "reduce" if args.len() == 3 => {
                let source = &args[0];
                let (lambda_arg, init) = if args[1].as_lambda().is_some() {
                    (&args[1], args[2].clone())
                } else if args[2].as_lambda().is_some() {
                    (&args[2], args[1].clone())
                } else {
                    return Err(RuntimeControl::Error(
                        "reduce() expects a lambda and an initial value".into(),
                    ));
                };
                let lambda = lambda_arg.as_lambda().unwrap().clone();

                if source.as_lazy_stream().is_none()
                    && source.as_stream().is_none()
                    && source.as_list().is_none()
                {
                    return Err(RuntimeControl::Error(
                        "reduce() first argument must be a list, stream, or lazy stream".into(),
                    ));
                }

                let mut acc = init;
                self.reduce_iterable_with_ops(source, &[], &lambda, &mut acc)
                    .await?;
                Ok(Some(acc))
            }

            "last" if args.len() == 2 || args.len() == 1 => {
                if args.len() == 2 {
                    let source = &args[0];
                    let lambda = args[1]
                        .as_lambda()
                        .ok_or_else(|| {
                            RuntimeControl::Error("last() second argument must be a lambda".into())
                        })?
                        .clone();
                    if source.as_lazy_stream().is_none()
                        && source.as_stream().is_none()
                        && source.as_list().is_none()
                    {
                        return Err(RuntimeControl::Error(
                            "last() first argument must be a list or stream".into(),
                        ));
                    }

                    let ops = [LazyOp::Filter(lambda)];
                    let mut produced = 0usize;
                    let mut last_match = Value::null();
                    let mut on_item = |_: &mut Self, item: Value| {
                        last_match = item;
                        Ok(())
                    };

                    self.for_each_iterable_item_with_ops(
                        source,
                        &ops,
                        None,
                        &mut produced,
                        &mut on_item,
                    )
                    .await?;
                    Ok(Some(last_match))
                } else if args.len() == 1 {
                    let source = &args[0];
                    if source.as_lazy_stream().is_none()
                        && source.as_stream().is_none()
                        && source.as_list().is_none()
                    {
                        return Err(RuntimeControl::Error(
                            "last() first argument must be a list or stream".into(),
                        ));
                    }

                    let mut produced = 0usize;
                    let mut last_item = Value::null();
                    let mut on_item = |_: &mut Self, item: Value| {
                        last_item = item;
                        Ok(())
                    };

                    self.for_each_iterable_item_with_ops(
                        source,
                        &[],
                        None,
                        &mut produced,
                        &mut on_item,
                    )
                    .await?;
                    Ok(Some(last_item))
                } else {
                    Ok(None)
                }
            }

            "sum" if args.len() == 1 || args.len() == 2 => {
                let source = &args[0];

                if args.len() == 2 {
                    let lambda = args[1]
                        .as_lambda()
                        .ok_or_else(|| {
                            RuntimeControl::Error("sum() second argument must be a lambda".into())
                        })?
                        .clone();
                    if source.as_lazy_stream().is_none()
                        && source.as_stream().is_none()
                        && source.as_list().is_none()
                    {
                        return Err(RuntimeControl::Error(
                            "sum() first argument must be a list or stream".into(),
                        ));
                    }

                    let ops = [LazyOp::Map(lambda)];
                    let mut produced = 0usize;
                    let mut total = 0.0f64;
                    let mut on_item = |_: &mut Self, item: Value| {
                        let n = item.as_number().ok_or_else(|| {
                            RuntimeControl::Error(
                                "sum() expects the lambda to return numbers".into(),
                            )
                        })?;
                        total += n;
                        Ok(())
                    };

                    self.for_each_iterable_item_with_ops(
                        source,
                        &ops,
                        None,
                        &mut produced,
                        &mut on_item,
                    )
                    .await?;
                    return Ok(Some(Value::number(total)));
                }

                if source.as_lazy_stream().is_none()
                    && source.as_stream().is_none()
                    && source.as_list().is_none()
                {
                    return Err(RuntimeControl::Error(
                        "sum() expects a list or stream".into(),
                    ));
                }

                let mut produced = 0usize;
                let mut total = 0.0f64;
                let mut on_item = |_: &mut Self, item: Value| {
                    let n = item.as_number().ok_or_else(|| {
                        RuntimeControl::Error("sum() expects all elements to be numbers".into())
                    })?;
                    total += n;
                    Ok(())
                };

                self.for_each_iterable_item_with_ops(
                    source,
                    &[],
                    None,
                    &mut produced,
                    &mut on_item,
                )
                .await?;
                Ok(Some(Value::number(total)))
            }

            "count" if args.len() == 1 => {
                let source = &args[0];
                if source.as_lazy_stream().is_none()
                    && source.as_stream().is_none()
                    && source.as_list().is_none()
                {
                    return Err(RuntimeControl::Error(
                        "count() expects a list or stream".into(),
                    ));
                }

                let mut produced = 0usize;
                let mut count = 0usize;
                let mut on_item = |_: &mut Self, _item: Value| {
                    count += 1;
                    Ok(())
                };

                self.for_each_iterable_item_with_ops(
                    source,
                    &[],
                    None,
                    &mut produced,
                    &mut on_item,
                )
                .await?;
                Ok(Some(Value::number(count as f64)))
            }

            "group_by" if args.len() == 2 => {
                let source = &args[0];
                let lambda = args[1]
                    .as_lambda()
                    .ok_or_else(|| {
                        RuntimeControl::Error("group_by() second argument must be a lambda".into())
                    })?
                    .clone();

                if source.as_lazy_stream().is_none()
                    && source.as_stream().is_none()
                    && source.as_list().is_none()
                {
                    return Err(RuntimeControl::Error(
                        "group_by() first argument must be a list, stream, or lazy stream".into(),
                    ));
                }

                let items = self.materialize_pipeline(source, &[], None).await?;
                let mut groups: FxHashMap<String, Vec<Value>> = FxHashMap::default();

                for item in items {
                    let key_value = self
                        .call_lambda(&lambda, std::slice::from_ref(&item))
                        .await?;
                    let key = key_value
                        .as_str_val()
                        .map(str::to_owned)
                        .unwrap_or_else(|| key_value.stringify());
                    groups.entry(key).or_default().push(item);
                }

                let mut out = RyoMap::with_capacity(groups.len());
                for (key, values) in groups {
                    out.insert(Arc::<str>::from(key), Value::list(values));
                }

                Ok(Some(Value::map(out)))
            }

            "each" if args.len() == 2 => {
                let source = &args[0];
                let lambda = args[1]
                    .as_lambda()
                    .ok_or_else(|| {
                        RuntimeControl::Error("each() second argument must be a lambda".into())
                    })?
                    .clone();

                if source.as_lazy_stream().is_none()
                    && source.as_stream().is_none()
                    && source.as_list().is_none()
                {
                    return Err(RuntimeControl::Error(
                        "each() first argument must be a list, stream, or lazy stream".into(),
                    ));
                }

                let ops = [LazyOp::Each(lambda)];
                let mut produced = 0usize;
                let mut on_item = |_: &mut Self, _item: Value| Ok(());

                self.for_each_iterable_item_with_ops(
                    source,
                    &ops,
                    None,
                    &mut produced,
                    &mut on_item,
                )
                .await?;
                Ok(Some(Value::null()))
            }

            "async" if args.len() == 2 || args.len() == 3 => {
                let source = &args[0];
                let lambda = args[1]
                    .as_lambda()
                    .ok_or_else(|| {
                        RuntimeControl::Error("async() second argument must be a lambda".into())
                    })?
                    .clone();
                let limit = args.get(2);
                self.async_map_iterable(source, &lambda, limit)
                    .await
                    .map(Some)
            }

            "exists" if args.len() == 2 => {
                let source = &args[0];
                let lambda = args[1]
                    .as_lambda()
                    .ok_or_else(|| {
                        RuntimeControl::Error("exists() second argument must be a lambda".into())
                    })?
                    .clone();

                if source.as_lazy_stream().is_none()
                    && source.as_stream().is_none()
                    && source.as_list().is_none()
                {
                    return Err(RuntimeControl::Error(
                        "exists() first argument must be a list or stream".into(),
                    ));
                }

                let ops = [LazyOp::Filter(lambda)];
                let mut produced = 0usize;
                let mut found = false;
                let mut on_item = |_: &mut Self, _item: Value| {
                    found = true;
                    Err(RuntimeControl::Break)
                };

                match self
                    .for_each_iterable_item_with_ops(
                        source,
                        &ops,
                        None,
                        &mut produced,
                        &mut on_item,
                    )
                    .await
                {
                    Ok(()) | Err(RuntimeControl::Break) => {}
                    Err(e) => return Err(e),
                }

                Ok(Some(Value::bool_(found)))
            }
            _ => Ok(None),
        }
    }
}
