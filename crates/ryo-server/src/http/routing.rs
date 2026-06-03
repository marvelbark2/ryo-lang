use std::sync::Arc;

use hyper::http::Method;

use ryo_builtins::telemetry::AutoSpanEntry;
use ryo_runtime::exec::{Executor, PendingCookie, PendingEvent};
use ryo_value::value::{RyoMap, Value};

use super::body::*;
use super::config::*;
use super::context::*;
use super::validation::*;
use crate::jit_support::{acquire_jit_context, release_jit_context};

use crate::routes::RouteMatch;

/// Drive a JIT route compiled for the async DB suspend/resume path. Each time
/// the native function returns `JIT_SUSPENDED` it has recorded a pending query;
/// we run that query with a real `.await` on the worker runtime (no thread held)
/// and re-enter, where the function's entry dispatch jumps to the resume point.
/// Returns the final NaN-boxed result bits plus any headers the handler set.
async fn run_jit_route_with_resume(
    fn_ptr: ryo_jit::JitFnPtr,
    mut jit_ctx: ryo_jit::JitContext,
    req_bits: Option<u64>,
) -> (u64, Vec<(String, String)>, ryo_jit::JitContext) {
    let queries = jit_ctx.compiled_queries.clone();

    // 🌟 1. Give the JIT its initial fuel before we start
    jit_ctx.loop_fuel = 10_000;

    loop {
        let raw = if let Some(bits) = req_bits {
            let args = [bits];
            unsafe { fn_ptr(&mut jit_ctx as *mut _, args.as_ptr(), 1) }
        } else {
            unsafe { fn_ptr(&mut jit_ctx as *mut _, std::ptr::null(), 0) }
        };

        // If it didn't suspend, the route is completely finished! Return the
        // context so the caller can recycle it into the per-worker pool.
        if raw != ryo_jit::JIT_SUSPENDED {
            let headers = std::mem::take(&mut jit_ctx.pending_headers);
            return (raw, headers, jit_ctx);
        }

        // 🌟 2. It suspended! Check WHY it yielded
        match jit_ctx.yield_reason {
            ryo_jit::YieldReason::CpuFuelExhausted => {
                // Reset fuel for the next batch of iterations
                jit_ctx.loop_fuel = 10_000;

                // Clear the reason so we don't get stuck
                jit_ctx.yield_reason = ryo_jit::YieldReason::None;

                // Yield control to Tokio (this is where /ping requests get served!)
                tokio::task::yield_now().await;

                // The loop continues, calling fn_ptr again which automatically
                // jumps to jit_ctx.resume_point!
            }
            ryo_jit::YieldReason::AsyncDbCall | ryo_jit::YieldReason::None => {
                // Your existing DB logic remains exactly the same
                let q = &queries[jit_ctx.pending_query_id as usize];
                let nparams = (jit_ctx.pending_nparams as usize).min(16);
                let params: Vec<Value> = (0..nparams)
                    .map(|i| {
                        let v = std::mem::ManuallyDrop::new(Value::from_bits(
                            jit_ctx.pending_params[i],
                        ));
                        (*v).clone()
                    })
                    .collect();

                let res = ryo_runtime::exec::jit_db_exec_compiled_async(
                    &q.config_kind,
                    &q.config_name,
                    q.method,
                    &q.sql,
                    &params,
                    q.registry_query_id,
                )
                .await;

                match res {
                    Ok(v) => {
                        jit_ctx.db_result = v.to_bits();
                        std::mem::forget(v);
                    }
                    Err(ctrl) => {
                        ryo_jit::runtime_calls::set_thrown_from_control(&mut jit_ctx, ctrl);
                        jit_ctx.db_result = Value::null().to_bits();
                    }
                }

                // Clear the reason before resuming
                jit_ctx.yield_reason = ryo_jit::YieldReason::None;
            }
        }
    }
}

pub async fn execute_route_fast(
    ctx: &ServerContext,
    path: &str,
    method_h: &Method,
    query: Option<String>,
    body: Value,
    req_headers: &hyper::HeaderMap,
    body_len: usize,
    route_match: Option<&RouteMatch>,
    multipart: Option<crate::multipart::MultipartResult>,
    client_disconnect: Option<ClientDisconnectFlag>,
) -> Result<
    (
        Value,
        Vec<PendingEvent>,
        Vec<String>,
        Vec<(String, String)>,
        Vec<PendingCookie>,
    ),
    String,
