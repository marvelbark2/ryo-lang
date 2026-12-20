use std::{borrow::Cow, collections::HashMap, sync::Arc};

use bytes::Bytes;
use hyper::Response;
use ryo_compiler::ast::{Arg, Expr, ExprKind, HttpMethod, RouteDecl, Stmt};
use ryo_value::{
    config_registry::ConfigService,
    functions::FunctionRegistry,
    protocol::{DatabaseDriver, DatabaseMethod},
    value::Value,
};

use super::{body::HttpBody, response::full_body};

#[derive(Clone)]
pub enum RouteExecutionPlan {
    JsonDatabase(JsonDatabasePlan),
}

impl RouteExecutionPlan {
    pub async fn execute(&self, query: Option<&str>) -> Result<Response<HttpBody>, String> {
        match self {
            RouteExecutionPlan::JsonDatabase(plan) => plan.execute(query).await,
        }
    }
}

#[derive(Clone)]
pub struct JsonDatabasePlan {
    result: JsonResultPlan,
}

#[derive(Clone)]
enum JsonResultPlan {
    Direct(PlannedDbCall),
    SingletonList(PlannedDbCall),
}

#[derive(Clone)]
struct PlannedDbCall {
    driver: DatabaseDriver,
    method: DatabaseMethod,
    config_name: String,
    sql: Arc<str>,
    mysql_sql: Option<Arc<str>>,
    sqlite_path: Option<Arc<str>>,
    sqlite_query_timeout_ms: Option<f64>,
    svc: ConfigService,
    params: Arc<[PlannedParam]>,
}

#[derive(Clone)]
enum PlannedParam {
    Literal(Value),
    QueryString(Arc<str>),
    QueryNumber {
        name: Arc<str>,
        default: Option<f64>,
    },
}

pub fn build_route_execution_plans(
    routes: &[RouteDecl],
    _funcs: &Arc<FunctionRegistry>,
    _state: Option<&Arc<HashMap<String, Value>>>,
) -> HashMap<(usize, usize), RouteExecutionPlan> {
    let mut plans = HashMap::new();
    for route in routes {
        if let Some(plan) = try_build_json_database_plan(route) {
            plans.insert(
                (route.handler.span.start, route.handler.span.end),
                RouteExecutionPlan::JsonDatabase(plan),
            );
        }
    }
    plans
}

fn try_build_json_database_plan(route: &RouteDecl) -> Option<JsonDatabasePlan> {
    if route.method != HttpMethod::Get
        || route.sse
        || route.prebuilt
        || route.auth_mode.is_some()
        || route.timeout_ms.is_some()
        || route.max_body_size.is_some()
        || route.uses_body
        || route.uses_req
        || route.uses_headers
        || route.uses_cookies
        || !route.path_params.is_empty()
        || !route.middleware_chain.is_empty()
        || !route.providers.is_empty()
    {
        return None;
    }

    let stmts = executable_stmts(route);
    let json_arg = returned_json_expr(&stmts)?;
    let json_arg = resolve_simple_let(&stmts, json_arg).unwrap_or(json_arg);

    let result = if let Some(db_call) = build_db_call_plan(route, strip_force_throw_expr(json_arg))
    {
        JsonResultPlan::Direct(db_call)
    } else if let ExprKind::List(items) = &strip_force_throw_expr(json_arg).kind {
        let [item] = items.as_slice() else {
            return None;
        };
        let item = resolve_simple_let(&stmts, item).unwrap_or(item);
        JsonResultPlan::SingletonList(build_db_call_plan(route, strip_force_throw_expr(item))?)
    } else {
        return None;
    };

    Some(JsonDatabasePlan { result })
}

impl JsonDatabasePlan {
    async fn execute(&self, query: Option<&str>) -> Result<Response<HttpBody>, String> {
        let value = match &self.result {
            JsonResultPlan::Direct(call) => execute_db_call(call, query).await?,
            JsonResultPlan::SingletonList(call) => {
                let row = execute_db_call(call, query).await?;
                Value::list(vec![row])
            }
        };
        let body = ryo_builtins::json::to_json(&value)?;
        Ok(json_response_owned(body))
    }
}

