use super::Value;

/// Runtime type check for optional param annotations.
/// Returns `Ok(())` if the value matches the expected type, or `Err(message)`.
pub fn check_type(
    val: &Value,
    expected: &ryo_compiler::ast::TypeAnnotation,
    param_name: &str,
) -> Result<(), String> {
    use ryo_compiler::ast::TypeAnnotation;

    // null passes for any type (nullable by default)
    if val.is_null() {
        return Ok(());
    }

    let ok = match expected {
        TypeAnnotation::Any => true,
        TypeAnnotation::Str => val.as_str_val().is_some(),
        TypeAnnotation::Bool => val.is_bool(),
        TypeAnnotation::Int => {
            if let Some(n) = val.as_number() {
                n.fract() == 0.0
            } else {
                false
            }
        }
        TypeAnnotation::Float => {
            if let Some(n) = val.as_number() {
                n.fract() != 0.0
            } else {
                false
            }
        }
        TypeAnnotation::Num => val.as_number().is_some(),
        TypeAnnotation::Bytes => val.as_bytes_buf().is_some(),
        TypeAnnotation::Array(inner) => {
            if let Some(list) = val.as_list() {
                list.iter()
                    .all(|item| check_type(item, inner, param_name).is_ok())
            } else {
                false
            }
        }
        TypeAnnotation::List => val.as_list().is_some(),
        TypeAnnotation::Map => val.as_map().is_some(),
        TypeAnnotation::Type(_) => val.as_map().is_some(),
        TypeAnnotation::Struct(expected_name) => {
            if let Some(inst) = val.as_struct_instance() {
                inst.type_name == *expected_name
            } else {
                false
            }
        }
        TypeAnnotation::Upload => val.as_upload().is_some(),
    };

    if ok {
        Ok(())
    } else {
        Err(format!(
            "Type error: parameter '{}' expected {}, got {}",
            param_name,
            expected,
            val.type_name()
        ))
    }
}