> {
    #[cfg(feature = "trace")]
    eprintln!(
        "[TRACE][EXEC  ] execute_route_fast: {} {}",
        method_h.as_str(),
        path
    );
    if client_disconnect
        .as_ref()
        .is_some_and(ClientDisconnectFlag::is_closed)
    {
        #[cfg(feature = "trace")]
        eprintln!(
            "[TRACE][CLOSED] {} {} → client disconnected early",
            method_h.as_str(),
            path
        );
        return Err("__CLIENT_CLOSED__".into());
    }
    let cancel_flag = client_disconnect.as_ref().map(|flag| flag.0.clone());

    if super::response::to_http_method(method_h).is_none() {
        return Err("Method not supported".into());
    }

    let Some(route_match) = route_match else {
        #[cfg(feature = "trace")]
        eprintln!(
            "[TRACE][404   ] {} {} → no route match",
            method_h.as_str(),
            path
        );
        return Err("Not Found".into());
    };
    let route = &route_match.route;
    let path_params = &route_match.params;

    if let Some(max) = route.max_body_size
        && body_len > max {
            return Err("__413__".into());
        }

    if let Some(ref mode) = route.auth_mode {
        let auth_header = req_headers
            .get(hyper::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok());
        match mode.as_str() {
            "bearer" => {
                match auth_header {
                    Some(h) if h.starts_with("Bearer ") && h.len() > 7 => { /* OK */ }
                    _ => {
                        #[cfg(feature = "trace")]
                        eprintln!(
                            "[TRACE][401   ] {} {} → bearer auth failed",
                            method_h.as_str(),
                            path
                        );
                        return Err("__401__".into());
                    }
                }
            }
            "basic" => {
                match auth_header {
                    Some(h) if h.starts_with("Basic ") && h.len() > 6 => { /* OK */ }
                    _ => {
                        #[cfg(feature = "trace")]
                        eprintln!(
                            "[TRACE][401   ] {} {} → basic auth failed",
                            method_h.as_str(),
                            path
                        );
                        return Err("__401__".into());
                    }
                }
            }
            "api_key" => {
                let has_key = req_headers.get("x-api-key").is_some()
                    || req_headers.get(hyper::header::AUTHORIZATION).is_some();
                if !has_key {
                    #[cfg(feature = "trace")]
                    eprintln!(
                        "[TRACE][401   ] {} {} → api_key auth failed",
                        method_h.as_str(),
                        path
                    );
                    return Err("__401__".into());
                }
            }
            _ => { /* unknown mode — skip check */ }
        }
    }

    let query_map = if route.uses_query {
        crate::query::parse_query(query.as_deref().unwrap_or(""))
    } else {
        std::collections::HashMap::new()
    };

    let (body, mp_files, mp_form) = if let Some(mp) = multipart {
        let mut body_map = RyoMap::with_capacity(mp.form.len() + mp.files.len());

        for (key, val) in &mp.form {
            body_map.insert(Arc::clone(key), val.clone());
        }
        for (key, uploads) in &mp.files {
            body_map.insert(Arc::clone(key), Value::list(uploads.clone()));
        }

        let files_val = crate::multipart::files_to_value(&mp.files);
        let form_val = crate::multipart::form_to_value(&mp.form);

        (Value::map(body_map), Some(files_val), Some(form_val))
    } else {
        (body, None, None)
    };

    let body = match prepare_route_body(ctx.program.as_ref(), route.as_ref(), body) {
        Ok(value) => value,
        Err(response) => return Ok((response, Vec::new(), Vec::new(), Vec::new(), Vec::new())),
    };

    if !route.middleware_chain.is_empty() {
        let mut exec = Executor::acquire_fast(
            ctx.funcs.clone(),
            ctx.resolutions.clone(),
            ctx.call_resolutions.clone(),
        );
        exec.set_cancel_flag(cancel_flag.clone());
        if let Some(ref cache) = ctx.jit_cache {
            exec.install_jit_arc(cache.clone());
        }
        exec.define_module_bindings(&ctx.program.module_bindings);
        if ctx.has_state && route.uses_state {
            if let Some(ref sv) = ctx.state_value {
                exec.inject_state_fast(ctx.state.as_ref().unwrap(), sv);
            } else {
                exec.inject_state(ctx.state.as_ref().unwrap());
            }
        }
        for (rname, rval) in ctx.resource_values.iter() {
            exec.env_set(rname, rval.clone());
        }
        exec.set_async_events(true);
        let req_val = if route.uses_req {
            build_request_value(
                method_h,
                path,
                &query_map,
                &body,
                req_headers,
                mp_files.as_ref(),
                mp_form.as_ref(),
            )
        } else {
            Value::null()
        };

        let telem_active = ctx.telemetry_service_name.is_some();

        for mw_ref in &route.middleware_chain {
            if let Some(mw_decl) = ctx
                .program
                .middleware_decls
                .iter()
                .find(|d| d.name == mw_ref.name)
            {
                exec.inject_binding("req", req_val.clone());
                exec.inject_binding("next", Value::null());
                let extra_params = mw_decl
                    .params
                    .iter()
                    .filter(|p| p.name != "req" && p.name != "next");
                for (param, arg_expr) in extra_params.zip(mw_ref.args.iter()) {
                    let arg_val = exec
                        .eval_expr(arg_expr)
                        .await
                        .map_err(runtime_control_to_string)?;
                    exec.inject_binding(&param.name, arg_val);
                }
                let mw_fn = mw_decl_to_fn_expr(mw_decl);

                let mw_start = if telem_active {
                    Some(std::time::Instant::now())
                } else {
                    None
                };

                let mw_result = exec.execute_fn(&mw_fn).await?;

                if telem_active {
                    let dur = mw_start.unwrap().elapsed().as_micros();
                    let short_circuited = !mw_result.is_null();
                    TELEMETRY_ENTRIES.with(|e| {
                        e.borrow_mut().push(AutoSpanEntry {
                            label: format!("MW: {}", mw_ref.name),
                            duration_us: dur,
                            detail: if short_circuited {
                                "short-circuit".to_string()
                            } else {
                                String::new()
                            },
                        });
                    });
                }

                if !mw_result.is_null() {
                    #[cfg(feature = "trace")]
                    eprintln!(
                        "[TRACE][MW-SC ] {} {} → middleware '{}' short-circuited",
                        method_h.as_str(),
                        path,
                        mw_ref.name
                    );
                    let pending = exec.take_pending_events();
                    let chunks = exec.take_html_chunks();
                    exec.release();
                    return Ok((mw_result, pending, chunks, Vec::new(), Vec::new()));
                }
            }
        }

        for pref in &route.providers {
            if let Some(prov_decl) = ctx
                .program
                .providers
                .iter()
                .find(|p| p.name == pref.provider)
            {
                exec.inject_binding("req", req_val.clone());
                let prov_fn = provider_decl_to_fn_expr(prov_decl);

                let prov_start = if telem_active {
                    Some(std::time::Instant::now())
                } else {
                    None
                };

                let prov_result = exec.execute_fn(&prov_fn).await.map_err(|e| e.to_string())?;

                let rejected = prov_result.as_response().is_some();

                if telem_active {
                    let dur = prov_start.unwrap().elapsed().as_micros();
                    TELEMETRY_ENTRIES.with(|e| {
                        e.borrow_mut().push(AutoSpanEntry {
                            label: format!("Provider: {}", pref.provider),
                            duration_us: dur,
                            detail: if rejected {
                                "✗ rejected".to_string()
                            } else {
                                "✓".to_string()
                            },
                        });
                    });
                }

                if rejected {
                    #[cfg(feature = "trace")]
                    eprintln!(
                        "[TRACE][PROV-X] {} {} → provider '{}' rejected",
                        method_h.as_str(),
                        path,
                        pref.provider
                    );
                    let pending = exec.take_pending_events();
                    let chunks = exec.take_html_chunks();
                    exec.release();
                    return Ok((prov_result, pending, chunks, Vec::new(), Vec::new()));
                }
                exec.inject_binding(&pref.binding, prov_result);
            }
        }

        for (k, v) in path_params {
            exec.define_path_param(k, v);
        }
        for name in &route.query_params {
            if let Some(value) = query_map.get(name) {
                exec.define_query_param(name, value);
            }
        }
        exec.define_body(body.clone());

        let req_arg: Option<Value> = if route.handler.params.len() == 1 {
            Some(req_val)
        } else {
            None
        };

        exec.enable_html_chunk_recording();
        if route.uses_headers {
            inject_request_headers_into_exec(&mut exec, req_headers, route.as_ref());
        }
        if route.uses_cookies {
            inject_request_cookies_into_exec(&mut exec, req_headers, route.as_ref());
        }

        let handler_start = if telem_active {
            Some(std::time::Instant::now())
        } else {
            None
        };

        let jit_key = (route.handler.span.start, route.handler.span.end);
        let result = if let Some(ref cache) = ctx.jit_cache {
            if let Some(&fn_ptr) = cache.route_fns.get(&jit_key) {
                #[cfg(feature = "trace")]
                eprintln!(
                    "[TRACE][JIT-RT ] {} {} (span={:?})",
                    method_h.as_str(),
                    path,
                    jit_key
                );

                let jit_ctx = acquire_jit_context(
                    &ctx.funcs,
                    &ctx.resolutions,
                    &ctx.call_resolutions,
                    path_params.iter().cloned(),
                    query_map.iter().map(|(k, v)| (k.clone(), v.clone())),
                    body.clone(),
                    ctx.state.clone(),
                    cache.has_memo_fns,
                    &cache.memo_fn_ptrs,
                    None,
                    &cache.parallel_task_groups,
                    &cache.compiled_queries,
                    &ctx.jit_cache,
                );

                let req_bits: Option<u64> = if !route.handler.params.is_empty() {
                    let req_val = req_arg.unwrap_or_else(|| {
                        build_request_value(
                            method_h,
                            path,
                            &query_map,
                            &body,
                            req_headers,
                            mp_files.as_ref(),
                            mp_form.as_ref(),
                        )
                    });
                    Some(req_val.to_bits())
                } else {
                    None
                };

                let (raw, jit_headers) = if cache.async_db_route_spans.contains(&jit_key)
                    || cache.cpu_heavy_route_spans.contains(&jit_key)
                {
                    // Async path: handles both DB awaits AND CPU loop yields.
                    // Runs on this worker thread → recycle the context.
                    let (raw, headers, jit_ctx) =
                        run_jit_route_with_resume(fn_ptr, jit_ctx, req_bits).await;
                    release_jit_context(jit_ctx);
                    (raw, headers)
                } else if ctx.blocking_route_spans.contains(&jit_key)
                    || cache.blocking_db_route_spans.contains(&jit_key)
                {
                    // Only use OS threads for true blocking FFI/C-calls now.
                    // Runs on a blocking-pool thread → do NOT pool (let it drop).
                    tokio::task::spawn_blocking(move || {
                        let _drain_gc = ryo_value::gc::DrainGcOnDrop;
                        let mut jit_ctx = jit_ctx;
                        let raw = if let Some(bits) = req_bits {
                            let args = [bits];
                            unsafe { fn_ptr(&mut jit_ctx as *mut _, args.as_ptr(), 1) }
                        } else {
                            unsafe { fn_ptr(&mut jit_ctx as *mut _, std::ptr::null(), 0) }
                        };
                        let headers = std::mem::take(&mut jit_ctx.pending_headers);
                        (raw, headers)
                    })
                    .await
                    .unwrap_or_else(|_| (Value::null().to_bits(), Vec::new()))
                } else {
                    // Fast path: pure synchronous execution → recycle the context.
                    let mut jit_ctx = jit_ctx;
                    let raw = if let Some(bits) = req_bits {
                        let args = [bits];
                        unsafe { fn_ptr(&mut jit_ctx as *mut _, args.as_ptr(), 1) }
                    } else {
                        unsafe { fn_ptr(&mut jit_ctx as *mut _, std::ptr::null(), 0) }
                    };
                    let headers = std::mem::take(&mut jit_ctx.pending_headers);
                    release_jit_context(jit_ctx);
                    (raw, headers)
                };
                let pending = exec.take_pending_events();
                let chunks = exec.take_html_chunks();
                exec.release();

                #[cfg(feature = "trace")]
                eprintln!("[TRACE][JIT-RT ] {} {} → done", method_h.as_str(), path);
                return Ok((
                    Value::from_bits(raw),
                    pending,
                    chunks,
                    jit_headers,
                    Vec::new(),
                ));
            }
            if let Some(req_arg) = req_arg {
                exec.execute_fn_with_owned_args(&route.handler, vec![req_arg])
                    .await
            } else {
                exec.execute_fn(&route.handler).await
            }
        } else if let Some(req_arg) = req_arg {
            exec.execute_fn_with_owned_args(&route.handler, vec![req_arg])
                .await
        } else {
            exec.execute_fn(&route.handler).await
        }
        .map_err(|e| e.to_string())?;

        if telem_active {
            let dur = handler_start.unwrap().elapsed().as_micros();
            TELEMETRY_ENTRIES.with(|e| {
                e.borrow_mut().push(AutoSpanEntry {
                    label: "Route Handler".to_string(),
                    duration_us: dur,
                    detail: String::new(),
                });
            });
        }

        let pending = exec.take_pending_events();
        let resp_headers = exec.take_response_headers();
        let resp_cookies = exec.take_response_cookies();
        let chunks = exec.take_html_chunks();
        exec.release();
        return Ok((result, pending, chunks, resp_headers, resp_cookies));
    }

    // JIT path: if this route was compiled, call the native fn
    if let Some(ref cache) = ctx.jit_cache {
        let key = (route.handler.span.start, route.handler.span.end);
        if let Some(&fn_ptr) = cache.route_fns.get(&key) {
            #[cfg(feature = "trace")]
            eprintln!(
                "[TRACE][JIT-RT ] {} {} (fast-path, span={:?})",
                method_h.as_str(),
                path,
                key
            );

            let jit_ctx = acquire_jit_context(
                &ctx.funcs,
                &ctx.resolutions,
                &ctx.call_resolutions,
                path_params.iter().cloned(),
                query_map.iter().map(|(k, v)| (k.clone(), v.clone())),
                body.clone(),
                ctx.state.clone(),
                cache.has_memo_fns,
                &cache.memo_fn_ptrs,
                None,
                &cache.parallel_task_groups,
                &cache.compiled_queries,
                &ctx.jit_cache,
            );

            let req_bits: Option<u64> = if !route.handler.params.is_empty() {
                let req_val = build_request_value(
                    method_h,
                    path,
                    &query_map,
                    &body,
                    req_headers,
                    mp_files.as_ref(),
                    mp_form.as_ref(),
                );
                Some(req_val.to_bits())
            } else {
                None
            };

            let (result, pending_headers) = if cache.async_db_route_spans.contains(&key) {
                // Async resume loop runs on this worker thread → recycle.
                let (raw, headers, jit_ctx) =
                    run_jit_route_with_resume(fn_ptr, jit_ctx, req_bits).await;
                release_jit_context(jit_ctx);
                (Value::from_bits(raw), headers)
            } else if ctx.blocking_route_spans.contains(&key)
                || cache.blocking_db_route_spans.contains(&key)
                || cache.cpu_heavy_route_spans.contains(&key)
            {
                // Blocking-pool thread → do NOT pool (let it drop).
                tokio::task::spawn_blocking(move || {
                    let _drain_gc = ryo_value::gc::DrainGcOnDrop;
                    let mut jit_ctx = jit_ctx;
                    let raw = if let Some(bits) = req_bits {
                        let args = [bits];
                        unsafe { fn_ptr(&mut jit_ctx as *mut _, args.as_ptr(), 1) }
                    } else {
                        unsafe { fn_ptr(&mut jit_ctx as *mut _, std::ptr::null(), 0) }
                    };
                    let headers = std::mem::take(&mut jit_ctx.pending_headers);
                    (Value::from_bits(raw), headers)
                })
                .await
                .unwrap_or_else(|_| (Value::null(), Vec::new()))
            } else {
                // Pure synchronous fast path → recycle the context.
                let mut jit_ctx = jit_ctx;
                let raw = if let Some(bits) = req_bits {
                    let args = [bits];
                    unsafe { fn_ptr(&mut jit_ctx as *mut _, args.as_ptr(), 1) }
                } else {
                    unsafe { fn_ptr(&mut jit_ctx as *mut _, std::ptr::null(), 0) }
                };
                let headers = std::mem::take(&mut jit_ctx.pending_headers);
                release_jit_context(jit_ctx);
                (Value::from_bits(raw), headers)
            };

            #[cfg(feature = "trace")]
            eprintln!(
                "[TRACE][JIT-RT ] {} {} → done (fast-path)",
                method_h.as_str(),
                path
            );
            return Ok((result, Vec::new(), Vec::new(), pending_headers, Vec::new()));
        }
    }

    let mut exec = Executor::acquire_fast(
        ctx.funcs.clone(),
        ctx.resolutions.clone(),
        ctx.call_resolutions.clone(),
    );
    exec.set_cancel_flag(cancel_flag.clone());
    if let Some(ref cache) = ctx.jit_cache {
        exec.install_jit_arc(cache.clone());
    }

    exec.define_module_bindings(&ctx.program.module_bindings);

    if ctx.has_state && route.uses_state {
        if let Some(ref sv) = ctx.state_value {
            exec.inject_state_fast(ctx.state.as_ref().unwrap(), sv);
        } else {
            exec.inject_state(ctx.state.as_ref().unwrap());
        }
    }
    for (rname, rval) in ctx.resource_values.iter() {
        exec.env_set(rname, rval.clone());
    }
    exec.define_body(body.clone());

    exec.set_async_events(true);
    exec.enable_html_chunk_recording();
    if route.uses_headers {
        inject_request_headers_into_exec(&mut exec, req_headers, route.as_ref());
    }
    if route.uses_cookies {
        inject_request_cookies_into_exec(&mut exec, req_headers, route.as_ref());
    }

    for (k, v) in path_params {
        exec.define_path_param(k, v);
    }
    for name in &route.query_params {
        if let Some(value) = query_map.get(name) {
            exec.define_query_param(name, value);
        }
    }

    let telem_active_fb = ctx.telemetry_service_name.is_some();

    let handler_start_fb = if telem_active_fb {
        Some(std::time::Instant::now())
    } else {
        None
    };

    #[cfg(feature = "trace")]
    eprintln!(
        "[TRACE][INTERP ] {} {} → interpreter fast-path",
        method_h.as_str(),
        path
    );

    let result = if route.handler.params.len() == 1 {
        let req_val = build_request_value(
            method_h,
            path,
            &query_map,
            &body,
            req_headers,
            mp_files.as_ref(),
            mp_form.as_ref(),
        );
        exec.execute_fn_with_owned_args(&route.handler, vec![req_val])
            .await
    } else {
        exec.execute_fn(&route.handler).await
    }
    .map_err(|e| e.to_string())?;

    if telem_active_fb {
        let dur = handler_start_fb.unwrap().elapsed().as_micros();
        TELEMETRY_ENTRIES.with(|e| {
            e.borrow_mut().push(AutoSpanEntry {
                label: "Route Handler".to_string(),
                duration_us: dur,
                detail: String::new(),
            });
        });
    }

    let pending = exec.take_pending_events();
    let resp_headers = exec.take_response_headers();
    let resp_cookies = exec.take_response_cookies();
    let chunks = exec.take_html_chunks();
    exec.release();

    Ok((result, pending, chunks, resp_headers, resp_cookies))
}

