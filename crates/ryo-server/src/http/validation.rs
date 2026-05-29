use std::sync::Arc;

use ryo_compiler::ast::Program;
use ryo_value::value::{RyoMap, Value};

pub const MAX_INPUT_STR_LEN: usize = 64 * 1024;
pub const MAX_INPUT_ARRAY_LEN: usize = 10_000;
pub const MAX_INPUT_MAP_ENTRIES: usize = 1_000;

#[derive(Debug, Clone, Copy, Default)]
pub struct JsonBodyLimits {
    pub max_body_size: Option<usize>,
    pub max_depth: Option<usize>,
}

pub fn coerce_value_against_type_decl(
    value: &Value,
    type_decl: &ryo_compiler::ast::TypeDecl,
    program: &Program,
    path_prefix: &str,
    details: &mut Vec<serde_json::Value>,
) -> Option<Value> {
    let Some(map) = value.as_map() else {
        push_validation_error(
            details,
            display_field_path(path_prefix),
            "expected object",
            &type_decl.name,
        );
        return None;
    };

    let mut sanitized = RyoMap::with_capacity(map.len());
    for (key, value) in map.iter() {
        sanitized.insert_new_value(key.clone(), value.clone());
    }

    for field in &type_decl.fields {
        let field_path = join_field_path(path_prefix, &field.name);
        let key = Arc::<str>::from(field.name.as_str());
        match map.get(field.name.as_str()) {
            Some(field_value) if field_value.is_null() => {
                if field.optional {
                    sanitized.insert(key, Value::null());
                } else {
                    push_validation_error(
                        details,
                        &field_path,
                        "required field missing",
                        &field.type_ann.to_string(),
                    );
                }
            }
            Some(field_value) => {
                if let Some(coerced) = coerce_value_against_type_annotation(
                    field_value,
                    &field.type_ann,
                    program,
                    &field_path,
                    details,
                ) {
                    sanitized.insert(key, coerced);
                }
            }
            None => {
                if !field.optional {
                    push_validation_error(
                        details,
                        &field_path,
                        "required field missing",
                        &field.type_ann.to_string(),
                    );
                }
            }
        }
    }

    Some(Value::map(sanitized))
}

