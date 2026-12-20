use std::collections::HashMap;
use std::sync::Arc;

use ryo_builtins::call_builtin;
use ryo_core::runtime::WsAction;
use ryo_value::control::RuntimeControl;
use ryo_value::protocol::{
    CacheDriver, ConfigKind, DatabaseDriver, DatabaseMethod, MailMethod, MetricKind, QueueDriver,
    StorageDriver, TelemetryLogLevel, TelemetryTraceMethod, WsSocketMethod,
};
use ryo_value::value::{RcStr, ResourceDef, ResourceKind, Value};

use super::Executor;
use super::helpers::{dispatch_duration_method, dispatch_duration_ns_method, map_key_to_string};
use super::types::CachedDbPlan;

impl Executor {
    #[async_recursion::async_recursion]
    pub async fn dispatch_method_call(
        &mut self,
        receiver: &Value,
        method_name: &str,
        args: &[Value],
    ) -> Result<Value, RuntimeControl> {
        // Module member call: math.sqrt(16) → look up fn index and call it
        if let Some(module) = receiver.as_module() {
            if let Some(&fn_idx) = module.members.get(method_name) {
                return self.execute_user_fn(fn_idx, args).await;
            }
            return Err(RuntimeControl::Error(format!(
                "'{}' not found in module '{}'",
                method_name, module.name
            )));
        }

        // Duration instance methods
        if let Some(nanos) = receiver.as_duration_nanos() {
            return dispatch_duration_method(nanos, method_name, args);
        }

        // Duration namespace (static constructors): duration.from_seconds(5) etc.
        if let Some(res) = receiver.as_resource()
            && res.kind == ResourceKind::DurationNs {
                return dispatch_duration_ns_method(method_name, args);
            }

        // Store method dispatch: state.counter.increment()
        if let Some(store) = receiver.as_store() {
            return self.dispatch_store_method(store, method_name, args).await;
        }

        // Struct method dispatch
        if let Some(inst) = receiver.as_struct_instance()
            && let Some(fn_idx) = self.funcs.get_method(&inst.type_name, method_name)
        {
            let mut all_args = vec![receiver.clone()];
            all_args.extend_from_slice(args);
            return self.execute_user_fn_owned(fn_idx, all_args).await;
        }

        // ORM instance method auto-injection: save(), delete(), reload()
        // Triggered when the struct has a `model {}` block but no user-defined method.
        if let Some(inst) = receiver.as_struct_instance()
            && ryo_db::orm::get_model(&inst.type_name).is_some()
        {
            let builtin_name = match method_name {
                "save" => Some("__orm_save"),
                "delete" => Some("__orm_delete"),
                "reload" => Some("__orm_reload"),
                _ => None,
            };
            if let Some(bname) = builtin_name {
                let model_name_val = Value::str(&inst.type_name);
                let mut full_args = vec![model_name_val, receiver.clone()];
                full_args.extend_from_slice(args);
                return call_builtin(bname, &full_args)
                    .await
                    .ok_or_else(|| RuntimeControl::Error(format!("ORM: {bname} returned None")))?
                    .map_err(RuntimeControl::Error);
            }
        }

        // Resource method dispatch: look up methods by resource type_name
        if let Some(res) = receiver.as_resource()
            && let Some(fn_idx) = self.funcs.get_method(res.kind.as_str(), method_name)
        {
            let mut all_args = vec![receiver.clone()];
            all_args.extend_from_slice(args);
            return self.execute_user_fn_owned(fn_idx, all_args).await;
        }

        // ORM class-level method dispatch: User.find(id), User.all(), User.query(), ...
        if let Some(res) = receiver.as_resource()
            && res.kind == ResourceKind::OrmModel
        {
            let model_name = {
                let fields = res.fields.lock().unwrap();
                fields.get("name").cloned().unwrap_or_else(Value::null)
            };
            let builtin_name = match method_name {
                "find" => "__orm_find",
                "all" => "__orm_all",
                "exists" => "__orm_exists_pk",
                "delete" => "__orm_delete_pk",
                "query" => "__orm_query",
                "saveMany" | "save_many" => "__orm_save_many",
                other => {
                    return Err(RuntimeControl::Error(format!(
                        "ORM model has no class method '{other}'"
                    )));
                }
            };
            let mut full_args = vec![model_name];
            full_args.extend_from_slice(args);
            return call_builtin(builtin_name, &full_args)
                .await
                .ok_or_else(|| RuntimeControl::Error(format!("ORM: {builtin_name} returned None")))?
                .map_err(RuntimeControl::Error);
        }

        // HTTP client method dispatch: StripeAPI.getCustomer({ ... }), StripeAPI.get("/path", { ... })
        if let Some(res) = receiver.as_resource()
            && res.kind == ResourceKind::HttpClient
        {
            let client_name = {
                let fields = res.fields.lock().unwrap();
                fields
                    .get("name")
                    .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                    .unwrap_or_default()
            };
            let meta = ryo_http_client::get_client(&client_name).ok_or_else(|| {
                RuntimeControl::Error(format!("HttpClient: '{}' not registered", client_name))
            })?;

            let result = match method_name {
                // Dynamic verb methods: .get(), .post(), .put(), .patch(), .delete()
                "get" | "post" | "put" | "patch" | "delete" | "head" | "options" => {
                    ryo_http_client::call_dynamic_verb(&meta, method_name, args).await
                }
                // Raw fetch fallback: .fetch("/path", { method: "PURGE" })
                "fetch" => ryo_http_client::call_fetch(&meta, args).await,
                // Named endpoint: .getCustomer({ params: { id: "123" } })
                _ => ryo_http_client::call_endpoint(&meta, method_name, args).await,
            };
            return result.map_err(RuntimeControl::Error);
        }

        // QueryBuilder method dispatch: qb.where_(...).limit(10).fetch()
        if let Some(res) = receiver.as_resource()
            && res.kind == ResourceKind::QueryBuilder
        {
            let builtin_name = match method_name {
                "where_" | "where" | "filter" => "__orm_qb_where",
                "order_by" | "order" => "__orm_qb_order",
                "limit" => "__orm_qb_limit",
                "offset" => "__orm_qb_offset",
                "with_" | "with" => "__orm_qb_with",
                "ttl" => "__orm_qb_ttl",
                "fetch" | "all" => "__orm_qb_fetch",
                "cursor" => "__orm_qb_cursor",
                "first" => "__orm_qb_first",
                "count" => "__orm_qb_count",
                "exists" => "__orm_qb_exists",
                "update" => "__orm_qb_update",
                "delete" => "__orm_qb_delete",
                other => {
                    return Err(RuntimeControl::Error(format!(
                        "QueryBuilder has no method '{other}'"
                    )));
                }
            };
            let mut full_args = vec![receiver.clone()];
            full_args.extend_from_slice(args);
            return call_builtin(builtin_name, &full_args)
                .await
                .ok_or_else(|| RuntimeControl::Error(format!("ORM: {builtin_name} returned None")))?
                .map_err(RuntimeControl::Error);
        }

        // WebSocket socket method dispatch: socket.send(), socket.close(), etc.
        // Detect by checking if the map has an "id" key (injected ws socket objects).
        if let Some(map) = receiver.as_map()
            && map.contains_key(&Arc::<str>::from("id"))
        {
            // room_size returns a value directly (not a fire-and-forget action)
            if matches!(
                WsSocketMethod::parse(method_name),
                Some(WsSocketMethod::RoomSize)
            ) {
                let room = args.first().map(|v| v.stringify()).unwrap_or_default();
                let count = self.room_size_fn.as_ref().map(|f| f(&room)).unwrap_or(0);
                return Ok(Value::number(count as f64));
            }
            if let Some(action) = self.dispatch_ws_socket_method(method_name, args)? {
                self.ws_actions.push(action);
                return Ok(Value::null());
            }
        }

        // ── Telemetry namespace dispatch ──────────────────────────
        // trace.set_attribute(key, val), metric.counter("name"), log.info("msg", data)
        if let Some(res) = receiver.as_resource() {
            match res.kind {
                // trace.set_attribute(key, val) / trace.add_event(name, data) / trace.set_status(status)
                ResourceKind::TelemetryNsTrace => {
                    let method = TelemetryTraceMethod::parse(method_name).ok_or_else(|| {
                        RuntimeControl::Error(format!(
                            "trace namespace has no method '{method_name}'. \
                             Use: {}",
                            TelemetryTraceMethod::supported_list()
                        ))
                    })?;
                    let builtin_name = method.as_builtin();
                    return call_builtin(builtin_name, args)
                        .await
                        .ok_or_else(|| {
                            RuntimeControl::Error(format!("{builtin_name} returned None"))
                        })?
                        .map_err(RuntimeControl::Error);
                }

                // metric.counter("name") / metric.histogram("name") / metric.gauge("name")
                // Returns a MetricHandle resource so .inc() / .record() / .set() can be chained
                ResourceKind::TelemetryNsMetric => {
                    let metric_name = args
                        .first()
                        .and_then(|v| v.as_str_val())
                        .map(|s| s.to_string())
                        .unwrap_or_default();
                    let kind = MetricKind::parse(method_name).ok_or_else(|| {
                        RuntimeControl::Error(format!(
                            "metric namespace has no method '{method_name}'. \
                             Use: {}",
                            MetricKind::supported_list()
                        ))
                    })?;
                    let handle_kind = match kind {
                        MetricKind::Counter => ResourceKind::MetricCounter,
                        MetricKind::Histogram => ResourceKind::MetricHistogram,
                        MetricKind::Gauge => ResourceKind::MetricGauge,
                    };
                    let mut fields = HashMap::new();
                    fields.insert(Arc::from("name"), Value::str(&metric_name));
                    return Ok(Value::resource(ryo_value::value::ResourceDef {
                        kind: handle_kind,
                        fields: ryo_value::value::GcCell::new(fields),
                        handle: Arc::new(std::sync::Mutex::new(None)),
                    }));
                }

                // log.info(msg, data) / log.warn(...) / log.error(...) / log.debug(...)
                ResourceKind::TelemetryNsLog => {
                    let log_level = TelemetryLogLevel::parse(method_name).ok_or_else(|| {
                        RuntimeControl::Error(format!(
                            "log namespace has no method '{method_name}'. \
                             Use: {}",
                            TelemetryLogLevel::supported_list()
                        ))
                    })?;
                    let mut log_args = vec![Value::str(log_level.as_str())];
                    log_args.extend_from_slice(args);
                    return call_builtin("__telemetry_log", &log_args)
                        .await
                        .ok_or_else(|| {
                            RuntimeControl::Error("__telemetry_log returned None".to_string())
                        })?
                        .map_err(RuntimeControl::Error);
                }

                // MetricCounter.inc() / MetricCounter.inc(amount) / MetricCounter.inc({labels})
                ResourceKind::MetricCounter => {
                    let metric_name = {
                        let fields = res.fields.lock().unwrap();
                        fields
                            .get("name")
                            .and_then(|v| v.as_str_val())
                            .map(|s| s.to_string())
                            .unwrap_or_default()
                    };
                    match method_name {
                        "inc" => {
                            // .inc() → amount=1, no labels
                            // .inc(amount) → amount=N, no labels
                            // .inc({labels}) → amount=1, with labels
                            let mut builtin_args = vec![Value::str(&metric_name)];
                            if let Some(first) = args.first() {
                                if first.as_map().is_some() {
                                    // .inc({labels}) → name, 1, labels
                                    builtin_args.push(Value::number(1.0));
                                    builtin_args.push(first.clone());
                                } else {
                                    builtin_args.extend_from_slice(args);
                                }
                            }
                            return call_builtin("__telemetry_counter_inc", &builtin_args)
                                .await
                                .ok_or_else(|| {
                                    RuntimeControl::Error(
                                        "__telemetry_counter_inc returned None".to_string(),
                                    )
                                })?
                                .map_err(RuntimeControl::Error);
                        }
                        other => {
                            return Err(RuntimeControl::Error(format!(
                                "counter has no method '{other}'"
                            )));
                        }
                    }
                }

                // MetricHistogram.record(value)
                ResourceKind::MetricHistogram => {
                    let metric_name = {
                        let fields = res.fields.lock().unwrap();
                        fields
                            .get("name")
                            .and_then(|v| v.as_str_val())
                            .map(|s| s.to_string())
                            .unwrap_or_default()
                    };
                    match method_name {
                        "record" => {
                            let mut builtin_args = vec![Value::str(&metric_name)];
                            builtin_args.extend_from_slice(args);
                            return call_builtin("__telemetry_histogram_record", &builtin_args)
                                .await
                                .ok_or_else(|| {
                                    RuntimeControl::Error(
                                        "__telemetry_histogram_record returned None".to_string(),
                                    )
                                })?
                                .map_err(RuntimeControl::Error);
                        }
                        other => {
                            return Err(RuntimeControl::Error(format!(
                                "histogram has no method '{other}'"
                            )));
                        }
                    }
                }

                // MetricGauge.set(value)
                ResourceKind::MetricGauge => {
                    let metric_name = {
                        let fields = res.fields.lock().unwrap();
                        fields
                            .get("name")
                            .and_then(|v| v.as_str_val())
                            .map(|s| s.to_string())
                            .unwrap_or_default()
                    };
                    match method_name {
                        "set" => {
                            let mut builtin_args = vec![Value::str(&metric_name)];
                            builtin_args.extend_from_slice(args);
                            return call_builtin("__telemetry_gauge_set", &builtin_args)
                                .await
                                .ok_or_else(|| {
                                    RuntimeControl::Error(
                                        "__telemetry_gauge_set returned None".to_string(),
                                    )
                                })?
                                .map_err(RuntimeControl::Error);
                        }
                        other => {
                            return Err(RuntimeControl::Error(format!(
                                "gauge has no method '{other}'"
                            )));
                        }
                    }
                }

                // sh.exec("cmd arg1 arg2") — run command, return ShellResult
                ResourceKind::ShNs => match method_name {
                    "exec" => {
                        use ryo_value::value::ShellResultData;
                        let cmd_str = args
                            .first()
                            .and_then(|v| v.as_str_val())
                            .map(|s| s.to_string())
                            .unwrap_or_default();
                        let words: Vec<&str> = cmd_str.split_whitespace().collect();
                        if words.is_empty() {
                            return Ok(Value::shell_result(ShellResultData {
                                ok: true,
                                code: 0,
                                stdout: String::new(),
                                stderr: String::new(),
                            }));
                        }
                        let output = tokio::process::Command::new(words[0])
                            .args(&words[1..])
                            .output()
                            .await
                            .map_err(|e| RuntimeControl::Error(format!("sh.exec: {e}")))?;
                        let code = output.status.code().unwrap_or(-1) as i64;
                        return Ok(Value::shell_result(ShellResultData {
                            ok: output.status.success(),
                            code,
                            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
                        }));
                    }
                    other => {
                        return Err(RuntimeControl::Error(format!(
                            "sh namespace has no method '{other}'"
                        )));
                    }
                },

                // ── mail namespace: mail.send(msg) / mail.enqueue(msg) ──────
                // `mail` resolves to a MailNs resource; method calls are lowered here.
                ResourceKind::MailNs => {
                    let config_name = "default".to_string();
                    let method = MailMethod::parse(method_name).ok_or_else(|| {
                        RuntimeControl::Error(format!(
                            "mail namespace has no method '{method_name}'. \
                             Use: {}",
                            MailMethod::supported_list()
                        ))
                    })?;
                    let builtin = match method {
                        MailMethod::Send => "__mail_send",
                        MailMethod::Enqueue => "__mail_enqueue",
                        MailMethod::ClearSent => "__mail_clear_sent",
                    };
                    let full_args = if method == MailMethod::ClearSent {
                        vec![]
                    } else {
                        let mut a = vec![Value::str(&config_name)];
                        a.extend_from_slice(args);
                        a
                    };
                    return call_builtin(builtin, &full_args)
                        .await
                        .ok_or_else(|| RuntimeControl::Error(format!("{builtin} returned None")))?
                        .map_err(RuntimeControl::Error);
                }

                // ── MailClient: mail.<name>.send(msg) / mail.<name>.enqueue(msg) ──
                ResourceKind::MailClient => {
                    let config_name = {
                        let fields = res.fields.lock().unwrap();
                        fields
                            .get("config_name")
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                            .unwrap_or_else(|| "default".to_string())
                    };
                    let method = MailMethod::parse(method_name).ok_or_else(|| {
                        RuntimeControl::Error(format!(
                            "mail client '{}' has no method '{method_name}'. \
                             Use: {}",
                            config_name,
                            MailMethod::supported_list()
                        ))
                    })?;
                    let builtin = match method {
                        MailMethod::Send => "__mail_send",
                        MailMethod::Enqueue => "__mail_enqueue",
                        MailMethod::ClearSent => "__mail_clear_sent",
                    };
                    let full_args = if method == MailMethod::ClearSent {
                        vec![]
                    } else {
                        let mut a = vec![Value::str(&config_name)];
                        a.extend_from_slice(args);
                        a
                    };
                    return call_builtin(builtin, &full_args)
                        .await
                        .ok_or_else(|| RuntimeControl::Error(format!("{builtin} returned None")))?
                        .map_err(RuntimeControl::Error);
                }

                // ── MailIncomingSource: mail.incoming.<source>.inject(msg) / .fetch() ──
                ResourceKind::MailIncomingSource => {
                    let (config_name, source) = {
                        let fields = res.fields.lock().unwrap();
                        let cn = fields
                            .get("config_name")
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                            .unwrap_or_else(|| "default".to_string());
                        let src = fields
                            .get("source")
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                            .unwrap_or_default();
                        (cn, src)
                    };
                    match method_name {
                        "inject" => {
                            let full_args = vec![
                                Value::str(&config_name),
                                Value::str(&source),
                                args.first().cloned().unwrap_or_else(Value::null),
                            ];
                            return call_builtin("__mail_inject", &full_args)
                                .await
                                .ok_or_else(|| {
                                    RuntimeControl::Error("__mail_inject returned None".into())
                                })?
                                .map_err(RuntimeControl::Error);
                        }
                        "fetch" => {
                            let full_args = vec![Value::str(&config_name), Value::str(&source)];
                            return call_builtin("__mail_fetch", &full_args)
                                .await
                                .ok_or_else(|| {
                                    RuntimeControl::Error("__mail_fetch returned None".into())
                                })?
                                .map_err(RuntimeControl::Error);
                        }
                        other => {
                            return Err(RuntimeControl::Error(format!(
                                "mail.incoming.{source} has no method '{other}'. \
                                 Use .inject(msg) or .fetch()."
                            )));
                        }
                    }
                }

                // ── ConfigServiceNs: database.query(...) (default config) ──
                ResourceKind::ConfigServiceNs => {
                    let kind = {
                        let fields = res.fields.lock().unwrap();
                        fields
                            .get("kind")
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                            .unwrap_or_default()
                    };
                    return Self::dispatch_config_method(&kind, "default", method_name, args).await;
                }

                // ── ConfigServiceClient: database.reports.query(...) ──
                ResourceKind::ConfigServiceClient => {
                    let (kind, config_name) = {
                        let fields = res.fields.lock().unwrap();
                        let kind = fields
                            .get("kind")
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                            .unwrap_or_default();
                        let name = fields
                            .get("config_name")
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                            .unwrap_or_else(|| "default".to_string());
                        (kind, name)
                    };
                    return Self::dispatch_config_method(&kind, &config_name, method_name, args)
                        .await;
                }

                // ── Transaction: tx.query/execute/commit/rollback ────
                ResourceKind::SqliteTransaction => match method_name {
                    "query" => {
                        let sql = args
                            .first()
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                            .ok_or_else(|| {
                                RuntimeControl::Error(
                                    "tx.query() requires a SQL string argument".into(),
                                )
                            })?;
                        let params: Vec<Value> = args.get(1..).unwrap_or(&[]).to_vec();
                        return ryo_db::sqlite::tx_query(res, &sql, &params)
                            .await
                            .map_err(RuntimeControl::Error);
                    }
                    "execute" => {
                        let sql = args
                            .first()
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                            .ok_or_else(|| {
                                RuntimeControl::Error(
                                    "tx.execute() requires a SQL string argument".into(),
                                )
                            })?;
                        let params: Vec<Value> = args.get(1..).unwrap_or(&[]).to_vec();
                        let out = ryo_db::sqlite::tx_execute(res, &sql, &params)
                            .await
                            .map_err(RuntimeControl::Error)?;
                        Self::tx_record_write(res, &sql);
                        return Ok(out);
                    }
                    "commit" => {
                        let out = ryo_db::sqlite::tx_commit(res)
                            .await
                            .map_err(RuntimeControl::Error)?;
                        Self::tx_invalidate_writes(res);
                        return Ok(out);
                    }
                    "rollback" => {
                        return ryo_db::sqlite::tx_rollback(res)
                            .await
                            .map_err(RuntimeControl::Error);
                    }
                    other => {
                        return Err(RuntimeControl::Error(format!(
                            "Transaction has no method '{other}'. Available: query, execute, commit, rollback"
                        )));
                    }
                },

                // ── PgTransaction: postgres tx.query/execute/commit/rollback ─
                ResourceKind::PgTransaction => match method_name {
                    "query" => {
                        let sql = args
                            .first()
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                            .ok_or_else(|| {
                                RuntimeControl::Error(
                                    "tx.query() requires a SQL string argument".into(),
                                )
                            })?;
                        let params: Vec<Value> = args.get(1..).unwrap_or(&[]).to_vec();
                        return ryo_db::postgres::pgtx_query(res, &sql, &params)
                            .await
                            .map_err(RuntimeControl::Error);
                    }
                    "execute" | "exec" => {
                        let sql = args
                            .first()
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                            .ok_or_else(|| {
                                RuntimeControl::Error(
                                    "tx.execute() requires a SQL string argument".into(),
                                )
                            })?;
                        let params: Vec<Value> = args.get(1..).unwrap_or(&[]).to_vec();
                        let out = ryo_db::postgres::pgtx_execute(res, &sql, &params)
                            .await
                            .map_err(RuntimeControl::Error)?;
                        Self::tx_record_write(res, &sql);
                        return Ok(out);
                    }
                    "commit" => {
                        let out = ryo_db::postgres::pgtx_commit(res)
                            .await
                            .map_err(RuntimeControl::Error)?;
                        Self::tx_invalidate_writes(res);
                        return Ok(out);
                    }
                    "rollback" => {
                        return ryo_db::postgres::pgtx_rollback(res)
                            .await
                            .map_err(RuntimeControl::Error);
                    }
                    other => {
                        return Err(RuntimeControl::Error(format!(
                            "PgTransaction has no method '{other}'. Available: query, execute, commit, rollback"
                        )));
                    }
                },

                // ── MyTransaction: mysql tx.query/execute/commit/rollback ────
                ResourceKind::MyTransaction => match method_name {
                    "query" => {
                        let sql = args
                            .first()
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                            .ok_or_else(|| {
                                RuntimeControl::Error(
                                    "tx.query() requires a SQL string argument".into(),
                                )
                            })?;
                        let params: Vec<Value> = args.get(1..).unwrap_or(&[]).to_vec();
                        return ryo_db::mysql::mytx_query(res, &sql, &params)
                            .await
                            .map_err(RuntimeControl::Error);
                    }
                    "execute" | "exec" => {
                        let sql = args
                            .first()
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                            .ok_or_else(|| {
                                RuntimeControl::Error(
                                    "tx.execute() requires a SQL string argument".into(),
                                )
                            })?;
                        let params: Vec<Value> = args.get(1..).unwrap_or(&[]).to_vec();
                        let out = ryo_db::mysql::mytx_execute(res, &sql, &params)
                            .await
                            .map_err(RuntimeControl::Error)?;
                        Self::tx_record_write(res, &sql);
                        return Ok(out);
                    }
                    "commit" => {
                        let out = ryo_db::mysql::mytx_commit(res)
                            .await
                            .map_err(RuntimeControl::Error)?;
                        Self::tx_invalidate_writes(res);
                        return Ok(out);
                    }
                    "rollback" => {
                        return ryo_db::mysql::mytx_rollback(res)
                            .await
                            .map_err(RuntimeControl::Error);
                    }
                    other => {
                        return Err(RuntimeControl::Error(format!(
                            "MyTransaction has no method '{other}'. Available: query, execute, commit, rollback"
                        )));
                    }
                },

                // ── UploadNs: upload.fixture({...}) ─────────────────────
                ResourceKind::UploadNs => match method_name {
                    "fixture" => {
                        let opts = args.first().cloned().unwrap_or_else(Value::null);
                        let (filename, content_type, data, field_name) = {
                            let map = opts.as_map().ok_or_else(|| {
                                RuntimeControl::Error(
                                    "upload.fixture() requires a map argument with \
                                         filename, content_type, bytes/content"
                                        .into(),
                                )
                            })?;
                            let filename = map
                                .get("filename")
                                .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                                .unwrap_or_else(|| "test_upload".to_string());
                            let content_type = map
                                .get("content_type")
                                .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                                .unwrap_or_else(|| "application/octet-stream".to_string());
                            let data = if let Some(b) = map.get("bytes") {
                                b.as_bytes_buf().map(|b| b.to_vec()).unwrap_or_default()
                            } else if let Some(s) = map.get("content") {
                                s.as_str_val()
                                    .map(|s| s.as_bytes().to_vec())
                                    .unwrap_or_default()
                            } else {
                                Vec::new()
                            };
                            let field_name = map
                                .get("field_name")
                                .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                                .unwrap_or_else(|| "file".to_string());
                            (filename, content_type, data, field_name)
                        };
                        let size = data.len();
                        let upload_data = ryo_value::value::UploadData {
                            filename: filename.clone(),
                            raw_filename: Some(filename),
                            content_type: content_type.clone(),
                            detected_type: Some(content_type),
                            size,
                            source: ryo_value::value::UploadSource::InMemory(std::sync::Arc::new(
                                data,
                            )),
                            field_name,
                            is_fixture: true,
                        };
                        return Ok(Value::upload(upload_data));
                    }
                    other => {
                        return Err(RuntimeControl::Error(format!(
                            "upload namespace has no method '{other}'. Available: fixture"
                        )));
                    }
                },

                _ => {}
            }
        }

        // ── ShellResult member access ──────────────────────────────
        if let Some(r) = receiver.as_shell_result() {
            let val = match method_name {
                "ok" => Value::bool_(r.ok),
                "code" => Value::number(r.code as f64),
                "stdout" => Value::str(&r.stdout),
                "stderr" => Value::str(&r.stderr),
                other => {
                    return Err(RuntimeControl::Error(format!(
                        "shell_result has no method '{other}'"
                    )));
                }
            };
            return Ok(val);
        }

        // ── Upload value method dispatch ─────────────────────────────
        if let Some(upload) = receiver.as_upload() {
            return Self::dispatch_upload_method(upload, method_name, args).await;
        }

        if receiver.as_list().is_some()
            || receiver.as_stream().is_some()
            || receiver.as_lazy_stream().is_some()
        {
            let mut pipeline_args = Vec::with_capacity(args.len() + 1);
            pipeline_args.push(receiver.clone());
            pipeline_args.extend_from_slice(args);
            if let Some(result) = self
                .handle_pipeline_builtin(method_name, &pipeline_args)
                .await?
            {
                return Ok(result);
            }
        }

        // Fallback: builtin methods (string, list, map, number methods)
        ryo_value::value_methods::call_method(receiver, method_name, args)
            .map_err(RuntimeControl::Error)
    }

