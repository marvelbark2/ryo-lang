use std::sync::Arc;

use hyper::http::Method;

use ryo_builtins::telemetry::AutoSpanEntry;
use ryo_runtime::exec::{Executor, PendingCookie, PendingEvent};
use ryo_value::value::Value;

use super::body::*;
use super::config::*;
use super::context::*;
use super::validation::*;

use crate::routes::RouteMatch;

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
    if client_disconnect
        .as_ref()
        .is_some_and(ClientDisconnectFlag::is_closed)
    {
        return Err("__CLIENT_CLOSED__".into());
    }
    let cancel_flag = client_disconnect.as_ref().map(|flag| flag.0.clone());
    let json_trace_active = should_trace_json_path(&path);
    if json_trace_active {
        trace_json_stage("execute_route_fast.enter", method_h.as_str(), &path, "");
    }

    if super::response::to_http_method(&method_h).is_none() {
        return Err("Method not supported".into());
    }

    let Some(route_match) = route_match else {
        return Err("Not Found".into());
    };
    let route = &route_match.route;
    let path_params = &route_match.params;

    if json_trace_active {
        let detail = format!(
            "matched_route={} uses_state={} prebuilt={} sse={}",
            route.path, route.uses_state, route.prebuilt, route.sse
        );
        trace_json_stage(
            "execute_route_fast.route.matched",
            method_h.as_str(),
            &path,
            &detail,
        );
    }

    if let Some(max) = route.max_body_size {
        if body_len > max {
            return Err("__413__".into());
        }
    }

    if let Some(ref mode) = route.auth_mode {
        let auth_header = req_headers
            .get(hyper::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok());
        match mode.as_str() {
            "bearer" => {
                match auth_header {
                    Some(h) if h.starts_with("Bearer ") && h.len() > 7 => { /* OK */ }
                    _ => return Err("__401__".into()),
                }
            }
            "basic" => {
                match auth_header {
                    Some(h) if h.starts_with("Basic ") && h.len() > 6 => { /* OK */ }
                    _ => return Err("__401__".into()),
                }
            }
            "api_key" => {
                let has_key = req_headers.get("x-api-key").is_some()
                    || req_headers.get(hyper::header::AUTHORIZATION).is_some();
                if !has_key {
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
    if json_trace_active {
        let detail = format!(
            "query_params={} path_params={}",
            query_map.len(),
            path_params.len()
        );
        trace_json_stage(
            "execute_route_fast.query.parsed",
            method_h.as_str(),
            &path,
            &detail,
        );
    }

    let (body, mp_files, mp_form) = if let Some(mp) = multipart {
        let mut body_map = std::collections::HashMap::new();

        for (key, val) in &mp.form {
            body_map.insert(key.clone(), val.clone());
        }
        for (key, uploads) in &mp.files {
            body_map.insert(key.clone(), Value::list(uploads.clone()));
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
            exec.install_jit(cache);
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
                &method_h,
                &path,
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
                if json_trace_active {
                    trace_json_stage(
                        "execute_route_fast.route.jit.hit",
                        method_h.as_str(),
                        &path,
                        "dispatching native route fn",
                    );
                }

                let jit_ctx = ryo_runtime::jit::JitContext {
                    funcs: ctx.funcs.clone(),
                    resolutions: ctx.resolutions.clone(),
                    call_resolutions: ctx.call_resolutions.clone(),
                    globals: std::collections::HashMap::new(),
                    path_params: path_params.iter().cloned().collect(),
                    query_params: query_map.clone(),
                    body: body.clone(),
                    state: ctx.state.clone(),
                    pending_headers: Vec::new(),
                    pending_cookies: Vec::new(),
                    thrown: 0,
                    memo_cache: if cache.has_memo_fns {
                        vec![std::collections::HashMap::new(); ctx.funcs.funcs.len()]
                    } else {
                        Vec::new()
                    },
                    memo_fn_ptrs: cache.memo_fn_ptrs.clone(),
                    ws_actions: Vec::new(),
                    room_size_fn: None,
                    blocking_fns: std::sync::Arc::new(ctx.funcs.blocking.clone()),
                };

                let req_bits: Option<u64> = if !route.handler.params.is_empty() {
                    let req_val = req_arg.unwrap_or_else(|| {
                        build_request_value(
                            &method_h,
                            &path,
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

                let (raw, jit_headers) = if ctx.blocking_route_spans.contains(&jit_key) {
                    tokio::task::spawn_blocking(move || {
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
                    let mut jit_ctx = jit_ctx;
                    let raw = if let Some(bits) = req_bits {
                        let args = [bits];
                        unsafe { fn_ptr(&mut jit_ctx as *mut _, args.as_ptr(), 1) }
                    } else {
                        unsafe { fn_ptr(&mut jit_ctx as *mut _, std::ptr::null(), 0) }
                    };
                    (raw, std::mem::take(&mut jit_ctx.pending_headers))
                };

                let pending = exec.take_pending_events();
                let chunks = exec.take_html_chunks();
                exec.release();
                if json_trace_active {
                    trace_json_stage(
                        "execute_route_fast.route.jit.return",
                        method_h.as_str(),
                        &path,
                        "route value returned from JIT",
                    );
                }
                return Ok((
                    Value::from_bits(raw),
                    pending,
                    chunks,
                    jit_headers,
                    Vec::new(),
                ));
            }
            if let Some(req_arg) = req_arg {
                exec.execute_fn_with_args(&route.handler, &[req_arg]).await
            } else {
                exec.execute_fn(&route.handler).await
            }
        } else if let Some(req_arg) = req_arg {
            exec.execute_fn_with_args(&route.handler, &[req_arg]).await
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
            if json_trace_active {
                trace_json_stage(
                    "execute_route_fast.jit.fastpath.hit",
                    method_h.as_str(),
                    &path,
                    "dispatching JIT fast path",
                );
            }

            let jit_ctx = ryo_runtime::jit::JitContext {
                funcs: ctx.funcs.clone(),
                resolutions: ctx.resolutions.clone(),
                call_resolutions: ctx.call_resolutions.clone(),
                globals: std::collections::HashMap::new(),
                path_params: path_params.iter().cloned().collect(),
                query_params: query_map.clone(),
                body: body.clone(),
                state: ctx.state.clone(),
                pending_headers: Vec::new(),
                pending_cookies: Vec::new(),
                thrown: 0,
                memo_cache: if cache.has_memo_fns {
                    vec![std::collections::HashMap::new(); ctx.funcs.funcs.len()]
                } else {
                    Vec::new()
                },
                memo_fn_ptrs: cache.memo_fn_ptrs.clone(),
                ws_actions: Vec::new(),
                room_size_fn: None,
                blocking_fns: std::sync::Arc::new(ctx.funcs.blocking.clone()),
            };

            let req_bits: Option<u64> = if !route.handler.params.is_empty() {
                let req_val = build_request_value(
                    &method_h,
                    &path,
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

            let (result, pending_headers) = if ctx.blocking_route_spans.contains(&key) {
                tokio::task::spawn_blocking(move || {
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
                let mut jit_ctx = jit_ctx;
                let raw = if let Some(bits) = req_bits {
                    let args = [bits];
                    unsafe { fn_ptr(&mut jit_ctx as *mut _, args.as_ptr(), 1) }
                } else {
                    unsafe { fn_ptr(&mut jit_ctx as *mut _, std::ptr::null(), 0) }
                };
                (
                    Value::from_bits(raw),
                    std::mem::take(&mut jit_ctx.pending_headers),
                )
            };

            if json_trace_active {
                trace_json_stage(
                    "execute_route_fast.jit.fastpath.return",
                    method_h.as_str(),
                    &path,
                    "route value returned from JIT fast path",
                );
            }
            return Ok((result, Vec::new(), Vec::new(), pending_headers, Vec::new()));
        }
    }

    // Executor fallback
    if json_trace_active {
        trace_json_stage(
            "execute_route_fast.executor.fallback",
            method_h.as_str(),
            &path,
            "running executor path",
        );
    }
    let mut exec = Executor::acquire_fast(
        ctx.funcs.clone(),
        ctx.resolutions.clone(),
        ctx.call_resolutions.clone(),
    );
    exec.set_cancel_flag(cancel_flag.clone());
    if let Some(ref cache) = ctx.jit_cache {
        exec.install_jit(cache);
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

    let result = if route.handler.params.len() == 1 {
        let req_val = build_request_value(
            &method_h,
            &path,
            &query_map,
            &body,
            req_headers,
            mp_files.as_ref(),
            mp_form.as_ref(),
        );
        exec.execute_fn_with_args(&route.handler, &[req_val]).await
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
    if json_trace_active {
        trace_json_stage(
            "execute_route_fast.executor.return",
            method_h.as_str(),
            &path,
            "route value returned from executor",
        );
    }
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
    let mut map = std::collections::HashMap::new();
    for (name, value) in req_headers.iter() {
        if let Ok(s) = value.to_str() {
            let key = name.as_str().replace('-', "_");
            map.insert(std::sync::Arc::<str>::from(key.as_str()), Value::str(s));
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
    let mut map = std::collections::HashMap::new();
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
    let mut req = std::collections::HashMap::new();
    req.insert(Arc::<str>::from("method"), Value::str(method_h.as_str()));
    req.insert(Arc::<str>::from("path"), Value::str(path));

    let mut qmap = std::collections::HashMap::new();
    for (k, v) in query_map {
        qmap.insert(Arc::<str>::from(k.as_str()), Value::str(v.as_str()));
    }
    req.insert(Arc::<str>::from("query"), Value::map(qmap));
    req.insert(Arc::<str>::from("body"), body.clone());

    let mut hmap = std::collections::HashMap::new();
    for (name, value) in req_headers.iter() {
        if let Ok(s) = value.to_str() {
            let key = name.as_str().replace('-', "_");
            hmap.insert(Arc::<str>::from(key.as_str()), Value::str(s));
        }
    }
    req.insert(Arc::<str>::from("headers"), Value::map(hmap));

    if let Some(files) = mp_files {
        req.insert(Arc::<str>::from("files"), files.clone());
    }
    if let Some(form) = mp_form {
        req.insert(Arc::<str>::from("form"), form.clone());
    }

    Value::map(req)
}
