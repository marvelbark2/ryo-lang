use crate::runtime::value::Value;

pub fn call(name: &str, args: &[Value]) -> Option<Result<Value, String>> {
    match name {
        "__math_sqrt" => unary(args, f64::sqrt),
        "__math_log" => unary(args, f64::ln),
        "__math_log10" => unary(args, f64::log10),
        "__math_log2" => unary(args, f64::log2),
        "__math_sin" => unary(args, f64::sin),
        "__math_cos" => unary(args, f64::cos),
        "__math_tan" => unary(args, f64::tan),
        "__math_asin" => unary(args, f64::asin),
        "__math_acos" => unary(args, f64::acos),
        "__math_atan" => unary(args, f64::atan),
        "__math_exp" => unary(args, f64::exp),
        "__math_is_nan" => unary_bool(args, f64::is_nan),
        "__math_is_finite" => unary_bool(args, f64::is_finite),

        "__math_pow" => binary(args, f64::powf, "__math_pow"),
        "__math_atan2" => binary(args, f64::atan2, "__math_atan2"),

        "__math_random" => {
            let seed = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .subsec_nanos();
            let r = ((seed as u64)
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407)) as f64
                / u64::MAX as f64;
            Some(Ok(Value::number(r.abs())))
        }

        _ => None,
    }
}

fn unary(args: &[Value], f: fn(f64) -> f64) -> Option<Result<Value, String>> {
    let n = args.first()?.as_number()?;
    Some(Ok(Value::number(f(n))))
}

fn unary_bool(args: &[Value], f: fn(f64) -> bool) -> Option<Result<Value, String>> {
    let n = args.first()?.as_number()?;
    Some(Ok(Value::bool_(f(n))))
}

fn binary(args: &[Value], f: fn(f64, f64) -> f64, name: &str) -> Option<Result<Value, String>> {
    if args.len() != 2 {
        return Some(Err(format!("{}() expects 2 arguments", name)));
    }
    let a = args[0].as_number()?;
    let b = args[1].as_number()?;
    Some(Ok(Value::number(f(a, b))))
}