    pub(super) fn database_config_name_from_receiver(receiver: &Value) -> Option<String> {
        let res = receiver.as_resource()?;
        match res.kind {
            ResourceKind::ConfigServiceNs => {
                let fields = res.fields.lock().ok()?;
                let kind = fields.get("kind")?.as_str_val()?;
                (kind == "database").then(|| "default".to_string())
            }
            ResourceKind::ConfigServiceClient => {
                let fields = res.fields.lock().ok()?;
                let kind = fields.get("kind")?.as_str_val()?;
                if kind != "database" {
                    return None;
                }
                Some(
                    fields
                        .get("config_name")
                        .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                        .unwrap_or_else(|| "default".to_string()),
                )
            }
            _ => None,
        }
    }

    fn build_database_plan(
        config_name: &str,
        method: DatabaseMethod,
        sql: &str,
    ) -> Result<CachedDbPlan, RuntimeControl> {
        let svc = ryo_value::config_registry::get("database", config_name).ok_or_else(|| {
            RuntimeControl::Error(format!(
                "No config 'database' with name '{config_name}' registered. \
                 Did you forget to declare `config database {} {{ ... }}`?",
                if config_name == "default" {
                    "".to_string()
                } else {
                    config_name.to_string()
                }
            ))
        })?;

        let driver_str = svc.driver().unwrap_or("sqlite");
        let driver = DatabaseDriver::parse(driver_str).ok_or_else(|| {
            RuntimeControl::Error(format!(
                "Unknown database driver '{}'. Supported: {}",
                driver_str,
                DatabaseDriver::supported_list()
            ))
        })?;

        if driver == DatabaseDriver::Sqlite && svc.blocks.iter().any(|(n, _, _)| n == "pool") {
            return Err(RuntimeControl::Error(format!(
                "E-DB-005: config database '{config_name}' uses driver='sqlite' but \
                 declares a `pool {{ ... }}` block. SQLite uses a single connection — \
                 remove the pool block or switch to driver='postgres' / 'mysql'."
            )));
        }

        let sqlite_path = if driver == DatabaseDriver::Sqlite {
            Some(Arc::<str>::from(
                svc.get_str("path")
                    .or_else(|| svc.get_str("url"))
                    .unwrap_or(":memory:"),
            ))
        } else {
            None
        };
        let sqlite_query_timeout_ms = if driver == DatabaseDriver::Sqlite {
            svc.get_num("query_timeout_ms")
        } else {
            None
        };
        let mysql_sql = if driver == DatabaseDriver::Mysql {
            Some(Arc::<str>::from(ryo_db::mysql::normalize_placeholders(sql)))
        } else {
            None
        };

        Ok(CachedDbPlan {
            driver,
            method,
            config_name: config_name.to_string(),
            sql: Arc::<str>::from(sql),
            mysql_sql,
            sqlite_path,
            sqlite_query_timeout_ms,
            svc,
        })
    }