pub fn coerce_value_against_type_annotation(
    value: &Value,
    type_ann: &ryo_compiler::ast::TypeAnnotation,
    program: &Program,
    path: &str,
    details: &mut Vec<serde_json::Value>,
) -> Option<Value> {
    use ryo_compiler::ast::TypeAnnotation;

    match type_ann {
        TypeAnnotation::Any => Some(value.clone()),
        TypeAnnotation::Str => {
            if let Some(text) = value.as_str_val() {
                if text.len() > MAX_INPUT_STR_LEN {
                    push_validation_error(
                        details,
                        path,
                        &format!("string exceeds {} bytes", MAX_INPUT_STR_LEN),
                        "str",
                    );
                    return None;
                }
                Some(Value::str(text))
            } else {
                push_type_mismatch(details, path, type_ann, value);
                None
            }
        }
        TypeAnnotation::Bool => {
            if let Some(boolean) = value.as_bool() {
                Some(Value::bool_(boolean))
            } else if let Some(text) = value.as_str_val() {
                match text.trim().to_ascii_lowercase().as_str() {
                    "true" => Some(Value::bool_(true)),
                    "false" => Some(Value::bool_(false)),
                    _ => {
                        push_type_mismatch(details, path, type_ann, value);
                        None
                    }
                }
            } else {
                push_type_mismatch(details, path, type_ann, value);
                None
            }
        }
        TypeAnnotation::Bytes => {
            if value.as_bytes_buf().is_some() {
                Some(value.clone())
            } else {
                push_type_mismatch(details, path, type_ann, value);
                None
            }
        }
        TypeAnnotation::Int => coerce_numeric_value(value, path, details, type_ann, true),
        TypeAnnotation::Float | TypeAnnotation::Num => {
            coerce_numeric_value(value, path, details, type_ann, false)
        }
        TypeAnnotation::Array(inner) => {
            let Some(list) = value.as_list() else {
                push_type_mismatch(details, path, type_ann, value);
                return None;
            };
            if list.len() > MAX_INPUT_ARRAY_LEN {
                push_validation_error(
                    details,
                    path,
                    &format!("array exceeds {} items", MAX_INPUT_ARRAY_LEN),
                    "array",
                );
                return None;
            }
            let mut out = Vec::with_capacity(list.len());
            for (index, item) in list.iter().enumerate() {
                let item_path = format!("{}[{}]", path, index);
                if let Some(coerced) =
                    coerce_value_against_type_annotation(item, inner, program, &item_path, details)
                {
                    out.push(coerced);
                }
            }
            Some(Value::list(out))
        }
        TypeAnnotation::List => {
            if let Some(list) = value.as_list() {
                if list.len() > MAX_INPUT_ARRAY_LEN {
                    push_validation_error(
                        details,
                        path,
                        &format!("list exceeds {} items", MAX_INPUT_ARRAY_LEN),
                        "list",
                    );
                    return None;
                }
                Some(Value::list(list.iter().cloned().collect()))
            } else {
                push_type_mismatch(details, path, type_ann, value);
                None
            }
        }
        TypeAnnotation::Map => {
            if let Some(map) = value.as_map() {
                if map.len() > MAX_INPUT_MAP_ENTRIES {
                    push_validation_error(
                        details,
                        path,
                        &format!("map exceeds {} entries", MAX_INPUT_MAP_ENTRIES),
                        "map",
                    );
                    return None;
                }
                let mut cloned = RyoMap::with_capacity(map.len());
                for (key, value) in map.iter() {
                    cloned.insert_new_value(key.clone(), value.clone());
                }
                Some(Value::map(cloned))
            } else {
                push_type_mismatch(details, path, type_ann, value);
                None
            }
        }
        TypeAnnotation::Type(type_name) => {
            let Some(type_decl) = program.types.iter().find(|decl| decl.name == *type_name) else {
                push_validation_error(details, path, "unknown declared type", type_name);
                return None;
            };
            coerce_value_against_type_decl(value, type_decl, program, path, details)
        }
        TypeAnnotation::Struct(expected_name) => {
            if let Some(instance) = value.as_struct_instance() {
                if instance.type_name == *expected_name {
                    Some(value.clone())
                } else {
                    push_type_mismatch(details, path, type_ann, value);
                    None
                }
            } else {
                push_type_mismatch(details, path, type_ann, value);
                None
            }
        }
        TypeAnnotation::Upload => {
            if value.as_upload().is_some() {
                return Some(value.clone());
            }
            if let Some(items) = value.as_list() {
                if items.len() == 1 && items[0].as_upload().is_some() {
                    return Some(items[0].clone());
                }
            }
            push_type_mismatch(details, path, type_ann, value);
            None
        }
    }
}

pub fn coerce_numeric_value(
    value: &Value,
    path: &str,
    details: &mut Vec<serde_json::Value>,
    expected: &ryo_compiler::ast::TypeAnnotation,
    require_integral: bool,
) -> Option<Value> {
    if let Some(number) = value.as_number() {
        if !require_integral || number.fract() == 0.0 {
            return Some(Value::number(number));
        }
    } else if let Some(text) = value.as_str_val() {
        if require_integral {
            if let Ok(parsed) = text.trim().parse::<i64>() {
                return Some(Value::number(parsed as f64));
            }
        } else if let Ok(parsed) = text.trim().parse::<f64>() {
            return Some(Value::number(parsed));
        }
    }

    push_type_mismatch(details, path, expected, value);
    None
}

pub fn push_type_mismatch(
    details: &mut Vec<serde_json::Value>,
    path: &str,
    expected: &ryo_compiler::ast::TypeAnnotation,
    value: &Value,
) {
    push_validation_error(
        details,
        path,
        &format!("expected {}, got {}", expected, value.type_name()),
        &expected.to_string(),
    );
}