pub fn inject_request_headers_into_exec(
    exec: &mut Executor,
    req_headers: &hyper::HeaderMap,
    route: &ryo_compiler::ast::RouteDecl,
) {
    if route.headers_type.is_none() {
        return;
    }
    let mut map = RyoMap::with_capacity(req_headers.len());
    for (name, value) in req_headers.iter() {
        if let Ok(s) = value.to_str() {
            let name_str = name.as_str();
            let name_bytes = name_str.as_bytes();
            let key: Arc<str> = if name_bytes.len() <= 64 {
                let mut key_buf = [0u8; 64];
                for (i, &b) in name_bytes.iter().enumerate() {
                    key_buf[i] = if b == b'-' { b'_' } else { b };
                }
                // SAFETY: replacing '-' with '_' preserves ASCII/UTF-8 (both 1-byte)
                Arc::from(unsafe { std::str::from_utf8_unchecked(&key_buf[..name_bytes.len()]) })
            } else {
                Arc::from(name_str.replace('-', "_").as_str())
            };
            map.insert(key, Value::str(s));
        }
    }
    exec.define_headers(Value::map(map));
}

pub fn inject_request_cookies_into_exec(
    exec: &mut Executor,
    req_headers: &hyper::HeaderMap,
    route: &ryo_compiler::ast::RouteDecl,
) {
    if route.cookies_type.is_none() {
        return;
    }
    let mut map = RyoMap::with_capacity(8);
    for cookie_header in req_headers.get_all(hyper::header::COOKIE) {
        if let Ok(s) = cookie_header.to_str() {
            for pair in s.split(';') {
                let pair = pair.trim();
                if let Some((name, val)) = pair.split_once('=') {
                    map.insert(
                        std::sync::Arc::<str>::from(name.trim()),
                        Value::str(val.trim()),
                    );
                }
            }
        }
    }
    exec.define_cookies(Value::map(map));
}