    pub(super) fn get_database_plan(
        &mut self,
        call_id: u32,
        config_name: &str,
        method: DatabaseMethod,
        sql: &str,
    ) -> Result<CachedDbPlan, RuntimeControl> {
        let rebuild = self
            .db_plan_cache
            .get(&call_id)
            .map(|plan| {
                plan.config_name != config_name || plan.method != method || plan.sql.as_ref() != sql
            })
            .unwrap_or(true);

        if rebuild {
            let plan = Self::build_database_plan(config_name, method, sql)?;
            self.db_plan_cache.insert(call_id, plan);
        }

        Ok(self.db_plan_cache.get(&call_id).unwrap().clone())
    }

    async fn execute_database_plan(
        plan: &CachedDbPlan,
        args: &[Value],
    ) -> Result<Value, RuntimeControl> {
        let params = args.get(1..).unwrap_or(&[]);
        Self::execute_database_plan_params(plan, params).await
    }

    pub(super) async fn execute_database_plan_params(
        plan: &CachedDbPlan,
        params: &[Value],
    ) -> Result<Value, RuntimeControl> {
        match plan.driver {
            DatabaseDriver::Sqlite => {
                let db_path = plan.sqlite_path.as_deref().unwrap_or(":memory:");
                match plan.method {
                    DatabaseMethod::Query => ryo_db::sqlite::config_query_plan(
                        &plan.config_name,
                        db_path,
                        &plan.sql,
                        params,
                        plan.sqlite_query_timeout_ms,
                    )
                    .await
                    .map_err(RuntimeControl::Error),
                    DatabaseMethod::QueryOne => ryo_db::sqlite::config_query_one_plan(
                        &plan.config_name,
                        db_path,
                        &plan.sql,
                        params,
                        plan.sqlite_query_timeout_ms,
                    )
                    .await
                    .map_err(RuntimeControl::Error),
                    DatabaseMethod::Execute => ryo_db::sqlite::config_execute_plan(
                        &plan.config_name,
                        db_path,
                        &plan.sql,
                        params,
                        plan.sqlite_query_timeout_ms,
                    )
                    .await
                    .map_err(RuntimeControl::Error),
                    DatabaseMethod::Transaction | DatabaseMethod::Prepare => Ok(Value::null()),
                }
            }
            DatabaseDriver::Postgres => match plan.method {
                DatabaseMethod::Query => {
                    ryo_db::postgres::config_query_plan(&plan.svc, &plan.sql, params)
                        .await
                        .map_err(RuntimeControl::Error)
                }
                DatabaseMethod::QueryOne => {
                    ryo_db::postgres::config_query_one_plan(&plan.svc, &plan.sql, params)
                        .await
                        .map_err(RuntimeControl::Error)
                }
                DatabaseMethod::Execute => {
                    ryo_db::postgres::config_execute_plan(&plan.svc, &plan.sql, params)
                        .await
                        .map_err(RuntimeControl::Error)
                }
                DatabaseMethod::Transaction | DatabaseMethod::Prepare => Ok(Value::null()),
            },
            DatabaseDriver::Mysql => {
                let sql = plan.mysql_sql.as_deref().unwrap_or(&plan.sql);
                match plan.method {
                    DatabaseMethod::Query => {
                        ryo_db::mysql::config_query_plan(&plan.svc, sql, params)
                            .await
                            .map_err(RuntimeControl::Error)
                    }
                    DatabaseMethod::QueryOne => {
                        ryo_db::mysql::config_query_one_plan(&plan.svc, sql, params)
                            .await
                            .map_err(RuntimeControl::Error)
                    }
                    DatabaseMethod::Execute => {
                        ryo_db::mysql::config_execute_plan(&plan.svc, sql, params)
                            .await
                            .map_err(RuntimeControl::Error)
                    }
                    DatabaseMethod::Transaction | DatabaseMethod::Prepare => Ok(Value::null()),
                }
            }
        }
    }