async fn execute_db_call(plan: &PlannedDbCall, query: Option<&str>) -> Result<Value, String> {
    let params = build_params(plan.params.as_ref(), query);
    match plan.driver {
        DatabaseDriver::Sqlite => {
            let db_path = plan.sqlite_path.as_deref().unwrap_or(":memory:");
            match plan.method {
                DatabaseMethod::Query => {
                    ryo_db::sqlite::config_query_plan(
                        &plan.config_name,
                        db_path,
                        &plan.sql,
                        &params,
                        plan.sqlite_query_timeout_ms,
                    )
                    .await
                }
                DatabaseMethod::QueryOne => {
                    ryo_db::sqlite::config_query_one_plan(
                        &plan.config_name,
                        db_path,
                        &plan.sql,
                        &params,
                        plan.sqlite_query_timeout_ms,
                    )
                    .await
                }
                DatabaseMethod::Execute => {
                    ryo_db::sqlite::config_execute_plan(
                        &plan.config_name,
                        db_path,
                        &plan.sql,
                        &params,
                        plan.sqlite_query_timeout_ms,
                    )
                    .await
                }
                DatabaseMethod::Transaction | DatabaseMethod::Prepare => Ok(Value::null()),
            }
        }
        DatabaseDriver::Postgres => match plan.method {
            DatabaseMethod::Query => {
                ryo_db::postgres::config_query_plan(&plan.svc, &plan.sql, &params).await
            }
            DatabaseMethod::QueryOne => {
                ryo_db::postgres::config_query_one_plan(&plan.svc, &plan.sql, &params).await
            }
            DatabaseMethod::Execute => {
                ryo_db::postgres::config_execute_plan(&plan.svc, &plan.sql, &params).await
            }
            DatabaseMethod::Transaction | DatabaseMethod::Prepare => Ok(Value::null()),
        },
        DatabaseDriver::Mysql => {
            let sql = plan.mysql_sql.as_deref().unwrap_or(&plan.sql);
            match plan.method {
                DatabaseMethod::Query => {
                    ryo_db::mysql::config_query_plan(&plan.svc, sql, &params).await
                }
                DatabaseMethod::QueryOne => {
                    ryo_db::mysql::config_query_one_plan(&plan.svc, sql, &params).await
                }
                DatabaseMethod::Execute => {
                    ryo_db::mysql::config_execute_plan(&plan.svc, sql, &params).await
                }
                DatabaseMethod::Transaction | DatabaseMethod::Prepare => Ok(Value::null()),
            }
        }
    }
}

fn build_params(plans: &[PlannedParam], query: Option<&str>) -> Vec<Value> {
    let mut params = Vec::with_capacity(plans.len());
    let query = query.unwrap_or("");
    for plan in plans {
        let value = match plan {
            PlannedParam::Literal(value) => value.clone(),
            PlannedParam::QueryString(name) => find_query_param(query, name)
                .map(|value| Value::str(value.as_ref()))
                .unwrap_or_else(Value::null),
            PlannedParam::QueryNumber { name, default } => {
                let parsed = find_query_param(query, name).and_then(|value| {
                    let parsed = value.parse::<f64>().ok()?;
                    parsed.is_finite().then_some(parsed)
                });
                match parsed.or(*default) {
                    Some(number) => Value::number(number),
                    None => Value::null(),
                }
            }
        };
        params.push(value);
    }
    params
}