pub fn push_validation_error(
    details: &mut Vec<serde_json::Value>,
    field: &str,
    message: &str,
    expected: &str,
) {
    details.push(serde_json::json!({
        "field": field,
        "message": message,
        "expected": expected,
    }));
}

pub fn join_field_path(prefix: &str, field: &str) -> String {
    if prefix.is_empty() {
        field.to_string()
    } else {
        format!("{}.{}", prefix, field)
    }
}

pub fn display_field_path(path: &str) -> &str {
    if path.is_empty() { "body" } else { path }
}

pub fn validation_error_response(details: Vec<serde_json::Value>) -> Value {
    let body = serde_json::json!({
        "error": "validation_failed",
        "details": details,
    })
    .to_string();

    Value::response(ryo_value::value::Response {
        status: 400,
        body,
        content_type: std::borrow::Cow::Borrowed("application/json"),
        redirect_location: None,
    })
}

pub fn internal_validation_error_response(type_name: &str) -> Value {
    let body = serde_json::json!({
        "error": "invalid_route_body_type",
        "type": type_name,
    })
    .to_string();

    Value::response(ryo_value::value::Response {
        status: 500,
        body,
        content_type: std::borrow::Cow::Borrowed("application/json"),
        redirect_location: None,
    })
}

#[cfg(test)]
pub fn parse_request_body(body: &[u8], content_type: Option<&str>) -> Result<Value, String> {
    parse_request_body_with_limits(body, content_type, JsonBodyLimits::default())
}

pub fn parse_request_body_with_limits(
    body: &[u8],
    content_type: Option<&str>,
    limits: JsonBodyLimits,
) -> Result<Value, String> {
    if body.is_empty() {
        return Ok(Value::null());
    }

    match normalize_content_type(content_type) {
        Some("application/json") => parse_json_body_checked_with_limits(body, limits),
        Some("application/x-www-form-urlencoded") => parse_form_body(body),
        Some(_) => match std::str::from_utf8(body) {
            Ok(text) => Ok(Value::str(text)),
            Err(_) => Err("Request body must be valid UTF-8".into()),
        },
        None => {
            let within_size_limit = limits
                .max_body_size
                .map(|max_size| body.len() <= max_size)
                .unwrap_or(true);
            if within_size_limit {
                if let Ok(json) = serde_json::from_slice::<serde_json::Value>(body) {
                    let within_depth_limit = limits
                        .max_depth
                        .map(|max_depth| json_depth(&json) <= max_depth)
                        .unwrap_or(true);
                    if within_depth_limit {
                        return Ok(json_to_value(&json));
                    }
                }
            }
            match std::str::from_utf8(body) {
                Ok(text) => Ok(Value::str(text)),
                Err(_) => Err("Request body must be valid UTF-8 or JSON".into()),
            }
        }
    }
}

pub fn parse_json_body_checked_with_limits(
    body: &[u8],
    limits: JsonBodyLimits,
) -> Result<Value, String> {
    if let Some(max_body_size) = limits.max_body_size
        && body.len() > max_body_size
    {
        return Err(format!("JSON body exceeds {} bytes", max_body_size));
    }
    let parsed: serde_json::Value =
        serde_json::from_slice(body).map_err(|_| "Request body must be valid JSON".to_string())?;
    if let Some(max_depth) = limits.max_depth
        && json_depth(&parsed) > max_depth
    {
        return Err(format!("JSON body nesting exceeds {} levels", max_depth));
    }
    Ok(json_to_value(&parsed))
}

pub fn json_depth(v: &serde_json::Value) -> usize {
    match v {
        serde_json::Value::Array(items) => 1 + items.iter().map(json_depth).max().unwrap_or(0),
        serde_json::Value::Object(entries) => {
            1 + entries.values().map(json_depth).max().unwrap_or(0)
        }
        _ => 0,
    }
}

pub fn program_uses_deferred_html(program: &Program) -> bool {
    program
        .functions
        .iter()
        .any(|function| block_uses_deferred_html(&function.body))
        || program
            .middleware_decls
            .iter()
            .any(|mw| block_uses_deferred_html(&mw.body))
        || program
            .server
            .routes
            .iter()
            .any(|route| block_uses_deferred_html(&route.handler.body))
}