    pub(super) async fn try_dispatch_database_plan(
        &mut self,
        call_id: u32,
        receiver: &Value,
        method: &str,
        args: &[Value],
        sql: &str,
    ) -> Result<Option<Value>, RuntimeControl> {
        let Some(config_name) = Self::database_config_name_from_receiver(receiver) else {
            return Ok(None);
        };

        let Some(method_enum) = DatabaseMethod::parse(method) else {
            return Ok(None);
        };
        if !matches!(
            method_enum,
            DatabaseMethod::Query | DatabaseMethod::QueryOne | DatabaseMethod::Execute
        ) {
            return Ok(None);
        }

        let plan = self.get_database_plan(call_id, &config_name, method_enum, sql)?;

        // Phase 2: if the compiler tagged this call site with a `query_id`,
        // the PG driver can use the query_id-indexed prepared cache. Falls
        // back transparently for sqlite/mysql, dynamic SQL, and any case
        // where the registry wasn't attached. Param slice mirrors the layout
        // `execute_database_plan` expects.
        if plan.driver == DatabaseDriver::Postgres
            && let Some(query_id) = self.query_id_for_call(call_id)
        {
            let params = args.get(1..).unwrap_or(&[]);
            let result = match plan.method {
                DatabaseMethod::Query => {
                    ryo_db::postgres::config_query_compiled(&plan.svc, query_id, &plan.sql, params)
                        .await
                }
                DatabaseMethod::QueryOne => {
                    ryo_db::postgres::config_query_one_compiled(
                        &plan.svc, query_id, &plan.sql, params,
                    )
                    .await
                }
                DatabaseMethod::Execute => {
                    ryo_db::postgres::config_execute_compiled(
                        &plan.svc, query_id, &plan.sql, params,
                    )
                    .await
                }
                _ => unreachable!("filtered above"),
            };
            return result.map(Some).map_err(RuntimeControl::Error);
        }

        Self::execute_database_plan(&plan, args).await.map(Some)
    }

