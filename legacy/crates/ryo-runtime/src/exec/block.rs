use std::sync::Arc;

use ryo_compiler::ast::*;
use ryo_value::control::RuntimeControl;
use ryo_value::value::{Value, check_type};

use super::helpers::{
    format_sse_frame, is_async_discard_pattern, send_key_to_string, truthy, value_to_send,
};
use super::{Executor, PendingCookie, PendingEvent, SendValue, VarRef, WORKER_RT};

impl Executor {
    pub(super) async fn execute_block(&mut self, block: &Block) -> Result<(), RuntimeControl> {
        for stmt in &block.stmts {
            // Fast-path: inline common stmts to avoid async_recursion box per call.
            match stmt {
                Stmt::Let {
                    id,
                    name,
                    type_ann,
                    init,
                    ..
                } if self.injected_bindings.is_empty() => {
                    let val = match self.eval_simple(init) {
                        Some(v) => v,
                        None => self.eval_expr(init).await?,
                    };
                    if let Some(type_ann) = type_ann
                        && let Err(e) = check_type(&val, type_ann, name)
                    {
                        return Err(RuntimeControl::Error(e));
                    }
                    let sid = id.0 as usize;
                    if sid < self.resolutions.len()
                        && let Some(VarRef::Local(slot)) = self.resolutions[sid]
                        && let Some(frame) = self.frames.last()
                    {
                        self.locals_slab[frame.base + slot as usize] = val;
                    } else {
                        self.env.define(name.clone(), val);
                    }
                }
                _ => self.execute_stmt(stmt).await?,
            }
        }
        Ok(())
    }

    /// Used for function bodies so `fn foo() { 42 }` implicitly returns 42.
    pub(super) async fn execute_block_val(
        &mut self,
        block: &Block,
    ) -> Result<Value, RuntimeControl> {
        let stmts = &block.stmts;
        if stmts.is_empty() {
            return Ok(Value::null());
        }

        let (init, last) = (&stmts[..stmts.len() - 1], &stmts[stmts.len() - 1]);

        for s in init {
            // Fast-path: same inline as execute_block to avoid async_recursion box.
            match s {
                Stmt::Break { .. } => return Err(RuntimeControl::Break),
                Stmt::Continue { .. } => return Err(RuntimeControl::Continue),
                Stmt::Return { value, .. } => {
                    let val = match self.eval_simple(value) {
                        Some(v) => v,
                        None => self.eval_expr(value).await?,
                    };
                    return Err(RuntimeControl::Return(val));
                }
                // Fast-path: only when NOT an async(source, fn) discard call.
                Stmt::Expr { expr, .. } if !is_async_discard_pattern(expr) => {
                    if self.eval_simple(expr).is_none() {
                        self.eval_expr(expr).await?;
                    }
                }
                Stmt::Let {
                    id,
                    name,
                    type_ann,
                    init,
                    ..
                } if self.injected_bindings.is_empty() => {
                    let val = match self.eval_simple(init) {
                        Some(v) => v,
                        None => self.eval_expr(init).await?,
                    };
                    if let Some(type_ann) = type_ann
                        && let Err(e) = check_type(&val, type_ann, name)
                    {
                        return Err(RuntimeControl::Error(e));
                    }
                    let sid = id.0 as usize;
                    if sid < self.resolutions.len()
                        && let Some(VarRef::Local(slot)) = self.resolutions[sid]
                        && let Some(frame) = self.frames.last()
                    {
                        self.locals_slab[frame.base + slot as usize] = val;
                    } else {
                        self.env.define(name.clone(), val);
                    }
                }
                _ => self.execute_stmt(s).await?,
            }
        }

        match last {
            // Fast-path: implicit expression return — avoid execute_stmt box alloc.
            Stmt::Expr { expr, .. } => match self.eval_simple(expr) {
                Some(v) => Ok(v),
                None => {
                    if let Some(result) = self.try_direct_call_sync(expr) {
                        result
                    } else if let Some(v) = self.try_direct_call_map_sync(expr) {
                        Ok(v)
                    } else {
                        self.eval_expr(expr).await
                    }
                }
            },
            // Fast-path: explicit `return expr` — avoid execute_stmt box alloc.
            Stmt::Return { value, .. } => {
                let val = match self.eval_simple(value) {
                    Some(v) => v,
                    None => {
                        if let Some(result) = self.try_direct_call_sync(value) {
                            result?
                        } else if let Some(v) = self.try_direct_call_map_sync(value) {
                            v
                        } else {
                            self.eval_expr(value).await?
                        }
                    }
                };
                Err(RuntimeControl::Return(val))
            }
            other => {
                self.execute_stmt(other).await?;
                Ok(Value::null())
            }
        }
    }