pub fn mw_decl_to_fn_expr(mw: &ryo_compiler::ast::MiddlewareDeclTop) -> ryo_compiler::ast::FnExpr {
    ryo_compiler::ast::FnExpr {
        span: mw.span,
        params: vec![],
        has_defer: ryo_compiler::ast::block_has_defer(&mw.body),
        body: mw.body.clone(),
        local_count: mw.local_count,
    }
}

pub fn provider_decl_to_fn_expr(p: &ryo_compiler::ast::ProviderDecl) -> ryo_compiler::ast::FnExpr {
    ryo_compiler::ast::FnExpr {
        span: p.span,
        params: vec![],
        has_defer: ryo_compiler::ast::block_has_defer(&p.body),
        body: p.body.clone(),
        local_count: p.local_count,
    }
}

pub fn runtime_control_to_string(e: ryo_value::control::RuntimeControl) -> String {
    use ryo_value::control::RuntimeControl;
    match e {
        RuntimeControl::Error(msg) => msg,
        RuntimeControl::Throw(val) => format!("Uncaught throw: {val:?}"),
        other => format!("{other:?}"),
    }
}

pub fn block_uses_deferred_html(block: &ryo_compiler::ast::Block) -> bool {
    block.stmts.iter().any(stmt_uses_deferred_html)
}

pub fn stmt_uses_deferred_html(stmt: &ryo_compiler::ast::Stmt) -> bool {
    use ryo_compiler::ast::Stmt;

    match stmt {
        Stmt::Let { init, .. }
        | Stmt::Return { value: init, .. }
        | Stmt::Emit { value: init, .. }
        | Stmt::EmitFrom { value: init, .. }
        | Stmt::Expr { expr: init, .. }
        | Stmt::Throw { value: init, .. } => expr_uses_deferred_html(init),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            expr_uses_deferred_html(cond)
                || block_uses_deferred_html(then_)
                || else_.as_ref().is_some_and(block_uses_deferred_html)
        }
        Stmt::While { cond, body, .. } => {
            expr_uses_deferred_html(cond) || block_uses_deferred_html(body)
        }
        Stmt::ForIn { iterable, body, .. } => {
            expr_uses_deferred_html(iterable) || block_uses_deferred_html(body)
        }
        Stmt::EmitEvent { fields, .. } => {
            fields.iter().any(|(_, expr)| expr_uses_deferred_html(expr))
        }
        Stmt::Loop { body, .. } | Stmt::Defer { body, .. } | Stmt::Block(body) => {
            block_uses_deferred_html(body)
        }
        Stmt::Parallel { tasks, .. } => tasks.iter().any(|t| expr_uses_deferred_html(&t.expr)),
        Stmt::Break { .. } | Stmt::Continue { .. } => false,
        Stmt::SetHeaders { fields, .. } => {
            fields.iter().any(|(_, expr)| expr_uses_deferred_html(expr))
        }
        Stmt::SetCookies { entries, .. } => {
            entries.iter().any(|e| expr_uses_deferred_html(&e.value))
        }
        Stmt::Assert { expr, message, .. } => {
            expr_uses_deferred_html(expr)
                || message
                    .as_ref()
                    .map_or(false, |m| expr_uses_deferred_html(m))
        }
        Stmt::AssertThrows {
            expr, expected_msg, ..
        } => {
            expr_uses_deferred_html(expr)
                || expected_msg
                    .as_ref()
                    .map_or(false, |m| expr_uses_deferred_html(m))
        }
        Stmt::AssertApprox {
            left,
            right,
            tolerance,
            ..
        } => {
            expr_uses_deferred_html(left)
                || expr_uses_deferred_html(right)
                || tolerance
                    .as_ref()
                    .map_or(false, |t| expr_uses_deferred_html(t))
        }
        Stmt::Is { cond, .. } => expr_uses_deferred_html(cond),
    }
}