fn build_db_call_plan(route: &RouteDecl, expr: &Expr) -> Option<PlannedDbCall> {
    let ExprKind::Call(callee, args) = &expr.kind else {
        return None;
    };
    let ExprKind::Member(receiver, method_name) = &callee.kind else {
        return None;
    };
    let method = DatabaseMethod::parse(method_name)?;
    if !matches!(
        method,
        DatabaseMethod::Query | DatabaseMethod::QueryOne | DatabaseMethod::Execute
    ) {
        return None;
    }

    let config_name = database_config_name(receiver)?;
    let sql = static_str_arg(args.first()?)?;
    let params = plan_db_params(route, args.get(1))?;

    let svc = ryo_value::config_registry::get("database", &config_name)?;
    let driver = DatabaseDriver::parse(svc.driver().unwrap_or("sqlite"))?;
    if driver == DatabaseDriver::Sqlite && svc.blocks.iter().any(|(n, _, _)| n == "pool") {
        return None;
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

    Some(PlannedDbCall {
        driver,
        method,
        config_name,
        sql: Arc::from(sql),
        mysql_sql,
        sqlite_path,
        sqlite_query_timeout_ms,
        svc,
        params: Arc::from(params),
    })
}

fn plan_db_params(route: &RouteDecl, arg: Option<&Arg>) -> Option<Vec<PlannedParam>> {
    let Some(arg) = arg else {
        return Some(Vec::new());
    };
    match &strip_force_throw_expr(arg.expr()).kind {
        ExprKind::List(items) => items.iter().map(|expr| plan_param(route, expr)).collect(),
        _ => Some(vec![plan_param(route, arg.expr())?]),
    }
}

fn plan_param(route: &RouteDecl, expr: &Expr) -> Option<PlannedParam> {
    let expr = strip_force_throw_expr(expr);
    match &expr.kind {
        ExprKind::Null => Some(PlannedParam::Literal(Value::null())),
        ExprKind::Bool(value) => Some(PlannedParam::Literal(Value::bool_(*value))),
        ExprKind::Number(value) if value.is_finite() => {
            Some(PlannedParam::Literal(Value::number(*value)))
        }
        ExprKind::Str(value) => Some(PlannedParam::Literal(Value::str(value))),
        ExprKind::Ident(name) if route.query_params.iter().any(|param| param == name) => {
            Some(PlannedParam::QueryString(Arc::from(name.as_str())))
        }
        ExprKind::Call(callee, args) if ident_name(callee) == Some("to_number") => {
            let [arg] = args.as_slice() else {
                return None;
            };
            query_number_param(route, arg.expr(), None)
        }
        ExprKind::Catch(inner, handler) => {
            let default = catch_number_default(handler)?;
            let ExprKind::Call(callee, args) = &strip_force_throw_expr(inner).kind else {
                return None;
            };
            if ident_name(callee) != Some("to_number") {
                return None;
            }
            let [arg] = args.as_slice() else {
                return None;
            };
            query_number_param(route, arg.expr(), Some(default))
        }
        _ => None,
    }
}

fn query_number_param(
    route: &RouteDecl,
    expr: &Expr,
    default: Option<f64>,
) -> Option<PlannedParam> {
    let name = ident_name(strip_force_throw_expr(expr))?;
    route
        .query_params
        .iter()
        .any(|param| param == name)
        .then(|| PlannedParam::QueryNumber {
            name: Arc::from(name),
            default,
        })
}

fn catch_number_default(handler: &ryo_compiler::ast::CatchHandler) -> Option<f64> {
    match handler {
        ryo_compiler::ast::CatchHandler::Arrow(_, expr) => match &strip_force_throw_expr(expr).kind
        {
            ExprKind::Number(value) if value.is_finite() => Some(*value),
            _ => None,
        },
        ryo_compiler::ast::CatchHandler::Block(_, block) => {
            let [Stmt::Return { value, .. } | Stmt::Expr { expr: value, .. }] =
                block.stmts.as_slice()
            else {
                return None;
            };
            match &strip_force_throw_expr(value).kind {
                ExprKind::Number(number) if number.is_finite() => Some(*number),
                _ => None,
            }
        }
    }
}

fn executable_stmts(route: &RouteDecl) -> Vec<&Stmt> {
    route
        .handler
        .body
        .stmts
        .iter()
        .filter(|stmt| !matches!(stmt, Stmt::SetHeaders { .. }))
        .collect()
}

fn returned_json_expr<'a>(stmts: &[&'a Stmt]) -> Option<&'a Expr> {
    let Stmt::Return { value, .. } = stmts.last()? else {
        return None;
    };
    let ExprKind::Call(callee, args) = &strip_force_throw_expr(value).kind else {
        return None;
    };
    if ident_name(callee)? != "json" {
        return None;
    }
    Some(args.first()?.expr())
}