pub fn build_set_cookie_header(cookie: &PendingCookie, defaults: &ServerCookieDefaults) -> String {
    let mut s = format!("{}={}", cookie.name, cookie.value);
    if let Some(ref path) = cookie.path.as_ref().or(defaults.path.as_ref()) {
        s.push_str(&format!("; Path={}", path));
    }
    if let Some(ref domain) = cookie.domain {
        s.push_str(&format!("; Domain={}", domain));
    }
    if let Some(max_age) = cookie.max_age {
        s.push_str(&format!("; Max-Age={}", max_age));
    }
    if cookie.http_only.unwrap_or(defaults.http_only) {
        s.push_str("; HttpOnly");
    }
    if cookie.secure.unwrap_or(defaults.secure) {
        s.push_str("; Secure");
    }
    match cookie.same_site.as_ref() {
        Some(same_site) => s.push_str(&format!("; SameSite={}", same_site)),
        None => s.push_str(&format!("; SameSite={}", defaults.same_site)),
    }
    s
}

pub fn build_request_value(
    method_h: &Method,
    path: &str,
    query_map: &std::collections::HashMap<String, String>,
    body: &Value,
    req_headers: &hyper::HeaderMap,
    mp_files: Option<&Value>,
    mp_form: Option<&Value>,
) -> Value {
    let extra = mp_files.is_some() as usize + mp_form.is_some() as usize;
    let mut req = RyoMap::with_capacity(5 + extra);
    req.insert_new(Arc::<str>::from("method"), Value::str(method_h.as_str()));
    req.insert_new(Arc::<str>::from("path"), Value::str(path));

    let mut qmap = RyoMap::with_capacity(query_map.len());
    for (k, v) in query_map {
        qmap.insert_new(Arc::<str>::from(k.as_str()), Value::str(v.as_str()));
    }
    req.insert_new(Arc::<str>::from("query"), Value::map(qmap));
    req.insert_new(Arc::<str>::from("body"), body.clone());

    let mut hmap = RyoMap::with_capacity(req_headers.len());
    for (name, value) in req_headers.iter() {
        if let Ok(s) = value.to_str() {
            let name_str = name.as_str();
            let name_bytes = name_str.as_bytes();
            let key: Arc<str> = if name_bytes.len() <= 64 {
                let mut key_buf = [0u8; 64];
                for (i, &b) in name_bytes.iter().enumerate() {
                    key_buf[i] = if b == b'-' { b'_' } else { b };
                }
                // SAFETY: replacing '-' with '_' preserves ASCII/UTF-8 (both 1-byte)
                Arc::from(unsafe { std::str::from_utf8_unchecked(&key_buf[..name_bytes.len()]) })
            } else {
                Arc::from(name_str.replace('-', "_").as_str())
            };
            hmap.insert(key, Value::str(s));
        }
    }
    req.insert_new(Arc::<str>::from("headers"), Value::map(hmap));

    if let Some(files) = mp_files {
        req.insert_new(Arc::<str>::from("files"), files.clone());
    }
    if let Some(form) = mp_form {
        req.insert_new(Arc::<str>::from("form"), form.clone());
    }

    Value::map(req)
}