pub fn expr_uses_deferred_html(expr: &ryo_compiler::ast::Expr) -> bool {
    use ryo_compiler::ast::{CatchHandler, ExprKind};

    match &expr.kind {
        ExprKind::Null
        | ExprKind::Bool(_)
        | ExprKind::Number(_)
        | ExprKind::Duration(_)
        | ExprKind::Str(_)
        | ExprKind::Ident(_) => false,
        ExprKind::InterpolatedStr(parts) | ExprKind::List(parts) => {
            parts.iter().any(expr_uses_deferred_html)
        }
        ExprKind::Map(entries) => entries
            .iter()
            .any(|(_, value)| expr_uses_deferred_html(value)),
        ExprKind::Member(target, _)
        | ExprKind::OptMember(target, _)
        | ExprKind::Unary(_, target) => expr_uses_deferred_html(target),
        ExprKind::Stream(block) => block_uses_deferred_html(block),
        ExprKind::ParallelStream { .. } => false,
        ExprKind::Index(left, right)
        | ExprKind::Binary(left, _, right)
        | ExprKind::Coalesce(left, right)
        | ExprKind::Pipe(left, right)
        | ExprKind::FieldAssign(left, _, right) => {
            expr_uses_deferred_html(left) || expr_uses_deferred_html(right)
        }
        ExprKind::Call(callee, args) => {
            expr_uses_deferred_html(callee)
                || args.iter().any(|a| expr_uses_deferred_html(a.expr()))
        }
        ExprKind::Fetch { base, selection } => {
            expr_uses_deferred_html(base)
                || ryo_compiler::ast::selection_arg_exprs(selection)
                    .iter()
                    .any(|e| expr_uses_deferred_html(e))
        }
        ExprKind::Assign(_, value) => expr_uses_deferred_html(value),
        ExprKind::IndexAssign(target, index, value) => {
            expr_uses_deferred_html(target)
                || expr_uses_deferred_html(index)
                || expr_uses_deferred_html(value)
        }
        ExprKind::Catch(target, handler) => {
            expr_uses_deferred_html(target)
                || match handler {
                    CatchHandler::Block(_, block) => block_uses_deferred_html(block),
                    CatchHandler::Arrow(_, fallback) => expr_uses_deferred_html(fallback),
                }
        }
        ExprKind::ForceThrow(inner) => expr_uses_deferred_html(inner),
        ExprKind::Lambda(_, body) => expr_uses_deferred_html(body),
        ExprKind::Match { value, arms } => {
            expr_uses_deferred_html(value)
                || arms.iter().any(|(_, arm)| expr_uses_deferred_html(arm))
        }
        ExprKind::StructInit(_, fields) => fields
            .iter()
            .any(|(_, value)| expr_uses_deferred_html(value)),
        ExprKind::Html(nodes) => html_nodes_use_deferred(nodes),
        ExprKind::IsType(inner, _) => expr_uses_deferred_html(inner),
        ExprKind::TraceBlock { name, body } => {
            expr_uses_deferred_html(name) || body.stmts.iter().any(|s| stmt_uses_deferred_html(s))
        }
        ExprKind::ShCmd { parts, opts: _ } => parts.iter().any(expr_uses_deferred_html),
        ExprKind::ShBlock { lines, opts: _ } => {
            lines.iter().any(|l| l.iter().any(expr_uses_deferred_html))
        }
    }
}

pub fn html_nodes_use_deferred(nodes: &[ryo_compiler::ast::HtmlNode]) -> bool {
    use ryo_compiler::ast::HtmlNode;

    nodes.iter().any(|node| match node {
        HtmlNode::Text(_) => false,
        HtmlNode::Interpolation(expr) => expr_uses_deferred_html(expr),
        HtmlNode::Element {
            attrs, children, ..
        } => attrs.iter().any(html_attr_uses_deferred) || html_nodes_use_deferred(children),
        HtmlNode::Component {
            deferred,
            attrs,
            children,
            ..
        } => {
            *deferred
                || attrs.iter().any(html_attr_uses_deferred)
                || html_nodes_use_deferred(children)
        }
        HtmlNode::If { cond, then_, else_ } => {
            expr_uses_deferred_html(cond)
                || html_nodes_use_deferred(then_)
                || html_nodes_use_deferred(else_)
        }
        HtmlNode::ForIn {
            streamed,
            iterable,
            body,
            ..
        } => *streamed || expr_uses_deferred_html(iterable) || html_nodes_use_deferred(body),
    })
}