fn resolve_simple_let<'a>(stmts: &[&'a Stmt], expr: &'a Expr) -> Option<&'a Expr> {
    let name = ident_name(strip_force_throw_expr(expr))?;
    stmts.iter().rev().find_map(|stmt| match stmt {
        Stmt::Let { name: n, init, .. } if n == name => Some(init),
        _ => None,
    })
}

fn database_config_name(expr: &Expr) -> Option<String> {
    match &strip_force_throw_expr(expr).kind {
        ExprKind::Ident(name) if name == "database" => Some("default".to_string()),
        ExprKind::Member(receiver, config_name) if ident_name(receiver) == Some("database") => {
            Some(config_name.clone())
        }
        _ => None,
    }
}

fn strip_force_throw_expr(expr: &Expr) -> &Expr {
    match &expr.kind {
        ExprKind::ForceThrow(inner) => strip_force_throw_expr(inner),
        _ => expr,
    }
}

fn static_str_arg(arg: &Arg) -> Option<&str> {
    match &strip_force_throw_expr(arg.expr()).kind {
        ExprKind::Str(sql) => Some(sql.as_str()),
        _ => None,
    }
}

fn ident_name(expr: &Expr) -> Option<&str> {
    match &strip_force_throw_expr(expr).kind {
        ExprKind::Ident(name) => Some(name.as_str()),
        _ => None,
    }
}

fn find_query_param<'a>(query: &'a str, name: &str) -> Option<Cow<'a, str>> {
    for part in query.split('&') {
        if part.is_empty() {
            continue;
        }
        let (key, value) = part.split_once('=').unwrap_or((part, ""));
        if query_key_eq(key, name) {
            return Some(decode_query_component(value));
        }
    }
    None
}

fn query_key_eq(key: &str, expected: &str) -> bool {
    if !has_query_escape(key) {
        return key == expected;
    }
    decode_query_component(key).as_ref() == expected
}

fn decode_query_component(s: &str) -> Cow<'_, str> {
    if !has_query_escape(s) {
        return Cow::Borrowed(s);
    }

    let mut bytes = Vec::with_capacity(s.len());
    let input = s.as_bytes();
    let mut idx = 0;
    while idx < input.len() {
        match input[idx] {
            b'+' => {
                bytes.push(b' ');
                idx += 1;
            }
            b'%' if idx + 2 < input.len() => {
                let hi = from_hex(input[idx + 1]);
                let lo = from_hex(input[idx + 2]);
                if let (Some(hi), Some(lo)) = (hi, lo) {
                    bytes.push((hi << 4) | lo);
                    idx += 3;
                } else {
                    bytes.push(b'%');
                    idx += 1;
                }
            }
            other => {
                bytes.push(other);
                idx += 1;
            }
        }
    }
    Cow::Owned(String::from_utf8_lossy(&bytes).into_owned())
}

fn has_query_escape(s: &str) -> bool {
    s.as_bytes()
        .iter()
        .any(|&byte| byte == b'+' || byte == b'%')
}

fn from_hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

fn json_response_owned(body: String) -> Response<HttpBody> {
    // Direct insert of a pre-parsed static content-type — avoids the per-response
    // header-name/value parsing that `.builder().header(&str, &str)` does.
    let mut resp = Response::new(full_body(Bytes::from(body)));
    resp.headers_mut().insert(
        hyper::header::CONTENT_TYPE,
        hyper::header::HeaderValue::from_static("application/json; charset=utf-8"),
    );
    resp
}
