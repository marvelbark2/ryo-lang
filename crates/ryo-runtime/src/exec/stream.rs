use futures_util::stream::{FuturesUnordered, StreamExt};
use ryo_compiler::ast::*;
use ryo_value::control::RuntimeControl;
use ryo_value::protocol::DatabaseMethod;
use ryo_value::value::{LambdaDef, LazyOp, Value};
use std::sync::Arc;

use super::{
    AsyncDiscardScheduler, CachedDbPlan, CallFrame, Executor, StreamMode, VarRef,
    configured_usize_env, simd_memchr, static_sql_arg, truthy,
};

enum LambdaCallArgs<'a> {
    Borrowed(&'a [Value]),
    One(Option<Value>),
    Two(Option<Value>, Option<Value>),
}

impl<'a> LambdaCallArgs<'a> {
    fn take_or_clone(&mut self, index: usize) -> Value {
        match self {
            Self::Borrowed(args) => args.get(index).cloned().unwrap_or_else(Value::null),
            Self::One(arg) => {
                if index == 0 {
                    arg.take().unwrap_or_else(Value::null)
                } else {
                    Value::null()
                }
            }
            Self::Two(first, second) => match index {
                0 => first.take().unwrap_or_else(Value::null),
                1 => second.take().unwrap_or_else(Value::null),
                _ => Value::null(),
            },
        }
    }
}

impl Executor {
    /// Collect all items from a stream by executing its body block.
    /// `emit` statements produce items; `break` or block completion ends the stream.
    /// If `limit` is Some(n), stop after collecting n items.
    #[async_recursion::async_recursion]
    pub(super) async fn collect_stream_items(
        &mut self,
        stream_val: &Value,
        limit: Option<usize>,
    ) -> Result<Vec<Value>, RuntimeControl> {
        let stream_def = stream_val
            .as_stream()
            .ok_or_else(|| RuntimeControl::Error("Expected stream value".into()))?;

        let body = stream_def.body.clone();
        let saved_env = stream_def.env_snapshot.clone();
        let captured_locals = stream_def.locals_snapshot.clone();

        // Save current env, replace with stream's captured env
        let prev_env = std::mem::replace(&mut self.env, saved_env);

        // Restore captured locals into a new call frame so the stream body
        // can access outer function params/lets via their resolved slots.
        let base = self.locals_slab.len();
        let prev_frames = self.frames.clone();
        self.locals_slab.extend_from_slice(&captured_locals);
        self.frames.push(CallFrame { base });

        let mut items = Vec::new();
        self.env.begin_scope();

        let result = self
            .execute_stream_block_unified(&body, &mut items, limit, StreamMode::Collect)
            .await;

        self.env.end_scope();

        // Restore frames and locals
        self.frames = prev_frames;
        self.locals_slab.truncate(base);

        // Restore previous env
        self.env = prev_env;

        match result {
            Ok(()) => Ok(items),
            Err(RuntimeControl::Break) => Ok(items),
            Err(RuntimeControl::Return(_)) => Ok(items),
            Err(RuntimeControl::Error(e)) => Err(RuntimeControl::Error(e)),
            Err(RuntimeControl::Throw(v)) => Err(RuntimeControl::Throw(v)),
            Err(RuntimeControl::Emit(_)) => Ok(items),
            Err(RuntimeControl::Continue) => Ok(items),
        }
    }

    /// Call a lambda value with the given arguments.
    /// Restores the lambda's captured env, binds params → args, evaluates the body expression.
    #[async_recursion::async_recursion]
    pub(super) async fn call_lambda(
        &mut self,
        lambda: &LambdaDef,
        args: &[Value],
    ) -> Result<Value, RuntimeControl> {
        self.call_lambda_inner(lambda, LambdaCallArgs::Borrowed(args))
            .await
    }

    pub(super) async fn call_lambda1(
        &mut self,
        lambda: &LambdaDef,
        arg: Value,
    ) -> Result<Value, RuntimeControl> {
        self.call_lambda_inner(lambda, LambdaCallArgs::One(Some(arg)))
            .await
    }

    pub(super) async fn call_lambda2(
        &mut self,
        lambda: &LambdaDef,
        first: Value,
        second: Value,
    ) -> Result<Value, RuntimeControl> {
        self.call_lambda_inner(lambda, LambdaCallArgs::Two(Some(first), Some(second)))
            .await
    }

    async fn call_lambda_inner(
        &mut self,
        lambda: &LambdaDef,
        mut args: LambdaCallArgs<'_>,
    ) -> Result<Value, RuntimeControl> {
        // Save current env and frames
        let prev_env = std::mem::replace(&mut self.env, lambda.env_snapshot.clone());
        let base = self.locals_slab.len();
        let prev_frames = self.frames.clone();

        // Only push a call frame if there are captured locals.
        // Route handlers (FnExpr) don't use frames — their vars live in env.
        if !lambda.locals_snapshot.is_empty() {
            self.locals_slab.extend_from_slice(&lambda.locals_snapshot);
            self.frames.push(CallFrame { base });
        }

        // Bind params to args in env scope
        self.env.begin_scope();
        for (i, param) in lambda.params.iter().enumerate() {
            let val = args.take_or_clone(i);
            self.env.define(param.clone(), val);
        }

        let result = self.eval_expr(&lambda.body).await;

        self.env.end_scope();

        // Restore
        self.frames = prev_frames;
        self.locals_slab.truncate(base);
        self.env = prev_env;

        result
    }

    #[async_recursion::async_recursion]
    pub(super) async fn materialize_for_in_items(
        &mut self,
        iter_val: Value,
    ) -> Result<Vec<Value>, RuntimeControl> {
        if let Some(list) = iter_val.as_list() {
            return Ok(list.clone());
        }

        if iter_val.as_stream().is_some() || iter_val.as_lazy_stream().is_some() {
            return self.materialize_pipeline(&iter_val, &[], None).await;
        }

        if iter_val.as_bytes_buf().is_some() {
            return self.materialize_pipeline(&iter_val, &[], None).await;
        }

        Err(RuntimeControl::Error(
            "For-in loop expects a list or stream to iterate over".into(),
        ))
    }

    /// Materialize a lazy stream pipeline (with optional limit for early termination).
    /// Handles LazyStream, plain Stream, and List sources.
    #[async_recursion::async_recursion]
    pub(super) async fn materialize_pipeline(
        &mut self,
        source: &Value,
        ops: &[LazyOp],
        limit: Option<usize>,
    ) -> Result<Vec<Value>, RuntimeControl> {
        // Flatten nested LazyStreams
        if let Some(lazy) = source.as_lazy_stream() {
            let mut all_ops = lazy.ops.clone();
            all_ops.extend_from_slice(ops);
            return self
                .materialize_pipeline(&lazy.source, &all_ops, limit)
                .await;
        }

        // Stream source: execute body with ops applied per-emit for true laziness
        if source.as_stream().is_some() {
            return self.collect_stream_with_ops(source, ops, limit).await;
        }

        // List source: iterate items, apply ops, collect with limit
        if source.as_list().is_some() {
            return self.apply_ops_to_items(source, ops, limit).await;
        }

        // Bytes source: iterate bytes, applying ops, collect with limit
        if source.as_bytes_buf().is_some() {
            return self.apply_ops_to_bytes(source, ops, limit).await;
        }

        Err(RuntimeControl::Error(
            "Pipeline source must be a stream or list".into(),
        ))
    }