pub fn html_attr_uses_deferred(attr: &ryo_compiler::ast::HtmlAttr) -> bool {
    match attr {
        ryo_compiler::ast::HtmlAttr::Static { .. } => false,
        ryo_compiler::ast::HtmlAttr::Dynamic { value, .. } => expr_uses_deferred_html(value),
    }
}

pub fn normalize_content_type(content_type: Option<&str>) -> Option<&str> {
    content_type
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.split(';').next().unwrap_or(value).trim())
        .filter(|value| !value.is_empty())
}

pub fn parse_form_body(body: &[u8]) -> Result<Value, String> {
    let mut map = std::collections::HashMap::new();
    for (key, value) in url::form_urlencoded::parse(body) {
        map.insert(Arc::<str>::from(key.as_ref()), Value::str(value.as_ref()));
    }
    Ok(Value::map(map))
}

pub fn json_to_value(json: &serde_json::Value) -> Value {
    match json {
        serde_json::Value::Null => Value::null(),
        serde_json::Value::Bool(value) => Value::bool_(*value),
        serde_json::Value::Number(value) => Value::number(value.as_f64().unwrap_or(0.0)),
        serde_json::Value::String(value) => Value::str(value),
        serde_json::Value::Array(values) => Value::list(values.iter().map(json_to_value).collect()),
        serde_json::Value::Object(entries) => {
            let mut map = std::collections::HashMap::new();
            for (key, value) in entries {
                map.insert(Arc::<str>::from(key.as_str()), json_to_value(value));
            }
            Value::map(map)
        }
    }
}

pub fn prepare_route_body(
    program: &Program,
    route: &ryo_compiler::ast::RouteDecl,
    body: Value,
) -> Result<Value, Value> {
    let Some(type_name) = route.body_type.as_deref() else {
        return Ok(body);
    };

    let Some(type_decl) = program.types.iter().find(|decl| decl.name == type_name) else {
        return Err(internal_validation_error_response(type_name));
    };

    let mut details = Vec::new();
    let coerced = coerce_value_against_type_decl(&body, type_decl, program, "", &mut details);
    if details.is_empty() {
        Ok(coerced.unwrap_or(body))
    } else {
        Err(validation_error_response(details))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_request_body_uses_json_content_type() {
        let body = parse_request_body(br#"{"title":"Ada","priority":2}"#, Some("application/json"))
            .expect("expected valid json body");
        let map = body.as_map().expect("expected map body");
        assert_eq!(
            map.get("title").and_then(|value| value.as_str_val()),
            Some("Ada")
        );
        assert_eq!(
            map.get("priority").and_then(|value| value.as_number()),
            Some(2.0)
        );
    }

    #[test]
    fn parse_request_body_uses_form_content_type() {
        let body = parse_request_body(
            b"title=Write+docs&priority=3",
            Some("application/x-www-form-urlencoded; charset=utf-8"),
        )
        .expect("expected valid form body");
        let map = body.as_map().expect("expected map body");
        assert_eq!(
            map.get("title").and_then(|value| value.as_str_val()),
            Some("Write docs")
        );
        assert_eq!(
            map.get("priority").and_then(|value| value.as_str_val()),
            Some("3")
        );
    }

    #[test]
    fn parse_request_body_without_content_type_preserves_json_fallback() {
        let body = parse_request_body(br#"{"ok":true}"#, None).expect("expected valid body");
        let map = body.as_map().expect("expected map body");
        assert_eq!(map.get("ok").and_then(|value| value.as_bool()), Some(true));
    }

    #[test]
    fn parse_request_body_invalid_json_with_json_content_type_errors() {
        let err = parse_request_body(b"not-json", Some("application/json"))
            .expect_err("expected invalid json to error");
        assert_eq!(err, "Request body must be valid JSON");
    }
}