    /// Synchronous fast path for Call expressions whose callee is a known
    #[async_recursion::async_recursion]
    pub(super) async fn execute_stmt(&mut self, stmt: &Stmt) -> Result<(), RuntimeControl> {
        self.check_cancelled()?;
        match stmt {
            Stmt::Let {
                id,
                name,
                type_ann,
                init,
                ..
            } => {
                let val = if let Some(injected) = self.injected_bindings.remove(name.as_str()) {
                    injected
                } else {
                    match self.eval_simple(init) {
                        Some(v) => v,
                        None => self.eval_expr(init).await?,
                    }
                };
                if let Some(type_ann) = type_ann
                    && let Err(e) = check_type(&val, type_ann, name)
                {
                    return Err(RuntimeControl::Error(e));
                }
                let sid = id.0 as usize;
                if sid < self.resolutions.len()
                    && let Some(VarRef::Local(slot)) = self.resolutions[sid]
                    && let Some(frame) = self.frames.last()
                {
                    self.locals_slab[frame.base + slot as usize] = val;
                    return Ok(());
                }
                self.env.define(name.clone(), val);
                Ok(())
            }

            Stmt::Return { value, .. } => {
                let val = match self.eval_simple(value) {
                    Some(v) => v,
                    None => self.eval_expr(value).await?,
                };
                Err(RuntimeControl::Return(val))
            }

            Stmt::Break { .. } => Err(RuntimeControl::Break),
            Stmt::Continue { .. } => Err(RuntimeControl::Continue),

            Stmt::Defer { body, .. } => {
                if let Some(frame_defers) = self.defer_stack.last_mut() {
                    frame_defers.push(body as *const Block as usize);
                }
                Ok(())
            }

            Stmt::Throw { value, .. } => {
                let val = match self.eval_simple(value) {
                    Some(v) => v,
                    None => self.eval_expr(value).await?,
                };
                Err(RuntimeControl::Throw(val))
            }

            Stmt::If {
                cond, then_, else_, ..
            } => {
                let c = match self.eval_simple(cond) {
                    Some(v) => v,
                    None => self.eval_expr(cond).await?,
                };
                if truthy(&c) {
                    self.execute_block(then_).await
                } else if let Some(e) = else_ {
                    self.execute_block(e).await
                } else {
                    Ok(())
                }
            }

            Stmt::While { cond, body, .. } => {
                loop {
                    // Drive the cycle collector from unbounded interpreter loops.
                    // A long-lived `while` (SSE generators, background jobs) runs
                    // on a thread that may never return to HTTP dispatch — the only
                    // other place collection is triggered — so without this its
                    // thread-local GEN0 grows one `Weak` per container allocation
                    // and pins the `Arc` backing blocks forever (RSS plateau).
                    // Threshold-gated: ~2ns no-op under 4096 allocs.
                    ryo_value::gc::collect_if_needed();
                    let c = match self.eval_simple(cond) {
                        Some(v) => v,
                        None => self.eval_expr(cond).await?,
                    };
                    if !truthy(&c) {
                        break;
                    }

                    // Run body in its own scope (recommended)
                    self.env.begin_scope();
                    let body_res = self.execute_block(body).await;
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

            Stmt::Expr { expr, .. } => {
                if !self.try_execute_discard_async_expr(expr).await? {
                    self.eval_expr(expr).await?;
                }
                Ok(())
            }

            Stmt::Block(b) => self.execute_block(b).await,

            Stmt::Emit { value, .. } => {
                let val = match self.eval_simple(value) {
                    Some(v) => v,
                    None => self.eval_expr(value).await?,
                };
                // In SSE mode, format and send the frame through the bounded
                // SSE channel. `.send().await` applies backpressure when the
                // client is slow (consumer-paced), preventing unbounded memory
                // growth (production-readiness item #34/#35).
                if let Some(tx) = self.sse_frame_sender.clone() {
                    let frame = format_sse_frame(&val);
                    let _ = tx.send(frame).await;
                    Ok(())
                } else {
                    Err(RuntimeControl::Emit(val))
                }
            }

            Stmt::EmitFrom { value, .. } => {
                let val = match self.eval_simple(value) {
                    Some(v) => v,
                    None => self.eval_expr(value).await?,
                };
                // emit from iterates over a list or stream and emits each item
                if let Some(items) = val.as_list() {
                    let items = items.clone();
                    if let Some(item) = items.into_iter().next() {
                        // Propagate each item as an Emit
                        return Err(RuntimeControl::Emit(item));
                        // Note: This only emits the first item. The full emit-from
                        // is handled by collect_stream_items which re-executes.
                    }
                    Ok(())
                } else if val.as_stream().is_some() {
                    // For stream sources, we collect all items and emit them
                    let items = self.collect_stream_items(&val, None).await?;
                    if let Some(item) = items.into_iter().next() {
                        return Err(RuntimeControl::Emit(item));
                    }
                    Ok(())
                } else {
                    Err(RuntimeControl::Error(
                        "emit from expects a list or stream".into(),
                    ))
                }
            }

            Stmt::Loop { body, .. } => {
                loop {
                    // Drive the cycle collector — see the `while` arm above. An
                    // unbounded `loop {}` (the common SSE/WS generator pattern) on
                    // a non-dispatch thread would otherwise leak its container
                    // backing blocks for the life of the worker thread.
                    ryo_value::gc::collect_if_needed();
                    self.env.begin_scope();
                    let body_res = self.execute_block(body).await;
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

            Stmt::ForIn {
                variable,
                index_variable,
                iterable,
                body,
                ..
            } => {
                self.execute_for_in(variable, index_variable.as_ref(), iterable, body)
                    .await
            }

            Stmt::EmitEvent {
                event_name, fields, ..
            } => {
                // Evaluate all field expressions
                let mut field_values = ryo_value::value::RyoMap::with_capacity(fields.len());
                for (name, expr) in fields {
                    let val = match self.eval_simple(expr) {
                        Some(v) => v,
                        None => self.eval_expr(expr).await?,
                    };
                    field_values.insert_new(Arc::from(name.as_str()), val);
                }
                let event_data = Value::map(field_values);

                if self.async_events {
                    // Queue for async background dispatch
                    let sv = value_to_send(&event_data);
                    let fields_vec = match sv {
                        SendValue::Map(m) => m
                            .into_iter()
                            .map(|(k, v)| (send_key_to_string(&k), v))
                            .collect(),
                        _ => Vec::new(),
                    };
                    self.pending_events.push(PendingEvent {
                        event_name: event_name.clone(),
                        fields: fields_vec,
                    });
                } else {
                    // Synchronous inline dispatch
                    self.dispatch_event(event_name, &event_data).await?;
                }
                Ok(())
            }

            Stmt::Parallel { tasks, .. } => {
                // Arc clones are cheap (atomic ref count bump).
                let funcs = self.funcs.clone();
                let resolutions = self.resolutions.clone();
                let call_resolutions = self.call_resolutions.clone();

                let maybe_handle = tokio::runtime::Handle::try_current().ok();

                // Partition tasks.
                let has_detach = tasks.iter().any(|t| t.mode == ParallelMode::Detach);
                let join_tasks: Vec<&ParallelTask> = tasks
                    .iter()
                    .filter(|t| t.mode != ParallelMode::Detach)
                    .collect();
                let n = join_tasks.len();

                // Only snapshot env/locals/frames when we actually need threads.
                // For the common n<=1-no-detach case this saves a full deep clone.
                // Wrap in Arc so N workers pay only an atomic bump, not N deep clones.
                let needs_snapshot = has_detach || n >= 2;
                let env_snapshot = if needs_snapshot {
                    Some(Arc::new(self.env.clone()))
                } else {
                    None
                };
                let locals_snapshot = if needs_snapshot {
                    Some(Arc::new(self.locals_slab.clone()))
                } else {
                    None
                };
                let frames_snapshot = if needs_snapshot {
                    Some(Arc::new(self.frames.clone()))
                } else {
                    None
                };

                // ── Detach tasks: fire-and-forget ──
                if has_detach {
                    let env_snap = env_snapshot.as_ref().unwrap();
                    let locals_snap = locals_snapshot.as_ref().unwrap();
                    let frames_snap = frames_snapshot.as_ref().unwrap();
                    for task in tasks.iter().filter(|t| t.mode == ParallelMode::Detach) {
                        let funcs = funcs.clone();
                        let res = resolutions.clone();
                        let call_res = call_resolutions.clone();
                        let env = (**env_snap).clone();
                        let locals = (**locals_snap).clone();
                        let frames = (**frames_snap).clone();
                        let expr = task.expr.clone();
                        let handle_clone = maybe_handle.clone();

                        std::thread::spawn(move || {
                            let mut child = Executor::new_fast(funcs, res, call_res);
                            child.env = env;
                            child.locals_slab = locals;
                            child.frames = frames;
                            if let Some(h) = &handle_clone {
                                let _guard = h.enter();
                                let _ = futures::executor::block_on(child.eval_expr(&expr));
                            } else {
                                WORKER_RT.with(|rt| {
                                    let _ = rt.block_on(child.eval_expr(&expr));
                                });
                            }
                        });
                    }
                }

                // Helper: assign a JoinValue result into the parent scope.
                macro_rules! assign_join_result {
                    ($val:expr, $task:expr) => {
                        if $task.mode == ParallelMode::JoinValue {
                            let name = $task.target.as_ref().unwrap();
                            let sid = $task.id.0 as usize;
                            if sid < self.resolutions.len()
                                && let Some(VarRef::Local(slot)) = self.resolutions[sid]
                                && let Some(frame) = self.frames.last()
                            {
                                self.locals_slab[frame.base + slot as usize] = $val;
                            } else {
                                self.env.define(name.clone(), $val);
                            }
                        }
                    };
                }

                if n == 0 {
                    // Nothing to join.
                } else if n == 1 {
                    // ── Single task: run inline on self (zero overhead) ──
                    let task = join_tasks[0];
                    let val = self.eval_expr(&task.expr).await?;
                    assign_join_result!(val, task);
                } else if maybe_handle.is_some() {
                    // ── Tokio: dispatch N-1 as green tasks, run Nth inline ──
                    // Executor: Send (unsafe impl) and async_recursion fns are
                    // now Send, so tokio::spawn replaces spawn_blocking entirely.
                    let env_snap = env_snapshot.unwrap();
                    let locals_snap = locals_snapshot.unwrap();
                    let frames_snap = frames_snapshot.unwrap();
                    let last_idx = n - 1;
                    let mut handles = Vec::with_capacity(last_idx);

                    for &task in &join_tasks[..last_idx] {
                        let funcs = funcs.clone();
                        let res = resolutions.clone();
                        let call_res = call_resolutions.clone();
                        let env_snap = Arc::clone(&env_snap);
                        let locals_snap = Arc::clone(&locals_snap);
                        let frames_snap = Arc::clone(&frames_snap);
                        let expr = task.expr.clone();
                        let mode = task.mode.clone();

                        let jh = tokio::spawn(async move {
                            let mut child = Executor::new_fast(funcs, res, call_res);
                            child.env = (*env_snap).clone();
                            child.locals_slab = (*locals_snap).clone();
                            child.frames = (*frames_snap).clone();
                            (mode, child.eval_expr(&expr).await)
                        });
                        handles.push(jh);
                    }

                    // Run last task inline (zero dispatch, uses self directly).
                    let last_task = join_tasks[last_idx];
                    let inline_val = self.eval_expr(&last_task.expr).await?;
                    assign_join_result!(inline_val, last_task);

                    // Collect pool results.
                    for (i, jh) in handles.into_iter().enumerate() {
                        let (mode, result) = jh.await.map_err(|e| {
                            RuntimeControl::Error(format!("Parallel task join error: {}", e))
                        })?;
                        match result {
                            Ok(val) => {
                                if mode == ParallelMode::JoinValue {
                                    let task = join_tasks[i];
                                    assign_join_result!(val, task);
                                }
                            }
                            Err(e) => return Err(e),
                        }
                    }
                } else {
                    // ── No Tokio: fall back to std::thread::scope ──
                    let env_snap = env_snapshot.unwrap();
                    let locals_snap = locals_snapshot.unwrap();
                    let frames_snap = frames_snapshot.unwrap();
                    let ok_slots: Arc<std::sync::Mutex<Vec<Option<Value>>>> =
                        Arc::new(std::sync::Mutex::new(vec![None; n]));
                    let first_error: Arc<std::sync::Mutex<Option<RuntimeControl>>> =
                        Arc::new(std::sync::Mutex::new(None));

                    std::thread::scope(|s| {
                        for (i, &task) in join_tasks.iter().enumerate() {
                            let funcs = funcs.clone();
                            let res = resolutions.clone();
                            let call_res = call_resolutions.clone();
                            let env_snap = Arc::clone(&env_snap);
                            let locals_snap = Arc::clone(&locals_snap);
                            let frames_snap = Arc::clone(&frames_snap);
                            let ok_slots = ok_slots.clone();
                            let first_error = first_error.clone();

                            s.spawn(move || {
                                WORKER_RT.with(|rt| {
                                    let mut child = Executor::new_fast(funcs, res, call_res);
                                    child.env = (*env_snap).clone();
                                    child.locals_slab = (*locals_snap).clone();
                                    child.frames = (*frames_snap).clone();

                                    match rt.block_on(child.eval_expr(&task.expr)) {
                                        Ok(val) => {
                                            if task.mode == ParallelMode::JoinValue {
                                                ok_slots.lock().unwrap()[i] = Some(val);
                                            }
                                        }
                                        Err(e) => {
                                            let mut guard = first_error.lock().unwrap();
                                            if guard.is_none() {
                                                *guard = Some(e);
                                            }
                                        }
                                    }
                                });
                            });
                        }
                    });

                    {
                        let mut guard = first_error.lock().unwrap();
                        if let Some(e) = guard.take() {
                            return Err(e);
                        }
                    }

                    let slots = Arc::try_unwrap(ok_slots).unwrap().into_inner().unwrap();
                    for (val_opt, task) in slots.into_iter().zip(join_tasks.iter()) {
                        if task.mode == ParallelMode::JoinValue {
                            let val = val_opt.unwrap();
                            assign_join_result!(val, task);
                        }
                    }
                }
                Ok(())
            }

            Stmt::SetHeaders { fields, .. } => {
                for (key, val_expr) in fields {
                    let val = self.eval_expr(val_expr).await?;
                    self.pending_response_headers
                        .push((key.clone(), val.stringify()));
                }
                Ok(())
            }

            Stmt::SetCookies { entries, .. } => {
                use ryo_compiler::ast::CookieOption;
                for entry in entries {
                    let val = self.eval_expr(&entry.value).await?;
                    let value_str = val.stringify();

                    let mut cookie = PendingCookie {
                        name: entry.name.clone(),
                        value: value_str,
                        http_only: None,
                        secure: None,
                        same_site: None,
                        max_age: None,
                        path: None,
                        domain: None,
                    };

                    for opt in &entry.options {
                        match opt {
                            CookieOption::HttpOnly(b) => cookie.http_only = Some(*b),
                            CookieOption::Secure(b) => cookie.secure = Some(*b),
                            CookieOption::SameSite(s) => cookie.same_site = Some(s.clone()),
                            CookieOption::MaxAge(expr) => {
                                let v = self.eval_expr(expr).await?;
                                cookie.max_age = v.as_number().map(|n| n as i64);
                            }
                            CookieOption::Path(s) => cookie.path = Some(s.clone()),
                            CookieOption::Domain(s) => cookie.domain = Some(s.clone()),
                        }
                    }

                    self.pending_response_cookies.push(cookie);
                }
                Ok(())
            }

            Stmt::Assert {
                span: _,
                expr,
                message,
            } => {
                let val = self.eval_expr(expr).await?;
                if !truthy(&val) {
                    let msg = if let Some(m) = message {
                        let m_val = self.eval_expr(m).await?;
                        m_val.stringify()
                    } else {
                        "assertion failed".to_string()
                    };
                    return Err(RuntimeControl::Throw(Value::str(msg)));
                }
                Ok(())
            }

            Stmt::AssertThrows {
                span: _,
                expr,
                expected_msg,
                capture,
            } => {
                let thrown_val = match self.eval_expr(expr).await {
                    Err(RuntimeControl::Throw(v)) => v,
                    Err(RuntimeControl::Error(s)) => Value::str(s),
                    Ok(_) => {
                        return Err(RuntimeControl::Throw(Value::str(
                            "assert throws: expression did not throw",
                        )));
                    }
                    Err(e) => return Err(e),
                };
                // Check expected message if provided
                if let Some(msg_expr) = expected_msg {
                    let expected = self.eval_expr(msg_expr).await?;
                    let expected_str = expected.stringify();
                    let thrown_str = thrown_val.stringify();
                    if thrown_str != expected_str {
                        return Err(RuntimeControl::Throw(Value::str(format!(
                            "assert throws: expected '{}', got '{}'",
                            expected_str, thrown_str
                        ))));
                    }
                }
                // Capture the thrown value if requested
                if let Some(name) = capture {
                    self.env.define(name.clone(), thrown_val);
                }
                Ok(())
            }

            Stmt::AssertApprox {
                span: _,
                left,
                right,
                tolerance,
            } => {
                let l = self.eval_expr(left).await?;
                let r = self.eval_expr(right).await?;
                let tol = if let Some(t) = tolerance {
                    let t_val = self.eval_expr(t).await?;
                    t_val.as_number().unwrap_or(1e-10)
                } else {
                    1e-10
                };
                let lv = l.as_number().unwrap_or(f64::NAN);
                let rv = r.as_number().unwrap_or(f64::NAN);
                if (lv - rv).abs() > tol {
                    return Err(RuntimeControl::Throw(Value::str(format!(
                        "assert_approx failed: |{} - {}| = {} > tolerance {}",
                        lv,
                        rv,
                        (lv - rv).abs(),
                        tol
                    ))));
                }
                Ok(())
            }

            Stmt::Is { cond, .. } => {
                let val = self.eval_expr(cond).await?;
                if !truthy(&val) {
                    return Err(RuntimeControl::Throw(Value::str("is assertion failed")));
                }
                Ok(())
            }
        }
    }
}