    /// Apply pipeline ops to a list of items, with optional early termination.
    #[async_recursion::async_recursion]
    pub(super) async fn apply_ops_to_items(
        &mut self,
        source: &Value,
        ops: &[LazyOp],
        limit: Option<usize>,
    ) -> Result<Vec<Value>, RuntimeControl> {
        let mut result = Vec::new();
        let mut idx = 0usize;
        'outer: loop {
            self.check_cancelled()?;
            let next = match source.as_list() {
                Some(items) => items.get(idx).cloned(),
                None => None,
            };
            let Some(mut current) = next else {
                break;
            };
            idx += 1;
            for op in ops {
                match op {
                    LazyOp::Map(lambda) => {
                        current = self.call_lambda1(lambda, current).await?;
                    }
                    LazyOp::Filter(lambda) => {
                        let test = self.call_lambda(lambda, &[current.clone()]).await?;
                        if !truthy(&test) {
                            continue 'outer;
                        }
                    }
                    LazyOp::Each(lambda) => {
                        self.call_lambda(lambda, &[current.clone()]).await?;
                    }

                    LazyOp::Take(n) => {
                        if result.len() >= *n {
                            break 'outer;
                        }
                    }
                    LazyOp::SplitByte(_) => {
                        // Source-level op; pass through unchanged.
                    }
                }
            }
            result.push(current);
            if let Some(max) = limit
                && result.len() >= max
            {
                break;
            }
        }
        Ok(result)
    }

    /// Apply pipeline ops to a bytes source, with optional early termination.
    /// Uses SIMD memchr when the leading op is SplitByte to iterate segments
    /// between delimiter occurrences, yielding each as a zero-copy RyoBytes slice.
    #[async_recursion::async_recursion]
    pub(super) async fn apply_ops_to_bytes(
        &mut self,
        source: &Value,
        ops: &[LazyOp],
        limit: Option<usize>,
    ) -> Result<Vec<Value>, RuntimeControl> {
        let bytes_buf = match source.as_bytes_buf() {
            Some(b) => b.clone(),
            None => return Ok(vec![]),
        };
        let (split_byte, rest_ops): (Option<u8>, &[LazyOp]) = match ops.first() {
            Some(LazyOp::SplitByte(b)) => (Some(*b), &ops[1..]),
            _ => (None, ops),
        };
        let data: &[u8] = bytes_buf.as_ref();
        let mut result = Vec::new();
        if let Some(needle) = split_byte {
            // SIMD fast path: yield slices between delimiter positions.
            let mut seg_start = 0usize;
            loop {
                self.check_cancelled()?;
                match simd_memchr(needle, &data[seg_start..]) {
                    Some(rel) => {
                        let delim_pos = seg_start + rel;
                        let item = Value::bytes(bytes_buf.slice(seg_start..delim_pos));
                        if let Some(v) = self.apply_lazy_ops_to_iter_item(item, rest_ops).await? {
                            result.push(v);
                            if let Some(max) = limit
                                && result.len() >= max
                            {
                                break;
                            }
                        }
                        seg_start = delim_pos + 1;
                    }
                    None => {
                        let item = Value::bytes(bytes_buf.slice(seg_start..data.len()));
                        if let Some(v) = self.apply_lazy_ops_to_iter_item(item, rest_ops).await? {
                            result.push(v);
                        }
                        break;
                    }
                }
            }
        } else {
            for i in 0..data.len() {
                self.check_cancelled()?;
                let item = Value::number(data[i] as f64);
                if let Some(v) = self.apply_lazy_ops_to_iter_item(item, ops).await? {
                    result.push(v);
                    if let Some(max) = limit
                        && result.len() >= max
                    {
                        break;
                    }
                }
            }
        }
        Ok(result)
    }

    pub(super) fn default_async_concurrency(item_count: usize) -> usize {
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        (workers * 16).clamp(16, 256).min(item_count.max(1))
    }

    pub(super) fn async_call_limit() -> usize {
        configured_usize_env("RYO_ASYNC_CALL_LIMIT").unwrap_or(256)
    }

    pub(super) fn async_discard_stream_byte_budget() -> usize {
        configured_usize_env("RYO_ASYNC_STREAM_IN_FLIGHT_BYTES").unwrap_or(64 * 1024 * 1024)
    }

    /// Returns `(cap, explicit)` where `explicit` is true when the caller has
    /// set `RYO_ASYNC_STREAM_ITEM_CAP` themselves.  When explicit, the cap is
    /// used as a hard collection limit and the overflow guard is suppressed.
    pub(super) fn async_stream_item_cap() -> (usize, bool) {
        match configured_usize_env("RYO_ASYNC_STREAM_ITEM_CAP") {
            Some(cap) => (cap, true),
            None => (50_000, false),
        }
    }

    pub(super) fn async_concurrency(
        limit: Option<&Value>,
        item_count: usize,
    ) -> Result<usize, RuntimeControl> {
        let requested = if let Some(limit) = limit {
            let n = limit
                .as_number()
                .ok_or_else(|| RuntimeControl::Error("async() limit must be a number".into()))?;
            if !n.is_finite() {
                return Err(RuntimeControl::Error(
                    "async() limit must be a finite number".into(),
                ));
            }
            (n as usize).max(1)
        } else {
            Self::default_async_concurrency(item_count)
        };
        Ok(requested
            .min(item_count.max(1))
            .min(Self::async_call_limit().max(1)))
    }

    pub(super) async fn async_map_iterable(
        &mut self,
        source: &Value,
        lambda: &LambdaDef,
        limit: Option<&Value>,
    ) -> Result<Value, RuntimeControl> {
        if source.as_lazy_stream().is_none()
            && source.as_stream().is_none()
            && source.as_list().is_none()
        {
            return Err(RuntimeControl::Error(
                "async() first argument must be a list, stream, or lazy stream".into(),
            ));
        }

        let items = if source.as_list().is_some() {
            self.materialize_pipeline(source, &[], None).await?
        } else {
            let (cap, explicit) = Self::async_stream_item_cap();
            if explicit {
                // Caller opted in: collect at most `cap` items, no overflow guard.
                self.materialize_pipeline(source, &[], Some(cap)).await?
            } else {
                // Default safety net: probe one beyond cap to detect unbounded streams.
                let probe_limit = cap.saturating_add(1);
                let items = self
                    .materialize_pipeline(source, &[], Some(probe_limit))
                    .await?;
                if items.len() > cap {
                    return Err(RuntimeControl::Error(format!(
                        "async() over streams must be bounded before async(); collected more than {cap} items. Use take(n) before async() or raise RYO_ASYNC_STREAM_ITEM_CAP."
                    )));
                }
                items
            }
        };
        let results = self.apply_lambda_concurrently(items, lambda, limit).await?;
        Ok(Value::list(results))
    }

    pub(super) async fn async_each_iterable(
        &mut self,
        source: &Value,
        lambda: &LambdaDef,
        limit: Option<&Value>,
    ) -> Result<(), RuntimeControl> {
        if source.as_lazy_stream().is_none()
            && source.as_stream().is_none()
            && source.as_list().is_none()
        {
            return Err(RuntimeControl::Error(
                "async() first argument must be a list, stream, or lazy stream".into(),
            ));
        }

        let list_len = source.as_list().map(|items| items.len());
        let concurrency = Self::async_concurrency(limit, list_len.unwrap_or(usize::MAX))?;
        let mut scheduler = AsyncDiscardScheduler::new(
            concurrency,
            Self::async_discard_stream_byte_budget(),
            lambda,
        );
        let mut produced = 0usize;

        if source.as_list().is_some() {
            self.for_each_iterable_item_with_async_discard(
                source,
                &[],
                None,
                &mut produced,
                &mut scheduler,
            )
            .await?;
            return self.finish_async_discard_scheduler(&mut scheduler).await;
        }

        let (cap, explicit) = Self::async_stream_item_cap();
        let source_limit = if explicit {
            Some(cap)
        } else {
            Some(cap.saturating_add(1))
        };

        self.for_each_iterable_item_with_async_discard(
            source,
            &[],
            source_limit,
            &mut produced,
            &mut scheduler,
        )
        .await?;
        self.finish_async_discard_scheduler(&mut scheduler).await?;

        if !explicit && produced > cap {
            return Err(RuntimeControl::Error(format!(
                "async() over streams must be bounded before async(); collected more than {cap} items. Use take(n) before async() or raise RYO_ASYNC_STREAM_ITEM_CAP."
            )));
        }

        Ok(())
    }

    pub(super) async fn apply_lambda_concurrently(
        &mut self,
        items: Vec<Value>,
        lambda: &LambdaDef,
        limit: Option<&Value>,
    ) -> Result<Vec<Value>, RuntimeControl> {
        let item_count = items.len();
        if item_count == 0 {
            return Ok(Vec::new());
        }

        let concurrency = Self::async_concurrency(limit, item_count)?;
        if let Some(plan) = self.try_build_async_db_map_plan(lambda)? {
            return Self::apply_db_map_plan_concurrently(items, plan, concurrency).await;
        }

        if concurrency == 1 || tokio::runtime::Handle::try_current().is_err() {
            let mut results = Vec::with_capacity(item_count);
            for item in items {
                results.push(self.call_lambda1(lambda, item).await?);
            }
            return Ok(results);
        }

        let funcs = self.funcs.clone();
        let resolutions = self.resolutions.clone();
        let call_resolutions = self.call_resolutions.clone();
        let cancel_flag = self.cancel_flag.clone();
        let lambda = Arc::new(lambda.clone());

        // Green-thread style fan-out: keep all work cooperative within the
        // current async runtime task instead of spawning Send tasks that may
        // migrate across OS threads.
        // Each child executor starts fresh — call_lambda immediately replaces
        // env/locals/frames from lambda.env_snapshot/locals_snapshot, so no
        // parent state needs to be copied into the child.
        let mut in_flight = FuturesUnordered::<
            std::pin::Pin<
                Box<
                    dyn std::future::Future<Output = Result<(usize, Value), RuntimeControl>> + Send,
                >,
            >,
        >::new();
        let mut iter = items.into_iter().enumerate();
        let mut results = vec![None; item_count];

        while in_flight.len() < concurrency {
            let Some((idx, item)) = iter.next() else {
                break;
            };

            let funcs = funcs.clone();
            let resolutions = resolutions.clone();
            let call_resolutions = call_resolutions.clone();
            let cancel_flag = cancel_flag.clone();
            let lambda = Arc::clone(&lambda);

            in_flight.push(Box::pin(async move {
                let mut child = Executor::new_lambda_child(funcs, resolutions, call_resolutions);
                child.set_cancel_flag(cancel_flag);
                child
                    .call_lambda1(lambda.as_ref(), item)
                    .await
                    .map(|value| (idx, value))
            }));
        }

        while let Some(next_result) = in_flight.next().await {
            let (idx, value) = next_result?;
            results[idx] = Some(value);

            if let Some((next_idx, next_item)) = iter.next() {
                let funcs = funcs.clone();
                let resolutions = resolutions.clone();
                let call_resolutions = call_resolutions.clone();
                let cancel_flag = cancel_flag.clone();
                let lambda = Arc::clone(&lambda);

                in_flight.push(Box::pin(async move {
                    let mut child =
                        Executor::new_lambda_child(funcs, resolutions, call_resolutions);
                    child.set_cancel_flag(cancel_flag);
                    child
                        .call_lambda1(lambda.as_ref(), next_item)
                        .await
                        .map(|value| (next_idx, value))
                }));
            }
        }

        Ok(results
            .into_iter()
            .map(|v| v.unwrap_or_else(Value::null))
            .collect())
    }

    pub(super) fn enqueue_async_discard_item(
        &self,
        scheduler: &mut AsyncDiscardScheduler,
        item: Value,
    ) {
        let funcs = self.funcs.clone();
        let resolutions = self.resolutions.clone();
        let call_resolutions = self.call_resolutions.clone();
        let cancel_flag = self.cancel_flag.clone();
        let lambda = Arc::clone(&scheduler.lambda);
        let item_bytes = item.as_bytes_buf().map(|bytes| bytes.len()).unwrap_or(0);

        scheduler.in_flight_bytes = scheduler.in_flight_bytes.saturating_add(item_bytes);

        scheduler.in_flight.push(Box::pin(async move {
            let mut child = Executor::new_lambda_child(funcs, resolutions, call_resolutions);
            child.set_cancel_flag(cancel_flag);
            let result = child.call_lambda1(lambda.as_ref(), item).await.map(|_| ());
            (item_bytes, result)
        }));
    }

    pub(super) async fn push_async_discard_item(
        &mut self,
        scheduler: &mut AsyncDiscardScheduler,
        item: Value,
    ) -> Result<(), RuntimeControl> {
        let item_bytes = item.as_bytes_buf().map(|bytes| bytes.len()).unwrap_or(0);

        while scheduler.in_flight.len() >= scheduler.concurrency
            || (item_bytes > 0
                && scheduler.in_flight_bytes > 0
                && scheduler.in_flight_bytes.saturating_add(item_bytes)
                    > scheduler.max_in_flight_bytes)
        {
            let Some((completed_bytes, next_result)) = scheduler.in_flight.next().await else {
                break;
            };
            scheduler.in_flight_bytes = scheduler.in_flight_bytes.saturating_sub(completed_bytes);
            next_result?;
        }

        self.enqueue_async_discard_item(scheduler, item);
        Ok(())
    }

    pub(super) async fn finish_async_discard_scheduler(
        &mut self,
        scheduler: &mut AsyncDiscardScheduler,
    ) -> Result<(), RuntimeControl> {
        while let Some((completed_bytes, next_result)) = scheduler.in_flight.next().await {
            scheduler.in_flight_bytes = scheduler.in_flight_bytes.saturating_sub(completed_bytes);
            next_result?;
        }
        Ok(())
    }

    pub(super) async fn try_execute_discard_async_expr(
        &mut self,
        expr: &Expr,
    ) -> Result<bool, RuntimeControl> {
        match &expr.kind {
            ExprKind::Call(callee, args) => {
                if let ExprKind::Ident(name) = &callee.kind {
                    if name == "async" && (args.len() == 2 || args.len() == 3) {
                        let source = self.eval_expr(args[0].expr()).await?;
                        let lambda_val = self.eval_expr(args[1].expr()).await?;
                        let lambda = lambda_val
                            .as_lambda()
                            .ok_or_else(|| {
                                RuntimeControl::Error(
                                    "async() second argument must be a lambda".into(),
                                )
                            })?
                            .clone();
                        let limit_val = if args.len() == 3 {
                            Some(self.eval_expr(args[2].expr()).await?)
                        } else {
                            None
                        };
                        self.async_each_iterable(&source, &lambda, limit_val.as_ref())
                            .await?;
                        return Ok(true);
                    }
                }

                if let ExprKind::Member(obj, method_name) = &callee.kind {
                    if method_name == "async" && (args.len() == 1 || args.len() == 2) {
                        let source = self.eval_expr(obj).await?;
                        if source.as_list().is_some()
                            || source.as_stream().is_some()
                            || source.as_lazy_stream().is_some()
                        {
                            let lambda_val = self.eval_expr(args[0].expr()).await?;
                            let lambda = lambda_val
                                .as_lambda()
                                .ok_or_else(|| {
                                    RuntimeControl::Error(
                                        "async() second argument must be a lambda".into(),
                                    )
                                })?
                                .clone();
                            let limit_val = if args.len() == 2 {
                                Some(self.eval_expr(args[1].expr()).await?)
                            } else {
                                None
                            };
                            self.async_each_iterable(&source, &lambda, limit_val.as_ref())
                                .await?;
                            return Ok(true);
                        }
                    }
                }

                if let ExprKind::OptMember(obj, method_name) = &callee.kind {
                    if method_name == "async" && (args.len() == 1 || args.len() == 2) {
                        let source = self.eval_expr(obj).await?;
                        if source.is_null() {
                            return Ok(true);
                        }
                        if source.as_list().is_some()
                            || source.as_stream().is_some()
                            || source.as_lazy_stream().is_some()
                        {
                            let lambda_val = self.eval_expr(args[0].expr()).await?;
                            let lambda = lambda_val
                                .as_lambda()
                                .ok_or_else(|| {
                                    RuntimeControl::Error(
                                        "async() second argument must be a lambda".into(),
                                    )
                                })?
                                .clone();
                            let limit_val = if args.len() == 2 {
                                Some(self.eval_expr(args[1].expr()).await?)
                            } else {
                                None
                            };
                            self.async_each_iterable(&source, &lambda, limit_val.as_ref())
                                .await?;
                            return Ok(true);
                        }
                    }
                }

                Ok(false)
            }

            ExprKind::Pipe(left, right) => {
                if let ExprKind::Call(callee, args) = &right.kind {
                    if let ExprKind::Ident(name) = &callee.kind {
                        if name == "async" && (args.len() == 1 || args.len() == 2) {
                            let source = self.eval_expr(left).await?;
                            let lambda_val = self.eval_expr(args[0].expr()).await?;
                            let lambda = lambda_val
                                .as_lambda()
                                .ok_or_else(|| {
                                    RuntimeControl::Error(
                                        "async() second argument must be a lambda".into(),
                                    )
                                })?
                                .clone();
                            let limit_val = if args.len() == 2 {
                                Some(self.eval_expr(args[1].expr()).await?)
                            } else {
                                None
                            };
                            self.async_each_iterable(&source, &lambda, limit_val.as_ref())
                                .await?;
                            return Ok(true);
                        }
                    }
                }

                Ok(false)
            }

            _ => Ok(false),
        }
    }

    pub(super) fn strip_force_throw_expr(expr: &Expr) -> &Expr {
        match &expr.kind {
            ExprKind::ForceThrow(inner) => Self::strip_force_throw_expr(inner),
            _ => expr,
        }
    }

    pub(super) fn block_return_expr(block: &Block) -> Option<&Expr> {
        let [stmt] = block.stmts.as_slice() else {
            return None;
        };
        match stmt {
            Stmt::Return { value, .. } | Stmt::Expr { expr: value, .. } => Some(value),
            _ => None,
        }
    }

    pub(super) fn arg_is_ident(arg: &Arg, name: &str) -> bool {
        matches!(&arg.expr().kind, ExprKind::Ident(ident) if ident == name)
    }

    pub(super) fn arg_is_single_ident_list(arg: &Arg, name: &str) -> bool {
        match &arg.expr().kind {
            ExprKind::List(items) if items.len() == 1 => {
                matches!(&items[0].kind, ExprKind::Ident(ident) if ident == name)
            }
            _ => false,
        }
    }

    pub(super) fn try_build_async_db_map_plan(
        &mut self,
        lambda: &LambdaDef,
    ) -> Result<Option<CachedDbPlan>, RuntimeControl> {
        let [lambda_param] = lambda.params.as_slice() else {
            return Ok(None);
        };

        let body = Self::strip_force_throw_expr(&lambda.body);
        let ExprKind::Call(callee, lambda_args) = &body.kind else {
            return Ok(None);
        };
        let ExprKind::Ident(fn_name) = &callee.kind else {
            return Ok(None);
        };
        let [db_arg, item_arg] = lambda_args.as_slice() else {
            return Ok(None);
        };
        if !Self::arg_is_ident(item_arg, lambda_param) {
            return Ok(None);
        }

        let receiver = match &db_arg.expr().kind {
            ExprKind::Ident(name) => lambda
                .env_snapshot
                .get(name)
                .cloned()
                .or_else(|| self.env.get(name).cloned())
                .unwrap_or_else(Value::null),
            _ => return Ok(None),
        };
        let Some(config_name) = Self::database_config_name_from_receiver(&receiver) else {
            return Ok(None);
        };

        let Some(fn_idx) = self.funcs.get_index(fn_name) else {
            return Ok(None);
        };
        let Some((call_id, method, sql)) = ({
            let fn_decl = self.funcs.get(fn_idx);
            let [db_param, item_param] = fn_decl.params.as_slice() else {
                return Ok(None);
            };
            let Some(return_expr) = Self::block_return_expr(&fn_decl.body) else {
                return Ok(None);
            };
            let return_expr = Self::strip_force_throw_expr(return_expr);
            let ExprKind::Call(db_callee, db_args) = &return_expr.kind else {
                return Ok(None);
            };
            let ExprKind::Member(db_receiver, method_name) = &db_callee.kind else {
                return Ok(None);
            };
            let ExprKind::Ident(receiver_name) = &db_receiver.kind else {
                return Ok(None);
            };
            if receiver_name != &db_param.name {
                return Ok(None);
            }

            let Some(method) = DatabaseMethod::parse(method_name) else {
                return Ok(None);
            };
            if !matches!(
                method,
                DatabaseMethod::Query | DatabaseMethod::QueryOne | DatabaseMethod::Execute
            ) {
                return Ok(None);
            }
            let Some(sql) = static_sql_arg(db_args) else {
                return Ok(None);
            };
            let Some(params_arg) = db_args.get(1) else {
                return Ok(None);
            };
            if !Self::arg_is_ident(params_arg, &item_param.name)
                && !Self::arg_is_single_ident_list(params_arg, &item_param.name)
            {
                return Ok(None);
            }

            Some((return_expr.id.0, method, sql.to_string()))
        }) else {
            return Ok(None);
        };

        self.get_database_plan(call_id, &config_name, method, &sql)
            .map(Some)
    }

    pub(super) async fn apply_db_map_plan_concurrently(
        items: Vec<Value>,
        plan: CachedDbPlan,
        concurrency: usize,
    ) -> Result<Vec<Value>, RuntimeControl> {
        let item_count = items.len();
        if concurrency == 1 || tokio::runtime::Handle::try_current().is_err() {
            let mut results = Vec::with_capacity(item_count);
            for item in items {
                results.push(
                    Self::execute_database_plan_params(&plan, std::slice::from_ref(&item)).await?,
                );
            }
            return Ok(results);
        }

        let plan = Arc::new(plan);
        let mut in_flight = FuturesUnordered::<
            std::pin::Pin<
                Box<
                    dyn std::future::Future<Output = Result<(usize, Value), RuntimeControl>> + Send,
                >,
            >,
        >::new();
        let mut iter = items.into_iter().enumerate();
        let mut results = vec![None; item_count];

        while in_flight.len() < concurrency {
            let Some((idx, item)) = iter.next() else {
                break;
            };
            let plan = Arc::clone(&plan);
            in_flight.push(Box::pin(async move {
                let params = [item];
                Self::execute_database_plan_params(&plan, &params)
                    .await
                    .map(|value| (idx, value))
            }));
        }

        while let Some(next_result) = in_flight.next().await {
            let (idx, value) = next_result?;
            results[idx] = Some(value);

            if let Some((next_idx, next_item)) = iter.next() {
                let plan = Arc::clone(&plan);
                in_flight.push(Box::pin(async move {
                    let params = [next_item];
                    Self::execute_database_plan_params(&plan, &params)
                        .await
                        .map(|value| (next_idx, value))
                }));
            }
        }

        Ok(results
            .into_iter()
            .map(|value| value.unwrap_or_else(Value::null))
            .collect())
    }

    /// Execute a stream body with pipeline ops applied to each emitted value.
    /// Truly lazy: stops executing the stream body as soon as `limit` items pass the pipeline.
    #[async_recursion::async_recursion]
    pub(super) async fn collect_stream_with_ops(
        &mut self,
        stream_val: &Value,
        ops: &[LazyOp],
        limit: Option<usize>,
    ) -> Result<Vec<Value>, RuntimeControl> {
        let stream_def = stream_val
            .as_stream()
            .ok_or_else(|| RuntimeControl::Error("Expected stream value".into()))?;

        let body = stream_def.body.clone();
        let saved_env = stream_def.env_snapshot.clone();
        let captured_locals = stream_def.locals_snapshot.clone();
        let ops = ops.to_vec();

        let prev_env = std::mem::replace(&mut self.env, saved_env);
        let base = self.locals_slab.len();
        let prev_frames = self.frames.clone();
        self.locals_slab.extend_from_slice(&captured_locals);
        self.frames.push(CallFrame { base });

        // Store ops on self so execute_stream_stmt_piped can access them
        let prev_pipeline_ops = std::mem::replace(&mut self.pipeline_ops, ops);

        let mut items = Vec::new();
        self.env.begin_scope();
        let exec_result = self
            .execute_stream_block_unified(&body, &mut items, limit, StreamMode::Piped)
            .await;
        self.env.end_scope();

        self.pipeline_ops = prev_pipeline_ops;
        self.frames = prev_frames;
        self.locals_slab.truncate(base);
        self.env = prev_env;

        match exec_result {
            Ok(())
            | Err(RuntimeControl::Break)
            | Err(RuntimeControl::Return(_))
            | Err(RuntimeControl::Emit(_))
            | Err(RuntimeControl::Continue) => Ok(items),
            Err(RuntimeControl::Error(e)) => Err(RuntimeControl::Error(e)),
            Err(RuntimeControl::Throw(v)) => Err(RuntimeControl::Throw(v)),
        }
    }

    #[allow(dead_code)]
    #[async_recursion::async_recursion]
    pub(super) async fn process_stream_item_with_ops<F>(
        &mut self,
        value: Value,
        ops: &[LazyOp],
        limit: Option<usize>,
        produced: &mut usize,
        on_item: &mut F,
    ) -> Result<(), RuntimeControl>
    where
        F: FnMut(&mut Self, Value) -> Result<(), RuntimeControl> + Send,
    {
        self.check_cancelled()?;
        let mut current = value;
        for op in ops {
            self.check_cancelled()?;
            match op {
                LazyOp::Map(lambda) => {
                    current = self.call_lambda1(lambda, current).await?;
                }
                LazyOp::Filter(lambda) => {
                    let test = self.call_lambda(lambda, &[current.clone()]).await?;
                    if !truthy(&test) {
                        return Ok(());
                    }
                }

                LazyOp::Take(n) => {
                    let n = *n as f64;
                    if !n.is_finite() || n <= 0.0 {
                        return Ok(());
                    }
                    if (*produced as f64) >= n {
                        return Ok(());
                    }
                }
                LazyOp::Each(lambda) => {
                    self.call_lambda(lambda, &[current.clone()]).await?;
                }
                LazyOp::SplitByte(_) => {}
            }
        }

        on_item(self, current)?;
        *produced += 1;
        if let Some(max) = limit
            && *produced >= max
        {
            return Err(RuntimeControl::Break);
        }
        Ok(())
    }

    /// Fold one item into an accumulator after applying lazy pipeline ops.
    #[async_recursion::async_recursion]
    pub(super) async fn reduce_item_with_ops(
        &mut self,
        mut current: Value,
        ops: &[LazyOp],
        reducer: &LambdaDef,
        acc: &mut Value,
    ) -> Result<(), RuntimeControl> {
        self.check_cancelled()?;
        for op in ops {
            self.check_cancelled()?;
            match op {
                LazyOp::Map(lambda) => {
                    current = self.call_lambda1(lambda, current).await?;
                }
                LazyOp::Filter(lambda) => {
                    let test = self.call_lambda(lambda, &[current.clone()]).await?;
                    if !truthy(&test) {
                        return Ok(());
                    }
                }
                LazyOp::Each(lambda) => {
                    self.call_lambda(lambda, &[current.clone()]).await?;
                }

                LazyOp::Take(n) => {
                    let n = *n as f64;
                    if !n.is_finite() || n <= 0.0 {
                        return Ok(());
                    }
                    let count = acc.as_number().ok_or_else(|| {
                        RuntimeControl::Error("Accumulator must be a number for take()".into())
                    })?;
                    if count >= n {
                        return Ok(());
                    }
                }
                LazyOp::SplitByte(_) => {}
            }
        }

        let prev_acc = std::mem::replace(acc, Value::null());
        *acc = self.call_lambda2(reducer, prev_acc, current).await?;
        Ok(())
    }

    /// Execute a stream block and fold each emitted value into `acc`.
    #[async_recursion::async_recursion]
    pub(super) async fn execute_stream_block_reduce(
        &mut self,
        block: &Block,
        ops: &[LazyOp],
        reducer: &LambdaDef,
        acc: &mut Value,
    ) -> Result<(), RuntimeControl> {
        for stmt in &block.stmts {
            self.check_cancelled()?;
            self.execute_stream_stmt_reduce(stmt, ops, reducer, acc)
                .await?;
        }
        Ok(())
    }

    /// Execute one statement in reduce-stream mode.
    #[async_recursion::async_recursion]
    pub(super) async fn execute_stream_stmt_reduce(
        &mut self,
        stmt: &Stmt,
        ops: &[LazyOp],
        reducer: &LambdaDef,
        acc: &mut Value,
    ) -> Result<(), RuntimeControl> {
        match stmt {
            Stmt::Emit { value, .. } => {
                self.check_cancelled()?;
                let value = self.eval_expr(value).await?;
                self.reduce_item_with_ops(value, ops, reducer, acc).await
            }
            Stmt::EmitFrom { value, .. } => {
                let source = self.eval_expr(value).await?;
                self.reduce_iterable_with_ops(&source, ops, reducer, acc)
                    .await
            }
            Stmt::While { cond, body, .. } => {
                loop {
                    self.check_cancelled()?;
                    let c = self.eval_expr(cond).await?;
                    if !truthy(&c) {
                        break;
                    }
                    self.env.begin_scope();
                    let res = self
                        .execute_stream_block_reduce(body, ops, reducer, acc)
                        .await;
                    self.env.end_scope();
                    match res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                }
                Ok(())
            }
            Stmt::Loop { body, .. } => {
                loop {
                    self.check_cancelled()?;
                    self.env.begin_scope();
                    let res = self
                        .execute_stream_block_reduce(body, ops, reducer, acc)
                        .await;
                    self.env.end_scope();
                    match res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                }
                Ok(())
            }
            Stmt::If {
                cond, then_, else_, ..
            } => {
                let c = self.eval_expr(cond).await?;
                if truthy(&c) {
                    self.execute_stream_block_reduce(then_, ops, reducer, acc)
                        .await
                } else if let Some(e) = else_ {
                    self.execute_stream_block_reduce(e, ops, reducer, acc).await
                } else {
                    Ok(())
                }
            }
            Stmt::ForIn {
                variable,
                index_variable,
                iterable,
                body,
                ..
            } => {
                let name = match &variable.kind {
                    ExprKind::Ident(name) => name.clone(),
                    _ => {
                        return Err(RuntimeControl::Error(
                            "For-in loop variable must be an identifier".into(),
                        ));
                    }
                };

                let iter_val = self.eval_expr(iterable).await?;
                let loop_items = self.materialize_for_in_items(iter_val).await?;
                let index_name = index_variable.as_ref().and_then(|expr| match &expr.kind {
                    ExprKind::Ident(name) => Some(name.clone()),
                    _ => None,
                });

                for (index, item) in loop_items.into_iter().enumerate() {
                    self.check_cancelled()?;
                    self.env.begin_scope();
                    self.env.define(name.clone(), item);
                    if let Some(index_name) = &index_name {
                        self.env
                            .define(index_name.clone(), Value::number(index as f64));
                    }
                    let body_res = self
                        .execute_stream_block_reduce(body, ops, reducer, acc)
                        .await;
                    self.env.end_scope();
                    match body_res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                }
                Ok(())
            }
            other => self.execute_stmt(other).await,
        }
    }

    /// Fold over list/stream/lazy-stream sources with optional lazy ops.
    #[async_recursion::async_recursion]
    pub(super) async fn reduce_iterable_with_ops(
        &mut self,
        source: &Value,
        ops: &[LazyOp],
        reducer: &LambdaDef,
        acc: &mut Value,
    ) -> Result<(), RuntimeControl> {
        if let Some(lazy) = source.as_lazy_stream() {
            let mut all_ops = lazy.ops.clone();
            all_ops.extend_from_slice(ops);
            return self
                .reduce_iterable_with_ops(&lazy.source, &all_ops, reducer, acc)
                .await;
        }

        if source.as_list().is_some() {
            let mut idx = 0usize;
            loop {
                self.check_cancelled()?;
                let next = match source.as_list() {
                    Some(items) => items.get(idx).cloned(),
                    None => None,
                };
                let Some(item) = next else {
                    break;
                };
                idx += 1;
                self.reduce_item_with_ops(item, ops, reducer, acc).await?;
            }
            return Ok(());
        }

        if let Some(bytes_buf) = source.as_bytes_buf() {
            let bytes_buf = bytes_buf.clone();
            let (split_byte, rest_ops): (Option<u8>, &[LazyOp]) = match ops.first() {
                Some(LazyOp::SplitByte(b)) => (Some(*b), &ops[1..]),
                _ => (None, ops),
            };
            let data: &[u8] = bytes_buf.as_ref();
            if let Some(needle) = split_byte {
                let mut seg_start = 0usize;
                loop {
                    self.check_cancelled()?;
                    match simd_memchr(needle, &data[seg_start..]) {
                        Some(rel) => {
                            let delim_pos = seg_start + rel;
                            let item = Value::bytes(bytes_buf.slice(seg_start..delim_pos));
                            self.reduce_item_with_ops(item, rest_ops, reducer, acc)
                                .await?;
                            seg_start = delim_pos + 1;
                        }
                        None => {
                            let item = Value::bytes(bytes_buf.slice(seg_start..data.len()));
                            self.reduce_item_with_ops(item, rest_ops, reducer, acc)
                                .await?;
                            break;
                        }
                    }
                }
            } else {
                for i in 0..data.len() {
                    self.check_cancelled()?;
                    let item = Value::number(data[i] as f64);
                    self.reduce_item_with_ops(item, ops, reducer, acc).await?;
                }
            }
            return Ok(());
        }

        let stream_def = source
            .as_stream()
            .ok_or_else(|| RuntimeControl::Error("Expected stream value".into()))?;

        let body = stream_def.body.clone();
        let saved_env = stream_def.env_snapshot.clone();
        let captured_locals = stream_def.locals_snapshot.clone();

        let prev_env = std::mem::replace(&mut self.env, saved_env);
        let base = self.locals_slab.len();
        let prev_frames = self.frames.clone();
        self.locals_slab.extend_from_slice(&captured_locals);
        self.frames.push(CallFrame { base });

        self.env.begin_scope();
        let exec_result = self
            .execute_stream_block_reduce(&body, ops, reducer, acc)
            .await;
        self.env.end_scope();

        self.frames = prev_frames;
        self.locals_slab.truncate(base);
        self.env = prev_env;

        match exec_result {
            Ok(())
            | Err(RuntimeControl::Break)
            | Err(RuntimeControl::Return(_))
            | Err(RuntimeControl::Emit(_))
            | Err(RuntimeControl::Continue) => Ok(()),
            Err(RuntimeControl::Error(e)) => Err(RuntimeControl::Error(e)),
            Err(RuntimeControl::Throw(v)) => Err(RuntimeControl::Throw(v)),
        }
    }

    #[async_recursion::async_recursion]
    pub(super) async fn process_stream_item_with_async_discard(
        &mut self,
        value: Value,
        ops: &[LazyOp],
        limit: Option<usize>,
        produced: &mut usize,
        scheduler: &mut AsyncDiscardScheduler,
    ) -> Result<(), RuntimeControl> {
        self.check_cancelled()?;
        let mut current = value;
        for op in ops {
            self.check_cancelled()?;
            match op {
                LazyOp::Map(lambda) => {
                    current = self.call_lambda1(lambda, current).await?;
                }
                LazyOp::Filter(lambda) => {
                    let test = self.call_lambda(lambda, &[current.clone()]).await?;
                    if !truthy(&test) {
                        return Ok(());
                    }
                }
                LazyOp::Each(lambda) => {
                    self.call_lambda(lambda, &[current.clone()]).await?;
                }

                LazyOp::Take(n) => {
                    let n = *n as f64;
                    if !n.is_finite() || n <= 0.0 {
                        return Ok(());
                    }
                    if (*produced as f64) >= n {
                        return Ok(());
                    }
                }
                LazyOp::SplitByte(_) => {}
            }
        }

        self.push_async_discard_item(scheduler, current).await?;
        *produced += 1;
        if let Some(max) = limit
            && *produced >= max
        {
            return Err(RuntimeControl::Break);
        }
        Ok(())
    }

    #[async_recursion::async_recursion]
    pub(super) async fn for_each_iterable_item_with_async_discard(
        &mut self,
        source: &Value,
        ops: &[LazyOp],
        limit: Option<usize>,
        produced: &mut usize,
        scheduler: &mut AsyncDiscardScheduler,
    ) -> Result<(), RuntimeControl> {
        if let Some(lazy) = source.as_lazy_stream() {
            let mut all_ops = lazy.ops.clone();
            all_ops.extend_from_slice(ops);
            return self
                .for_each_iterable_item_with_async_discard(
                    &lazy.source,
                    &all_ops,
                    limit,
                    produced,
                    scheduler,
                )
                .await;
        }

        if source.as_list().is_some() {
            let mut idx = 0usize;
            loop {
                let next = match source.as_list() {
                    Some(items) => items.get(idx).cloned(),
                    None => None,
                };
                let Some(item) = next else {
                    break;
                };
                idx += 1;
                self.process_stream_item_with_async_discard(item, ops, limit, produced, scheduler)
                    .await?;
            }
            return Ok(());
        }

        if let Some(bytes_buf) = source.as_bytes_buf() {
            let bytes_buf = bytes_buf.clone();
            let (split_byte, rest_ops): (Option<u8>, &[LazyOp]) = match ops.first() {
                Some(LazyOp::SplitByte(b)) => (Some(*b), &ops[1..]),
                _ => (None, ops),
            };
            let data: &[u8] = bytes_buf.as_ref();
            if let Some(needle) = split_byte {
                let mut seg_start = 0usize;
                loop {
                    self.check_cancelled()?;
                    match simd_memchr(needle, &data[seg_start..]) {
                        Some(rel) => {
                            let delim_pos = seg_start + rel;
                            let item = Value::bytes(bytes_buf.slice(seg_start..delim_pos));
                            self.process_stream_item_with_async_discard(
                                item, rest_ops, limit, produced, scheduler,
                            )
                            .await?;
                            seg_start = delim_pos + 1;
                        }
                        None => {
                            let item = Value::bytes(bytes_buf.slice(seg_start..data.len()));
                            self.process_stream_item_with_async_discard(
                                item, rest_ops, limit, produced, scheduler,
                            )
                            .await?;
                            break;
                        }
                    }
                }
            } else {
                for i in 0..data.len() {
                    self.check_cancelled()?;
                    let item = Value::number(data[i] as f64);
                    self.process_stream_item_with_async_discard(
                        item, ops, limit, produced, scheduler,
                    )
                    .await?;
                }
            }
            return Ok(());
        }

        let stream_def = source
            .as_stream()
            .ok_or_else(|| RuntimeControl::Error("Expected stream value".into()))?;

        let body = stream_def.body.clone();
        let saved_env = stream_def.env_snapshot.clone();
        let captured_locals = stream_def.locals_snapshot.clone();

        let prev_env = std::mem::replace(&mut self.env, saved_env);
        let base = self.locals_slab.len();
        let prev_frames = self.frames.clone();
        self.locals_slab.extend_from_slice(&captured_locals);
        self.frames.push(CallFrame { base });

        self.env.begin_scope();
        let exec_result = self
            .execute_stream_block_with_async_discard(&body, ops, limit, produced, scheduler)
            .await;
        self.env.end_scope();

        self.frames = prev_frames;
        self.locals_slab.truncate(base);
        self.env = prev_env;

        match exec_result {
            Ok(())
            | Err(RuntimeControl::Break)
            | Err(RuntimeControl::Return(_))
            | Err(RuntimeControl::Emit(_))
            | Err(RuntimeControl::Continue) => Ok(()),
            Err(RuntimeControl::Error(e)) => Err(RuntimeControl::Error(e)),
            Err(RuntimeControl::Throw(v)) => Err(RuntimeControl::Throw(v)),
        }
    }

    #[async_recursion::async_recursion]
    pub(super) async fn execute_stream_block_with_async_discard(
        &mut self,
        block: &Block,
        ops: &[LazyOp],
        limit: Option<usize>,
        produced: &mut usize,
        scheduler: &mut AsyncDiscardScheduler,
    ) -> Result<(), RuntimeControl> {
        for stmt in &block.stmts {
            self.check_cancelled()?;
            self.execute_stream_stmt_with_async_discard(stmt, ops, limit, produced, scheduler)
                .await?;
            if let Some(max) = limit
                && *produced >= max
            {
                return Err(RuntimeControl::Break);
            }
        }
        Ok(())
    }

    #[async_recursion::async_recursion]
    pub(super) async fn execute_stream_stmt_with_async_discard(
        &mut self,
        stmt: &Stmt,
        ops: &[LazyOp],
        limit: Option<usize>,
        produced: &mut usize,
        scheduler: &mut AsyncDiscardScheduler,
    ) -> Result<(), RuntimeControl> {
        match stmt {
            Stmt::Emit { value, .. } => {
                self.check_cancelled()?;
                let value = self.eval_expr(value).await?;
                self.process_stream_item_with_async_discard(value, ops, limit, produced, scheduler)
                    .await
            }
            Stmt::EmitFrom { value, .. } => {
                let source = self.eval_expr(value).await?;
                self.for_each_iterable_item_with_async_discard(
                    &source, ops, limit, produced, scheduler,
                )
                .await
            }
            Stmt::While { cond, body, .. } => {
                loop {
                    self.check_cancelled()?;
                    let c = self.eval_expr(cond).await?;
                    if !truthy(&c) {
                        break;
                    }
                    self.env.begin_scope();
                    let res = self
                        .execute_stream_block_with_async_discard(
                            body, ops, limit, produced, scheduler,
                        )
                        .await;
                    self.env.end_scope();
                    match res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                    if let Some(max) = limit
                        && *produced >= max
                    {
                        return Err(RuntimeControl::Break);
                    }
                }
                Ok(())
            }
            Stmt::Loop { body, .. } => {
                loop {
                    self.check_cancelled()?;
                    self.env.begin_scope();
                    let res = self
                        .execute_stream_block_with_async_discard(
                            body, ops, limit, produced, scheduler,
                        )
                        .await;
                    self.env.end_scope();
                    match res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                    if let Some(max) = limit
                        && *produced >= max
                    {
                        return Err(RuntimeControl::Break);
                    }
                }
                Ok(())
            }
            Stmt::If {
                cond, then_, else_, ..
            } => {
                let c = self.eval_expr(cond).await?;
                if truthy(&c) {
                    self.execute_stream_block_with_async_discard(
                        then_, ops, limit, produced, scheduler,
                    )
                    .await
                } else if let Some(e) = else_ {
                    self.execute_stream_block_with_async_discard(e, ops, limit, produced, scheduler)
                        .await
                } else {
                    Ok(())
                }
            }
            Stmt::ForIn {
                variable,
                index_variable,
                iterable,
                body,
                ..
            } => {
                let name = match &variable.kind {
                    ExprKind::Ident(name) => name.clone(),
                    _ => {
                        return Err(RuntimeControl::Error(
                            "For-in loop variable must be an identifier".into(),
                        ));
                    }
                };
                let index_name = index_variable.as_ref().and_then(|expr| match &expr.kind {
                    ExprKind::Ident(name) => Some(name.clone()),
                    _ => None,
                });
                let iter_val = self.eval_expr(iterable).await?;
                if let Some(list_items) = iter_val.as_list() {
                    let mut idx = 0usize;
                    loop {
                        self.check_cancelled()?;
                        let Some(item) = list_items.get(idx).cloned() else {
                            break;
                        };
                        idx += 1;
                        self.env.begin_scope();
                        self.env.define(name.clone(), item);
                        if let Some(index_name) = &index_name {
                            self.env
                                .define(index_name.clone(), Value::number((idx - 1) as f64));
                        }
                        let body_res = self
                            .execute_stream_block_with_async_discard(
                                body, ops, limit, produced, scheduler,
                            )
                            .await;
                        self.env.end_scope();
                        match body_res {
                            Ok(()) => {}
                            Err(RuntimeControl::Continue) => continue,
                            Err(RuntimeControl::Break) => break,
                            Err(other) => return Err(other),
                        }
                        if let Some(max) = limit
                            && *produced >= max
                        {
                            return Err(RuntimeControl::Break);
                        }
                    }
                }
                Ok(())
            }
            other => self.execute_stmt(other).await,
        }
    }

    #[allow(dead_code)]
    #[async_recursion::async_recursion]
    pub async fn for_each_iterable_item_with_ops<F>(
        &mut self,
        source: &Value,
        ops: &[LazyOp],
        limit: Option<usize>,
        produced: &mut usize,
        on_item: &mut F,
    ) -> Result<(), RuntimeControl>
    where
        F: FnMut(&mut Self, Value) -> Result<(), RuntimeControl> + Send,
    {
        if let Some(lazy) = source.as_lazy_stream() {
            let mut all_ops = lazy.ops.clone();
            all_ops.extend_from_slice(ops);
            return self
                .for_each_iterable_item_with_ops(&lazy.source, &all_ops, limit, produced, on_item)
                .await;
        }

        if source.as_list().is_some() {
            let mut idx = 0usize;
            loop {
                let next = match source.as_list() {
                    Some(items) => items.get(idx).cloned(),
                    None => None,
                };
                let Some(item) = next else {
                    break;
                };
                idx += 1;
                self.process_stream_item_with_ops(item, ops, limit, produced, on_item)
                    .await?;
            }
            return Ok(());
        }

        if let Some(bytes_buf) = source.as_bytes_buf() {
            let bytes_buf = bytes_buf.clone();
            let (split_byte, rest_ops): (Option<u8>, &[LazyOp]) = match ops.first() {
                Some(LazyOp::SplitByte(b)) => (Some(*b), &ops[1..]),
                _ => (None, ops),
            };
            let data: &[u8] = bytes_buf.as_ref();
            if let Some(needle) = split_byte {
                let mut seg_start = 0usize;
                loop {
                    self.check_cancelled()?;
                    match simd_memchr(needle, &data[seg_start..]) {
                        Some(rel) => {
                            let delim_pos = seg_start + rel;
                            let item = Value::bytes(bytes_buf.slice(seg_start..delim_pos));
                            self.process_stream_item_with_ops(
                                item, rest_ops, limit, produced, on_item,
                            )
                            .await?;
                            seg_start = delim_pos + 1;
                        }
                        None => {
                            let item = Value::bytes(bytes_buf.slice(seg_start..data.len()));
                            self.process_stream_item_with_ops(
                                item, rest_ops, limit, produced, on_item,
                            )
                            .await?;
                            break;
                        }
                    }
                }
            } else {
                for i in 0..data.len() {
                    self.check_cancelled()?;
                    let item = Value::number(data[i] as f64);
                    self.process_stream_item_with_ops(item, ops, limit, produced, on_item)
                        .await?;
                }
            }
            return Ok(());
        }

        let stream_def = source
            .as_stream()
            .ok_or_else(|| RuntimeControl::Error("Expected stream value".into()))?;

        let body = stream_def.body.clone();
        let saved_env = stream_def.env_snapshot.clone();
        let captured_locals = stream_def.locals_snapshot.clone();

        let prev_env = std::mem::replace(&mut self.env, saved_env);
        let base = self.locals_slab.len();
        let prev_frames = self.frames.clone();
        self.locals_slab.extend_from_slice(&captured_locals);
        self.frames.push(CallFrame { base });

        self.env.begin_scope();
        let exec_result = self
            .execute_stream_block_with_consumer(&body, ops, limit, produced, on_item)
            .await;
        self.env.end_scope();

        self.frames = prev_frames;
        self.locals_slab.truncate(base);
        self.env = prev_env;

        match exec_result {
            Ok(())
            | Err(RuntimeControl::Break)
            | Err(RuntimeControl::Return(_))
            | Err(RuntimeControl::Emit(_))
            | Err(RuntimeControl::Continue) => Ok(()),
            Err(RuntimeControl::Error(e)) => Err(RuntimeControl::Error(e)),
            Err(RuntimeControl::Throw(v)) => Err(RuntimeControl::Throw(v)),
        }
    }

    #[allow(dead_code)]
    #[async_recursion::async_recursion]
    pub(super) async fn execute_stream_block_with_consumer<F>(
        &mut self,
        block: &Block,
        ops: &[LazyOp],
        limit: Option<usize>,
        produced: &mut usize,
        on_item: &mut F,
    ) -> Result<(), RuntimeControl>
    where
        F: FnMut(&mut Self, Value) -> Result<(), RuntimeControl> + Send,
    {
        for stmt in &block.stmts {
            self.check_cancelled()?;
            self.execute_stream_stmt_with_consumer(stmt, ops, limit, produced, on_item)
                .await?;
            if let Some(max) = limit
                && *produced >= max
            {
                return Err(RuntimeControl::Break);
            }
        }
        Ok(())
    }

    #[allow(dead_code)]
    #[async_recursion::async_recursion]
    pub(super) async fn execute_stream_stmt_with_consumer<F>(
        &mut self,
        stmt: &Stmt,
        ops: &[LazyOp],
        limit: Option<usize>,
        produced: &mut usize,
        on_item: &mut F,
    ) -> Result<(), RuntimeControl>
    where
        F: FnMut(&mut Self, Value) -> Result<(), RuntimeControl> + Send,
    {
        match stmt {
            Stmt::Emit { value, .. } => {
                self.check_cancelled()?;
                let value = self.eval_expr(value).await?;
                self.process_stream_item_with_ops(value, ops, limit, produced, on_item)
                    .await
            }
            Stmt::EmitFrom { value, .. } => {
                let source = self.eval_expr(value).await?;
                self.for_each_iterable_item_with_ops(&source, ops, limit, produced, on_item)
                    .await
            }
            Stmt::While { cond, body, .. } => {
                loop {
                    self.check_cancelled()?;
                    let c = self.eval_expr(cond).await?;
                    if !truthy(&c) {
                        break;
                    }
                    self.env.begin_scope();
                    let res = self
                        .execute_stream_block_with_consumer(body, ops, limit, produced, on_item)
                        .await;
                    self.env.end_scope();
                    match res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                    if let Some(max) = limit
                        && *produced >= max
                    {
                        return Err(RuntimeControl::Break);
                    }
                }
                Ok(())
            }
            Stmt::Loop { body, .. } => {
                loop {
                    self.check_cancelled()?;
                    self.env.begin_scope();
                    let res = self
                        .execute_stream_block_with_consumer(body, ops, limit, produced, on_item)
                        .await;
                    self.env.end_scope();
                    match res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                    if let Some(max) = limit
                        && *produced >= max
                    {
                        return Err(RuntimeControl::Break);
                    }
                }
                Ok(())
            }
            Stmt::If {
                cond, then_, else_, ..
            } => {
                let c = self.eval_expr(cond).await?;
                if truthy(&c) {
                    self.execute_stream_block_with_consumer(then_, ops, limit, produced, on_item)
                        .await
                } else if let Some(e) = else_ {
                    self.execute_stream_block_with_consumer(e, ops, limit, produced, on_item)
                        .await
                } else {
                    Ok(())
                }
            }
            Stmt::ForIn {
                variable,
                index_variable,
                iterable,
                body,
                ..
            } => {
                let name = match &variable.kind {
                    ExprKind::Ident(name) => name.clone(),
                    _ => {
                        return Err(RuntimeControl::Error(
                            "For-in loop variable must be an identifier".into(),
                        ));
                    }
                };
                let index_name = index_variable.as_ref().and_then(|expr| match &expr.kind {
                    ExprKind::Ident(name) => Some(name.clone()),
                    _ => None,
                });
                let iter_val = self.eval_expr(iterable).await?;
                if let Some(list_items) = iter_val.as_list() {
                    let mut idx = 0usize;
                    loop {
                        self.check_cancelled()?;
                        let Some(item) = list_items.get(idx).cloned() else {
                            break;
                        };
                        idx += 1;
                        self.env.begin_scope();
                        self.env.define(name.clone(), item);
                        if let Some(index_name) = &index_name {
                            self.env
                                .define(index_name.clone(), Value::number((idx - 1) as f64));
                        }
                        let body_res = self
                            .execute_stream_block_with_consumer(body, ops, limit, produced, on_item)
                            .await;
                        self.env.end_scope();
                        match body_res {
                            Ok(()) => {}
                            Err(RuntimeControl::Continue) => continue,
                            Err(RuntimeControl::Break) => break,
                            Err(other) => return Err(other),
                        }
                        if let Some(max) = limit
                            && *produced >= max
                        {
                            return Err(RuntimeControl::Break);
                        }
                    }
                }
                Ok(())
            }
            other => self.execute_stmt(other).await,
        }
    }

    /// Unified stream block executor.
    /// `Collect` mode: push emitted values directly.
    /// `Piped` mode: run `self.pipeline_ops` on each value before pushing.
    pub(super) async fn execute_stream_block_unified(
        &mut self,
        block: &Block,
        items: &mut Vec<Value>,
        limit: Option<usize>,
        mode: StreamMode,
    ) -> Result<(), RuntimeControl> {
        for stmt in &block.stmts {
            self.check_cancelled()?;
            self.execute_stream_stmt_unified(stmt, items, limit, mode.clone())
                .await?;
            if let Some(max) = limit
                && items.len() >= max
            {
                return Err(RuntimeControl::Break);
            }
        }
        Ok(())
    }

    /// Unified single-statement stream executor.
    /// `Collect` mode pushes emitted values directly; `Piped` applies `self.pipeline_ops` first.
    #[async_recursion::async_recursion]
    pub(super) async fn execute_stream_stmt_unified(
        &mut self,
        stmt: &Stmt,
        items: &mut Vec<Value>,
        limit: Option<usize>,
        mode: StreamMode,
    ) -> Result<(), RuntimeControl> {
        self.check_cancelled()?;
        match stmt {
            Stmt::Emit { value, .. } => {
                let val = self.eval_expr(value).await?;
                match mode {
                    StreamMode::Collect => {
                        items.push(val);
                        if let Some(max) = limit
                            && items.len() >= max
                        {
                            return Err(RuntimeControl::Break);
                        }
                    }
                    StreamMode::Render {
                        ref body,
                        ref variable,
                        var_slot,
                        frame_base,
                        for_id,
                    } => {
                        let body = body.clone();
                        let variable = variable.to_string();
                        let mut row_buf = String::new();
                        if let (Some(slot), Some(base)) = (var_slot, frame_base) {
                            // Write the emitted value into the route frame's slab slot.
                            self.locals_slab[base + slot as usize] = val;
                            // Temporarily pop the stream frame so that eval_expr
                            // resolves body variable slots against the route frame
                            // (which is now self.frames.last()).
                            let stream_frame = self.frames.pop();
                            let result = self.render_html_nodes(&body, &mut row_buf).await;
                            if let Some(f) = stream_frame {
                                self.frames.push(f);
                            }
                            result?;
                        } else {
                            self.env.begin_scope();
                            self.env.define(variable, val);
                            self.render_html_nodes(&body, &mut row_buf).await?;
                            self.env.end_scope();
                        }
                        if !row_buf.is_empty() {
                            let mut chunk = String::new();
                            chunk.push_str("<template id=\"ryo-t-");
                            chunk.push_str(&for_id.to_string());
                            chunk.push_str("\">");
                            chunk.push_str(&row_buf);
                            chunk.push_str("</template>");
                            chunk.push_str("<script>(function(){");
                            chunk.push_str("var t=document.getElementById('ryo-t-");
                            chunk.push_str(&for_id.to_string());
                            chunk.push_str("');if(!t)return;");
                            chunk.push_str("var d=document.getElementById('ryo-for-");
                            chunk.push_str(&for_id.to_string());
                            chunk.push_str("');");
                            chunk.push_str("var s=d&&d.nextElementSibling;");
                            chunk.push_str("while(s&&s.tagName!=='TABLE')s=s.nextElementSibling;");
                            chunk.push_str("(s?s.tBodies[0]||s:d||document.body)");
                            chunk.push_str(".insertAdjacentHTML('beforeend',t.innerHTML);");
                            chunk.push_str("t.remove()");
                            chunk.push_str("})()</script>");
                            self.flush_html_chunk(chunk).await;
                        }
                    }
                    StreamMode::Piped => {
                        let mut current = val;
                        let mut pass = true;
                        let ops = std::mem::take(&mut self.pipeline_ops);
                        for op in &ops {
                            self.check_cancelled()?;
                            match op {
                                LazyOp::Map(lambda) => {
                                    current = self.call_lambda1(lambda, current).await?;
                                }
                                LazyOp::Filter(lambda) => {
                                    let test = self.call_lambda(lambda, &[current.clone()]).await?;
                                    if !truthy(&test) {
                                        pass = false;
                                        break;
                                    }
                                }
                                LazyOp::Each(lambda) => {
                                    self.call_lambda(lambda, &[current.clone()]).await?;
                                }

                                LazyOp::Take(n) => {
                                    let n = *n as f64;
                                    if !n.is_finite() || n <= 0.0 {
                                        pass = false;
                                        break;
                                    }
                                    if (items.len() as f64) >= n {
                                        pass = false;
                                        break;
                                    }
                                }
                                LazyOp::SplitByte(_) => {}
                            }
                        }
                        self.pipeline_ops = ops;
                        if pass {
                            items.push(current);
                            if let Some(max) = limit
                                && items.len() >= max
                            {
                                return Err(RuntimeControl::Break);
                            }
                        }
                    }
                }
                Ok(())
            }

            Stmt::EmitFrom { value, .. } => {
                let val = self.eval_expr(value).await?;
                if let Some(list) = val.as_list() {
                    let list = list.clone();
                    for item in list {
                        self.check_cancelled()?;
                        items.push(item);
                        if let Some(max) = limit
                            && items.len() >= max
                        {
                            return Err(RuntimeControl::Break);
                        }
                    }
                } else if val.as_stream().is_some() {
                    let sub_items = self
                        .collect_stream_items(&val, limit.map(|l| l - items.len()))
                        .await?;
                    for item in sub_items {
                        self.check_cancelled()?;
                        items.push(item);
                        if let Some(max) = limit
                            && items.len() >= max
                        {
                            return Err(RuntimeControl::Break);
                        }
                    }
                } else {
                    return Err(RuntimeControl::Error(
                        "emit from expects a list or stream".into(),
                    ));
                }
                Ok(())
            }

            Stmt::While { cond, body, .. } => {
                loop {
                    self.check_cancelled()?;
                    let c = self.eval_expr(cond).await?;
                    if !truthy(&c) {
                        break;
                    }
                    self.env.begin_scope();
                    let res = self
                        .execute_stream_block_unified(body, items, limit, mode.clone())
                        .await;
                    self.env.end_scope();
                    match res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                    if let Some(max) = limit
                        && items.len() >= max
                    {
                        return Err(RuntimeControl::Break);
                    }
                }
                Ok(())
            }

            Stmt::Loop { body, .. } => {
                loop {
                    self.check_cancelled()?;
                    self.env.begin_scope();
                    let res = self
                        .execute_stream_block_unified(body, items, limit, mode.clone())
                        .await;
                    self.env.end_scope();
                    match res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                    if let Some(max) = limit
                        && items.len() >= max
                    {
                        return Err(RuntimeControl::Break);
                    }
                }
                Ok(())
            }

            Stmt::If {
                cond, then_, else_, ..
            } => {
                let c = self.eval_expr(cond).await?;
                if truthy(&c) {
                    self.execute_stream_block_unified(then_, items, limit, mode)
                        .await
                } else if let Some(e) = else_ {
                    self.execute_stream_block_unified(e, items, limit, mode)
                        .await
                } else {
                    Ok(())
                }
            }

            Stmt::ForIn {
                variable,
                index_variable,
                iterable,
                body,
                ..
            } => {
                let name = match &variable.kind {
                    ExprKind::Ident(name) => name.clone(),
                    _ => {
                        return Err(RuntimeControl::Error(
                            "For-in loop variable must be an identifier".into(),
                        ));
                    }
                };
                let index_name = match index_variable {
                    Some(index_variable) => match &index_variable.kind {
                        ExprKind::Ident(name) => Some(name.clone()),
                        _ => None,
                    },
                    None => None,
                };

                let var_slot: Option<u16> = {
                    let vid = variable.id.0 as usize;
                    if vid < self.resolutions.len() {
                        if let Some(VarRef::Local(slot)) = self.resolutions[vid] {
                            Some(slot)
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                };
                let index_slot: Option<u16> = index_variable.as_ref().and_then(|index_variable| {
                    let vid = index_variable.id.0 as usize;
                    if vid < self.resolutions.len()
                        && let Some(VarRef::Local(slot)) = self.resolutions[vid]
                    {
                        Some(slot)
                    } else {
                        None
                    }
                });

                let iter_val = self.eval_expr(iterable).await?;
                let loop_items = self.materialize_for_in_items(iter_val).await?;

                for (index, item) in loop_items.into_iter().enumerate() {
                    self.check_cancelled()?;
                    if let (Some(slot), Some(frame)) = (var_slot, self.frames.last())
                        && (index_name.is_none() || index_slot.is_some())
                    {
                        self.locals_slab[frame.base + slot as usize] = item;
                        if let Some(index_slot) = index_slot {
                            self.locals_slab[frame.base + index_slot as usize] =
                                Value::number(index as f64);
                        }
                        let res = self
                            .execute_stream_block_unified(body, items, limit, mode.clone())
                            .await;
                        match res {
                            Ok(()) => {}
                            Err(RuntimeControl::Continue) => continue,
                            Err(RuntimeControl::Break) => break,
                            Err(other) => return Err(other),
                        }
                    } else {
                        self.env.begin_scope();
                        self.env.define(name.clone(), item);
                        if let Some(index_name) = &index_name {
                            self.env
                                .define(index_name.clone(), Value::number(index as f64));
                        }
                        let res = self
                            .execute_stream_block_unified(body, items, limit, mode.clone())
                            .await;
                        self.env.end_scope();
                        match res {
                            Ok(()) => {}
                            Err(RuntimeControl::Continue) => continue,
                            Err(RuntimeControl::Break) => break,
                            Err(other) => return Err(other),
                        }
                    }
                    if let Some(max) = limit
                        && items.len() >= max
                    {
                        return Err(RuntimeControl::Break);
                    }
                }
                Ok(())
            }

            _ => self.execute_stmt(stmt).await,
        }
    }
}