    /// Dispatch a method call on a config service (database.query, cache.get, etc.).
    pub async fn dispatch_config_method_standalone(
        kind: &str,
        config_name: &str,
        method: &str,
        args: &[Value],
    ) -> Result<Value, RuntimeControl> {
        Self::dispatch_config_method(kind, config_name, method, args).await
    }

    async fn dispatch_config_method(
        kind: &str,
        config_name: &str,
        method: &str,
        args: &[Value],
    ) -> Result<Value, RuntimeControl> {
        let svc = ryo_value::config_registry::get(kind, config_name).ok_or_else(|| {
            RuntimeControl::Error(format!(
                "No config '{kind}' with name '{config_name}' registered. \
                 Did you forget to declare `config {kind} {} {{ ... }}`?",
                if config_name == "default" {
                    "".to_string()
                } else {
                    config_name.to_string()
                }
            ))
        })?;

        let kind_enum = ConfigKind::parse(kind).ok_or_else(|| {
            RuntimeControl::Error(format!(
                "Config kind '{kind}' has no built-in methods. \
                 Use a custom driver or check the kind name."
            ))
        })?;

        match kind_enum {
            ConfigKind::Database => {
                Self::dispatch_database_method(&svc, config_name, method, args).await
            }
            ConfigKind::Cache => Self::dispatch_cache_method(&svc, config_name, method, args).await,
            ConfigKind::Queue => Self::dispatch_queue_method(&svc, config_name, method, args).await,
            ConfigKind::Storage => {
                Self::dispatch_storage_method(&svc, config_name, method, args).await
            }
            ConfigKind::Mail | ConfigKind::Secrets => Err(RuntimeControl::Error(format!(
                "Config kind '{}' has no built-in methods. \
                 Use a custom driver or check the kind name.",
                kind_enum.as_str()
            ))),
        }
    }

    /// Database config service methods: query, query_one, execute, exec, transaction
    async fn dispatch_database_method(
        svc: &ryo_value::config_registry::ConfigService,
        config_name: &str,
        method: &str,
        args: &[Value],
    ) -> Result<Value, RuntimeControl> {
        // Helper kept inside impl scope — extracts first row of a list, or null.
        fn first_row_or_null(rows: Value) -> Value {
            if let Some(list) = rows.as_list()
                && let Some(first) = list.first()
            {
                return first.clone();
            }
            Value::null()
        }

        let driver_str = svc.driver().unwrap_or("sqlite");
        let driver = DatabaseDriver::parse(driver_str).ok_or_else(|| {
            RuntimeControl::Error(format!(
                "Unknown database driver '{}'. Supported: {}",
                driver_str,
                DatabaseDriver::supported_list()
            ))
        })?;
        let method_enum = DatabaseMethod::parse(method).ok_or_else(|| {
            RuntimeControl::Error(format!(
                "database '{config_name}' has no method '{method}'. Available: {}",
                DatabaseMethod::supported_list()
            ))
        })?;

        // Helper: extract (sql, params) from args.
        // Returns borrows into `args` — zero heap allocation.
        fn parse_sql_and_params<'a>(
            args: &'a [Value],
            method: &str,
        ) -> Result<(&'a str, &'a [Value]), RuntimeControl> {
            let sql = args.first().and_then(|v| v.as_str_val()).ok_or_else(|| {
                RuntimeControl::Error(format!(
                    "database.{method}() requires a SQL string argument"
                ))
            })?;
            Ok((sql, args.get(1..).unwrap_or(&[])))
        }

        // Audit: reject `pool { ... }` block on sqlite (no connection pool concept).
        if driver == DatabaseDriver::Sqlite && svc.blocks.iter().any(|(n, _, _)| n == "pool") {
            return Err(RuntimeControl::Error(format!(
                "E-DB-005: config database '{config_name}' uses driver='sqlite' but \
                 declares a `pool {{ ... }}` block. SQLite uses a single connection — \
                 remove the pool block or switch to driver='postgres' / 'mysql'."
            )));
        }

        match driver {
            DatabaseDriver::Sqlite => {
                let db_path = svc
                    .get_str("path")
                    .or_else(|| svc.get_str("url"))
                    .unwrap_or(":memory:");
                let query_timeout_ms = svc.get_num("query_timeout_ms");

                match method_enum {
                    DatabaseMethod::Query => {
                        let (sql, params) = parse_sql_and_params(args, "query")?;
                        ryo_db::sqlite::config_query(
                            config_name,
                            db_path,
                            sql,
                            params,
                            query_timeout_ms,
                        )
                        .await
                        .map_err(RuntimeControl::Error)
                    }
                    DatabaseMethod::QueryOne => {
                        let (sql, params) = parse_sql_and_params(args, "query_one")?;
                        let rows = ryo_db::sqlite::config_query(
                            config_name,
                            db_path,
                            sql,
                            params,
                            query_timeout_ms,
                        )
                        .await
                        .map_err(RuntimeControl::Error)?;
                        Ok(first_row_or_null(rows))
                    }
                    DatabaseMethod::Execute => {
                        let (sql, params) = parse_sql_and_params(args, method)?;
                        let out = ryo_db::sqlite::config_execute(
                            config_name,
                            db_path,
                            sql,
                            params,
                            query_timeout_ms,
                        )
                        .await
                        .map_err(RuntimeControl::Error)?;
                        // Change tracking: a raw write keeps cached models coherent (§9).
                        ryo_db::orm::cache::invalidate_for_sql(sql);
                        Ok(out)
                    }
                    DatabaseMethod::Transaction => {
                        ryo_db::sqlite::config_transaction(config_name, db_path, query_timeout_ms)
                            .await
                            .map_err(RuntimeControl::Error)
                    }
                    DatabaseMethod::Prepare => {
                        todo!("database.prepare() is not yet implemented for sqlite driver")
                    }
                }
            }
            DatabaseDriver::Postgres => match method_enum {
                DatabaseMethod::Query => {
                    let (sql, params) = parse_sql_and_params(args, "query")?;
                    ryo_db::postgres::config_query(svc, sql, params)
                        .await
                        .map_err(RuntimeControl::Error)
                }
                DatabaseMethod::QueryOne => {
                    let (sql, params) = parse_sql_and_params(args, "query_one")?;
                    ryo_db::postgres::config_query_one(svc, sql, params)
                        .await
                        .map_err(RuntimeControl::Error)
                }
                DatabaseMethod::Execute => {
                    let (sql, params) = parse_sql_and_params(args, method)?;
                    let out = ryo_db::postgres::config_execute(svc, sql, params)
                        .await
                        .map_err(RuntimeControl::Error)?;
                    ryo_db::orm::cache::invalidate_for_sql(sql);
                    Ok(out)
                }
                DatabaseMethod::Transaction => ryo_db::postgres::config_transaction(svc)
                    .await
                    .map_err(RuntimeControl::Error),

                DatabaseMethod::Prepare => {
                    let sql = args.first().and_then(|v| v.as_str_val()).ok_or_else(|| {
                        RuntimeControl::Error(
                            "database.prepare() requires a SQL string argument".into(),
                        )
                    })?;

                    ryo_db::postgres::config_prepare(svc, sql)
                        .await
                        .map_err(RuntimeControl::Error)
                }
            },
            DatabaseDriver::Mysql => match method_enum {
                DatabaseMethod::Query => {
                    let (sql, params) = parse_sql_and_params(args, "query")?;
                    ryo_db::mysql::config_query(svc, sql, params)
                        .await
                        .map_err(RuntimeControl::Error)
                }
                DatabaseMethod::QueryOne => {
                    let (sql, params) = parse_sql_and_params(args, "query_one")?;
                    ryo_db::mysql::config_query_one(svc, sql, params)
                        .await
                        .map_err(RuntimeControl::Error)
                }
                DatabaseMethod::Execute => {
                    let (sql, params) = parse_sql_and_params(args, method)?;
                    let out = ryo_db::mysql::config_execute(svc, sql, params)
                        .await
                        .map_err(RuntimeControl::Error)?;
                    ryo_db::orm::cache::invalidate_for_sql(sql);
                    Ok(out)
                }
                DatabaseMethod::Transaction => ryo_db::mysql::config_transaction(svc)
                    .await
                    .map_err(RuntimeControl::Error),

                DatabaseMethod::Prepare => {
                    todo!("database.prepare() is not yet implemented for mysql driver")
                }
            },
        }
    }

    /// Key under which a transaction resource accumulates the tables it has
    /// written, so the cache can be invalidated on commit rather than execute.
    const TX_DIRTY_KEY: &'static str = "__ryo_dirty_tables";

    /// Record a transaction's write target. Cache effects are deferred to commit
    /// (§9.3): a rollback emits no events, so the cache is never advanced past a
    /// change the database discards. Only tables backing a cached model are kept.
    fn tx_record_write(res: &ResourceDef, sql: &str) {
        let Some(table) = ryo_db::orm::cache::write_target_table(sql) else {
            return;
        };
        if ryo_db::orm::model_for_table(&table).is_none() {
            return;
        }
        let mut fields = res.fields.lock().unwrap();
        let mut list: Vec<Value> = fields
            .get(Self::TX_DIRTY_KEY)
            .and_then(|v| v.as_list().map(|l| l.iter().cloned().collect()))
            .unwrap_or_default();
        if !list.iter().any(|v| v.as_str_val() == Some(table.as_str())) {
            list.push(Value::str(&table));
        }
        let key: RcStr = Arc::from(Self::TX_DIRTY_KEY);
        fields.insert(key, Value::list(list));
    }

    /// On commit, invalidate every cached model the transaction wrote (§9.3).
    fn tx_invalidate_writes(res: &ResourceDef) {
        let tables: Vec<String> = {
            let fields = res.fields.lock().unwrap();
            fields
                .get(Self::TX_DIRTY_KEY)
                .and_then(|v| {
                    v.as_list().map(|l| {
                        l.iter()
                            .filter_map(|v| v.as_str_val().map(|s| s.to_string()))
                            .collect()
                    })
                })
                .unwrap_or_default()
        };
        for table in tables {
            if let Some(model) = ryo_db::orm::model_for_table(&table) {
                ryo_db::orm::cache::invalidate_model(&model);
            }
        }
    }

    /// Cache config service methods: get, set, del, has, clear, keys
    async fn dispatch_cache_method(
        svc: &ryo_value::config_registry::ConfigService,
        config_name: &str,
        method: &str,
        args: &[Value],
    ) -> Result<Value, RuntimeControl> {
        let driver_str = svc.driver().unwrap_or("memory");
        let driver = CacheDriver::parse(driver_str).ok_or_else(|| {
            RuntimeControl::Error(format!(
                "Unknown cache driver '{}'. Supported: {}",
                driver_str,
                CacheDriver::supported_list()
            ))
        })?;

        match driver {
            CacheDriver::Memory => {
                use ryo_storage::memory_cache;
                match method {
                    // ── Core CRUD ──
                    "get" => {
                        let key = args.first().cloned().ok_or_else(|| {
                            RuntimeControl::Error("cache.get() requires a key".into())
                        })?;
                        Ok(memory_cache::get(config_name, &key))
                    }
                    "set" => {
                        let key = args.first().cloned().ok_or_else(|| {
                            RuntimeControl::Error("cache.set() requires a key".into())
                        })?;
                        let value = args.get(1).cloned().unwrap_or(Value::null());
                        let ttl_ms = args.get(2).and_then(|v| v.as_number()).map(|n| n as u64);
                        memory_cache::set(config_name, &key, value, ttl_ms);
                        Ok(Value::null())
                    }
                    "del" | "delete" => {
                        let key = args.first().cloned().ok_or_else(|| {
                            RuntimeControl::Error("cache.del() requires a key".into())
                        })?;
                        Ok(Value::bool_(memory_cache::del(config_name, &key)))
                    }
                    "has" => {
                        let key = args.first().cloned().ok_or_else(|| {
                            RuntimeControl::Error("cache.has() requires a key".into())
                        })?;
                        Ok(Value::bool_(memory_cache::has(config_name, &key)))
                    }
                    "clear" => {
                        memory_cache::clear(config_name);
                        Ok(Value::null())
                    }
                    "keys" => Ok(memory_cache::keys(config_name)),

                    // ── Extended reads ──
                    "values" => Ok(memory_cache::values(config_name)),
                    "entries" => Ok(memory_cache::entries(config_name)),
                    "entry" => {
                        let key = args.first().cloned().ok_or_else(|| {
                            RuntimeControl::Error("cache.entry() requires a key".into())
                        })?;
                        Ok(memory_cache::entry(config_name, &key))
                    }
                    "size" | "len" => Ok(Value::number(memory_cache::size(config_name) as f64)),

                    // ── Batch operations ──
                    "get_many" => {
                        let keys_list: Vec<String> = match args.first().and_then(|v| v.as_list()) {
                            Some(l) => l
                                .iter()
                                .filter_map(|v: &Value| v.as_str_val().map(|s| s.to_string()))
                                .collect(),
                            None => {
                                return Err(RuntimeControl::Error(
                                    "cache.get_many() requires an array of string keys".into(),
                                ));
                            }
                        };
                        Ok(memory_cache::get_many(config_name, &keys_list))
                    }
                    "set_many" => {
                        let pairs: Vec<(String, Value)> = match args.first() {
                            Some(v) => {
                                if let Some(map) = v.as_map() {
                                    map.iter()
                                        .map(|(k, v)| (map_key_to_string(k), v.clone()))
                                        .collect()
                                } else {
                                    return Err(RuntimeControl::Error(
                                        "cache.set_many() requires a map {key: value}".into(),
                                    ));
                                }
                            }
                            None => {
                                return Err(RuntimeControl::Error(
                                    "cache.set_many() requires a map argument".into(),
                                ));
                            }
                        };
                        let ttl_ms = args.get(1).and_then(|v| v.as_number()).map(|n| n as u64);
                        memory_cache::set_many(config_name, &pairs, ttl_ms);
                        Ok(Value::null())
                    }
                    "del_many" => {
                        let keys_list: Vec<String> = match args.first().and_then(|v| v.as_list()) {
                            Some(l) => l
                                .iter()
                                .filter_map(|v: &Value| v.as_str_val().map(|s| s.to_string()))
                                .collect(),
                            None => {
                                return Err(RuntimeControl::Error(
                                    "cache.del_many() requires an array of string keys".into(),
                                ));
                            }
                        };
                        Ok(Value::number(
                            memory_cache::del_many(config_name, &keys_list) as f64,
                        ))
                    }

                    // ── Atomic operations ──
                    "take" => {
                        let key = args.first().cloned().ok_or_else(|| {
                            RuntimeControl::Error("cache.take() requires a key".into())
                        })?;
                        Ok(memory_cache::take(config_name, &key))
                    }
                    "get_or_set" => {
                        let key = args.first().cloned().ok_or_else(|| {
                            RuntimeControl::Error("cache.get_or_set() requires a key".into())
                        })?;
                        let default = args.get(1).cloned().unwrap_or(Value::null());
                        let ttl_ms = args.get(2).and_then(|v| v.as_number()).map(|n| n as u64);
                        Ok(memory_cache::get_or_set(config_name, &key, default, ttl_ms))
                    }
                    "rename" => {
                        let old_key = args.first().cloned().ok_or_else(|| {
                            RuntimeControl::Error("cache.rename() requires an old key".into())
                        })?;
                        let new_key = args.get(1).cloned().ok_or_else(|| {
                            RuntimeControl::Error("cache.rename() requires a new key".into())
                        })?;
                        Ok(Value::bool_(memory_cache::rename(
                            config_name,
                            &old_key,
                            &new_key,
                        )))
                    }
                    "increment" | "incr" => {
                        let key = args.first().cloned().ok_or_else(|| {
                            RuntimeControl::Error("cache.increment() requires a key".into())
                        })?;
                        let amount = args.get(1).and_then(|v| v.as_number()).unwrap_or(1.0);
                        Ok(memory_cache::increment(config_name, &key, amount))
                    }
                    "decrement" | "decr" => {
                        let key = args.first().cloned().ok_or_else(|| {
                            RuntimeControl::Error("cache.decrement() requires a key".into())
                        })?;
                        let amount = args.get(1).and_then(|v| v.as_number()).unwrap_or(1.0);
                        Ok(memory_cache::decrement(config_name, &key, amount))
                    }

                    // ── TTL management ──
                    "ttl" => {
                        let key = args.first().cloned().ok_or_else(|| {
                            RuntimeControl::Error("cache.ttl() requires a key".into())
                        })?;
                        Ok(memory_cache::ttl(config_name, &key))
                    }
                    "expire" => {
                        let key = args.first().cloned().ok_or_else(|| {
                            RuntimeControl::Error("cache.expire() requires a key".into())
                        })?;
                        let ttl_ms = args.get(1).and_then(|v| v.as_number()).ok_or_else(|| {
                            RuntimeControl::Error(
                                "cache.expire() requires ttl_ms as second argument".into(),
                            )
                        })? as u64;
                        Ok(Value::bool_(memory_cache::expire(
                            config_name,
                            &key,
                            ttl_ms,
                        )))
                    }
                    "persist" => {
                        let key = args.first().cloned().ok_or_else(|| {
                            RuntimeControl::Error("cache.persist() requires a key".into())
                        })?;
                        Ok(Value::bool_(memory_cache::persist(config_name, &key)))
                    }

                    // ── Stats ──
                    "stats" => Ok(memory_cache::stats(config_name)),

                    other => Err(RuntimeControl::Error(format!(
                        "cache '{}' has no method '{other}'. Available: get, set, del, has, clear, keys, values, entries, size, get_many, set_many, del_many, take, get_or_set, rename, increment, decrement, ttl, expire, persist, stats",
                        config_name
                    ))),
                }
            }
            CacheDriver::Redis | CacheDriver::Memcached => Err(RuntimeControl::Error(format!(
                "Cache driver '{}' is not yet implemented. Currently supported: memory",
                driver_str
            ))),
        }
    }

    /// Queue config service methods: full API
    async fn dispatch_queue_method(
        svc: &ryo_value::config_registry::ConfigService,
        config_name: &str,
        method: &str,
        args: &[Value],
    ) -> Result<Value, RuntimeControl> {
        let driver_str = svc.driver().unwrap_or("memory");
        let driver = QueueDriver::parse(driver_str).ok_or_else(|| {
            RuntimeControl::Error(format!(
                "Unknown queue driver '{}'. Supported: {}",
                driver_str,
                QueueDriver::supported_list()
            ))
        })?;

        match driver {
            QueueDriver::Memory => {
                use ryo_storage::memory_queue;

                // Helper: extract topic string from first arg
                macro_rules! topic_arg {
                    ($method_name:expr) => {
                        args.first()
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                            .ok_or_else(|| {
                                RuntimeControl::Error(format!(
                                    "queue.{}() requires a topic string",
                                    $method_name
                                ))
                            })?
                    };
                }

                match method {
                    // ── Core operations ──
                    "publish" | "push" => {
                        let topic = topic_arg!("publish");
                        let payload = args.get(1).cloned().unwrap_or(Value::null());
                        Ok(memory_queue::publish(config_name, &topic, payload))
                    }
                    "publish_many" => {
                        let topic = topic_arg!("publish_many");
                        let items: Vec<Value> = match args.get(1).and_then(|v| v.as_list()) {
                            Some(l) => l.to_vec(),
                            None => {
                                return Err(RuntimeControl::Error(
                                    "queue.publish_many() requires an array as second argument"
                                        .into(),
                                ));
                            }
                        };
                        Ok(Value::number(
                            memory_queue::publish_many(config_name, &topic, &items) as f64,
                        ))
                    }
                    "pop" => {
                        let topic = topic_arg!("pop");
                        Ok(memory_queue::pop(config_name, &topic))
                    }
                    "wait" | "pop_wait" => {
                        let topic = topic_arg!("wait");
                        let timeout_ms = match args.get(1).and_then(|v| v.as_number()) {
                            Some(n) if n.is_finite() && n >= 0.0 => Some(n as u64),
                            Some(_) => {
                                return Err(RuntimeControl::Error(
                                    "queue.wait() timeout_ms must be a non-negative finite number"
                                        .into(),
                                ));
                            }
                            None => None,
                        };
                        Ok(memory_queue::wait(config_name, &topic, timeout_ms).await)
                    }
                    "pop_many" => {
                        let topic = topic_arg!("pop_many");
                        let n = args.get(1).and_then(|v| v.as_number()).unwrap_or(1.0) as usize;
                        Ok(memory_queue::pop_many(config_name, &topic, n))
                    }
                    "peek" => {
                        let topic = topic_arg!("peek");
                        Ok(memory_queue::peek(config_name, &topic))
                    }
                    "peek_many" => {
                        let topic = topic_arg!("peek_many");
                        let n = args.get(1).and_then(|v| v.as_number()).unwrap_or(1.0) as usize;
                        Ok(memory_queue::peek_many(config_name, &topic, n))
                    }

                    // ── Acknowledgement ──
                    "ack" => {
                        let topic = topic_arg!("ack");
                        let msg_id = args.get(1).and_then(|v| v.as_number()).ok_or_else(|| {
                            RuntimeControl::Error(
                                "queue.ack() requires msg_id as second argument".into(),
                            )
                        })? as u64;
                        Ok(Value::bool_(memory_queue::ack(config_name, &topic, msg_id)))
                    }
                    "nack" => {
                        let topic = topic_arg!("nack");
                        let msg_id = args.get(1).and_then(|v| v.as_number()).ok_or_else(|| {
                            RuntimeControl::Error(
                                "queue.nack() requires msg_id as second argument".into(),
                            )
                        })? as u64;
                        Ok(Value::bool_(memory_queue::nack(
                            config_name,
                            &topic,
                            msg_id,
                        )))
                    }
                    "retry" => {
                        let topic = topic_arg!("retry");
                        let msg_id = args.get(1).and_then(|v| v.as_number()).ok_or_else(|| {
                            RuntimeControl::Error(
                                "queue.retry() requires msg_id as second argument".into(),
                            )
                        })? as u64;
                        Ok(Value::bool_(memory_queue::retry(
                            config_name,
                            &topic,
                            msg_id,
                        )))
                    }
                    "dead_letter" => {
                        let topic = topic_arg!("dead_letter");
                        let msg_id = args.get(1).and_then(|v| v.as_number()).ok_or_else(|| {
                            RuntimeControl::Error(
                                "queue.dead_letter() requires msg_id as second argument".into(),
                            )
                        })? as u64;
                        let reason = args
                            .get(2)
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                            .unwrap_or_else(|| "unknown".to_string());
                        Ok(Value::bool_(memory_queue::dead_letter(
                            config_name,
                            &topic,
                            msg_id,
                            &reason,
                        )))
                    }

                    // ── Inspection ──
                    "count" | "len" | "size" => {
                        let topic = topic_arg!("count");
                        Ok(Value::number(
                            memory_queue::count(config_name, &topic) as f64
                        ))
                    }
                    "pending" => {
                        let topic = topic_arg!("pending");
                        Ok(Value::number(
                            memory_queue::pending(config_name, &topic) as f64
                        ))
                    }
                    "dead_count" => {
                        let topic = topic_arg!("dead_count");
                        Ok(Value::number(
                            memory_queue::dead_count(config_name, &topic) as f64
                        ))
                    }
                    "dead_letters" => {
                        let topic = topic_arg!("dead_letters");
                        Ok(memory_queue::get_dead_letters(config_name, &topic))
                    }
                    "drain" => {
                        let topic = topic_arg!("drain");
                        let n = args.get(1).and_then(|v| v.as_number()).map(|n| n as usize);
                        Ok(memory_queue::drain(config_name, &topic, n))
                    }
                    "topics" => Ok(memory_queue::topics(config_name)),
                    "has_topic" => {
                        let topic = topic_arg!("has_topic");
                        Ok(Value::bool_(memory_queue::has_topic(config_name, &topic)))
                    }

                    // ── Lifecycle ──
                    "clear" | "purge" => {
                        let topic = args
                            .first()
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()));
                        memory_queue::clear(config_name, topic.as_deref());
                        Ok(Value::null())
                    }

                    // ── Stats ──
                    "stats" => {
                        let topic = args
                            .first()
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()));
                        Ok(memory_queue::stats(config_name, topic.as_deref()))
                    }

                    other => Err(RuntimeControl::Error(format!(
                        "queue '{}' has no method '{other}'. Available: publish, publish_many, pop, wait, pop_wait, pop_many, peek, peek_many, ack, nack, retry, dead_letter, count, pending, dead_count, dead_letters, drain, topics, has_topic, clear, purge, stats",
                        config_name
                    ))),
                }
            }
        }
    }

    /// Storage config service methods: read, write, delete, exists, list
    async fn dispatch_storage_method(
        svc: &ryo_value::config_registry::ConfigService,
        config_name: &str,
        method: &str,
        args: &[Value],
    ) -> Result<Value, RuntimeControl> {
        let driver_str = svc.driver().unwrap_or("local");
        let driver = StorageDriver::parse(driver_str).ok_or_else(|| {
            RuntimeControl::Error(format!(
                "Unknown storage driver '{}'. Supported: {}",
                driver_str,
                StorageDriver::supported_list()
            ))
        })?;

        match driver {
            StorageDriver::Local => {
                let base_path = svc.get_str("path").unwrap_or("./storage");
                match method {
                    "read" => {
                        let file_path = Self::storage_path_arg(args, "read")?;
                        ryo_storage::local_storage::read(base_path, &file_path)
                            .await
                            .map_err(RuntimeControl::Error)
                    }
                    "write" => {
                        let (file_path, content) = Self::storage_write_args(args)?;
                        ryo_storage::local_storage::write(base_path, &file_path, &content)
                            .await
                            .map_err(RuntimeControl::Error)
                    }

                    "delete" | "del" => {
                        let file_path = Self::storage_path_arg(args, "delete")?;
                        ryo_storage::local_storage::delete(base_path, &file_path)
                            .await
                            .map_err(RuntimeControl::Error)
                    }
                    "exists" => {
                        let file_path = Self::storage_path_arg(args, "exists")?;
                        Ok(Value::bool_(ryo_storage::local_storage::exists(
                            base_path, &file_path,
                        )))
                    }
                    "list" => {
                        let dir_path = Self::storage_list_arg(args);
                        ryo_storage::local_storage::list(base_path, &dir_path)
                            .await
                            .map_err(RuntimeControl::Error)
                    }
                    other => Err(RuntimeControl::Error(format!(
                        "storage '{}' has no method '{other}'. Available: read, write, delete, exists, list",
                        config_name
                    ))),
                }
            }
            StorageDriver::S3 | StorageDriver::Minio => match method {
                "read" => {
                    let file_path = Self::storage_path_arg(args, "read")?;
                    ryo_storage::s3_storage::read(svc, &file_path)
                        .await
                        .map_err(RuntimeControl::Error)
                }
                "write" => {
                    let (file_path, content) = Self::storage_write_args(args)?;
                    ryo_storage::s3_storage::write(svc, &file_path, &content)
                        .await
                        .map_err(RuntimeControl::Error)
                }
                "delete" | "del" => {
                    let file_path = Self::storage_path_arg(args, "delete")?;
                    ryo_storage::s3_storage::delete(svc, &file_path)
                        .await
                        .map_err(RuntimeControl::Error)
                }
                "exists" => {
                    let file_path = Self::storage_path_arg(args, "exists")?;
                    ryo_storage::s3_storage::exists(svc, &file_path)
                        .await
                        .map_err(RuntimeControl::Error)
                }
                "list" => {
                    let dir_path = Self::storage_list_arg(args);
                    ryo_storage::s3_storage::list(svc, &dir_path)
                        .await
                        .map_err(RuntimeControl::Error)
                }
                other => Err(RuntimeControl::Error(format!(
                    "storage '{}' has no method '{other}'. Available: read, write, delete, exists, list",
                    config_name
                ))),
            },
            StorageDriver::Gcs | StorageDriver::AzureBlob => Err(RuntimeControl::Error(format!(
                "Storage driver '{}' is not yet implemented. Currently supported: local, s3",
                driver_str
            ))),
        }
    }

    fn storage_path_arg(args: &[Value], method: &str) -> Result<String, RuntimeControl> {
        args.first()
            .and_then(|value| value.as_str_val().map(|text| text.to_string()))
            .ok_or_else(|| {
                RuntimeControl::Error(format!("storage.{method}() requires a file path"))
            })
    }

    fn storage_write_args(args: &[Value]) -> Result<(String, String), RuntimeControl> {
        let file_path = Self::storage_path_arg(args, "write")?;
        let content = args
            .get(1)
            .and_then(|value| value.as_str_val().map(|text| text.to_string()))
            .ok_or_else(|| {
                RuntimeControl::Error("storage.write() requires content as second argument".into())
            })?;
        Ok((file_path, content))
    }

    fn storage_list_arg(args: &[Value]) -> String {
        args.first()
            .and_then(|value| value.as_str_val().map(|text| text.to_string()))
            .unwrap_or_else(|| ".".to_string())
    }

    fn dispatch_ws_socket_method(
        &self,
        method: &str,
        args: &[Value],
    ) -> Result<Option<WsAction>, RuntimeControl> {
        let Some(method_kind) = WsSocketMethod::parse(method) else {
            return Ok(None);
        };

        match method_kind {
            WsSocketMethod::Send => {
                let text = args.first().map(|v| v.stringify()).unwrap_or_default();
                Ok(Some(WsAction::Send(text)))
            }
            WsSocketMethod::SendJson => {
                let json_str = args
                    .first()
                    .map(|v| ryo_builtins::json::to_json(v).unwrap_or_else(|_| v.stringify()))
                    .unwrap_or_default();
                Ok(Some(WsAction::SendJson(json_str)))
            }
            WsSocketMethod::Close => {
                let code = args
                    .first()
                    .and_then(|v| v.as_number())
                    .map(|n| n as u16)
                    .unwrap_or(1000);
                let reason = args.get(1).map(|v| v.stringify()).unwrap_or_default();
                Ok(Some(WsAction::Close(code, reason)))
            }
            WsSocketMethod::Join => {
                let room = args.first().map(|v| v.stringify()).ok_or_else(|| {
                    RuntimeControl::Error("socket.join() requires room name".into())
                })?;
                Ok(Some(WsAction::Join(room)))
            }
            WsSocketMethod::Leave => {
                let room = args.first().map(|v| v.stringify()).ok_or_else(|| {
                    RuntimeControl::Error("socket.leave() requires room name".into())
                })?;
                Ok(Some(WsAction::Leave(room)))
            }
            WsSocketMethod::Broadcast => {
                let room = args.first().map(|v| v.stringify()).ok_or_else(|| {
                    RuntimeControl::Error("socket.broadcast() requires room name".into())
                })?;
                let msg = args.get(1).map(|v| v.stringify()).unwrap_or_default();
                Ok(Some(WsAction::Broadcast(room, msg, false)))
            }
            WsSocketMethod::BroadcastAll => {
                let room = args.first().map(|v| v.stringify()).ok_or_else(|| {
                    RuntimeControl::Error("socket.broadcast_all() requires room name".into())
                })?;
                let msg = args.get(1).map(|v| v.stringify()).unwrap_or_default();
                Ok(Some(WsAction::Broadcast(room, msg, true)))
            }
            WsSocketMethod::RoomSize => Ok(None),
        }
    }
}
