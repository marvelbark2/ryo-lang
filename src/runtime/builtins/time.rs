use crate::runtime::value::Value;
use std::sync::Arc;

use chrono::{
    Datelike, Duration, Local, NaiveDate, NaiveDateTime, NaiveTime, TimeZone, Timelike, Utc,
};
use std::collections::HashMap;

pub fn call(name: &str, args: &[Value]) -> Option<Result<Value, String>> {
    match name {
        "__time_current_now" => Some(Ok(datetime_to_map(Local::now().naive_local()))),

        "__time_current_now_utc" => Some(Ok(datetime_to_map(Utc::now().naive_utc()))),

        "__time_to_iso" => {
            let dt = match extract_datetime(&args[0]) {
                Ok(v) => v,
                Err(e) => return Some(Err(e)),
            };
            Some(Ok(Value::str(
                dt.format("%Y-%m-%dT%H:%M:%S%.f").to_string(),
            )))
        }

        "__time_diff_in_ns" => {
            let a = match extract_datetime(&args[0]) {
                Ok(v) => v,
                Err(e) => return Some(Err(e)),
            };
            let b = match extract_datetime(&args[1]) {
                Ok(v) => v,
                Err(e) => return Some(Err(e)),
            };
            let ns = a.signed_duration_since(b).num_nanoseconds().unwrap_or(0) as f64;
            Some(Ok(Value::number(ns)))
        }

        "__time_parse" => {
            let s = match args[0].as_str_val() {
                Some(v) => v.to_string(),
                None => return Some(Err("__time_parse: first arg must be a string".into())),
            };
            let fmt = match args[1].as_str_val() {
                Some(v) => v.to_string(),
                None => {
                    return Some(Err(
                        "__time_parse: second arg must be a format string".into()
                    ));
                }
            };
            match NaiveDateTime::parse_from_str(&s, &fmt) {
                Ok(dt) => Some(Ok(datetime_to_map(dt))),
                Err(e) => Some(Err(format!("__time_parse: {}", e))),
            }
        }

        "__time_format" => {
            let dt = match extract_datetime(&args[0]) {
                Ok(v) => v,
                Err(e) => return Some(Err(e)),
            };
            let fmt = match args[1].as_str_val() {
                Some(v) => v.to_string(),
                None => {
                    return Some(Err(
                        "__time_format: second arg must be a format string".into()
                    ));
                }
            };
            Some(Ok(Value::str(dt.format(&fmt).to_string())))
        }

        "__time_from_epoch" => {
            let ms = match args[0].as_number() {
                Some(v) => v as i64,
                None => return Some(Err("__time_from_epoch: arg must be a number (ms)".into())),
            };
            match Utc.timestamp_millis_opt(ms).single() {
                Some(dt) => Some(Ok(datetime_to_map(dt.naive_utc()))),
                None => Some(Err(format!("__time_from_epoch: invalid epoch ms {}", ms))),
            }
        }

        // t.unix() → epoch seconds
        "__time_unix" => {
            let dt = match extract_datetime(&args[0]) {
                Ok(v) => v,
                Err(e) => return Some(Err(e)),
            };
            Some(Ok(Value::number(dt.and_utc().timestamp() as f64)))
        }

        // t.unix_milli() → epoch milliseconds
        "__time_unix_milli" => {
            let dt = match extract_datetime(&args[0]) {
                Ok(v) => v,
                Err(e) => return Some(Err(e)),
            };
            Some(Ok(Value::number(dt.and_utc().timestamp_millis() as f64)))
        }

        // t.unix_nano() → epoch nanoseconds
        "__time_unix_nano" => {
            let dt = match extract_datetime(&args[0]) {
                Ok(v) => v,
                Err(e) => return Some(Err(e)),
            };
            let ns = dt.and_utc().timestamp_nanos_opt().unwrap_or(0) as f64;
            Some(Ok(Value::number(ns)))
        }

        // t.add(nanoseconds) → new DateTime
        "__time_add" => {
            let dt = match extract_datetime(&args[0]) {
                Ok(v) => v,
                Err(e) => return Some(Err(e)),
            };
            let ns = match args[1].as_number() {
                Some(v) => v as i64,
                None => return Some(Err("__time_add: second arg must be nanoseconds".into())),
            };
            let result = dt + Duration::nanoseconds(ns);
            Some(Ok(datetime_to_map(result)))
        }

        // t.weekday() → 0=Sunday .. 6=Saturday (Go convention)
        "__time_weekday" => {
            let dt = match extract_datetime(&args[0]) {
                Ok(v) => v,
                Err(e) => return Some(Err(e)),
            };
            // chrono: Mon=0..Sun=6; Go: Sun=0..Sat=6
            let wd = dt.weekday().num_days_from_sunday() as f64;
            Some(Ok(Value::number(wd)))
        }

        // t.year_day() → 1..366
        "__time_year_day" => {
            let dt = match extract_datetime(&args[0]) {
                Ok(v) => v,
                Err(e) => return Some(Err(e)),
            };
            Some(Ok(Value::number(dt.ordinal() as f64)))
        }

        // sleep(nanoseconds) — blocking sleep
        "__time_sleep" => {
            let ns = match args[0].as_number() {
                Some(v) => v as u64,
                None => return Some(Err("__time_sleep: arg must be nanoseconds".into())),
            };
            std::thread::sleep(std::time::Duration::from_millis(ns));
            Some(Ok(Value::null()))
        }

        _ => None,
    }
}

/// Extract a NaiveDateTime from a Ryo map or struct with year/month/day/hour/minute/second fields.
fn extract_datetime(val: &Value) -> Result<NaiveDateTime, String> {
    let get = |key: &str| -> Result<f64, String> {
        // Try map first, then struct instance
        if let Some(m) = val.as_map() {
            return m
                .get(key)
                .and_then(|v| v.as_number())
                .ok_or_else(|| format!("missing field '{}'", key));
        }
        if let Some(inst) = val.as_struct_instance() {
            return inst
                .fields
                .lock()
                .unwrap()
                .get(key)
                .and_then(|v| v.as_number())
                .ok_or_else(|| format!("missing field '{}'", key));
        }
        Err(format!("expected map or struct, got {:?}", val))
    };

    let year = get("year")? as i32;
    let month = get("month")? as u32;
    let day = get("day")? as u32;
    let hour = get("hour")? as u32;
    let minute = get("minute")? as u32;
    let second = get("second")? as u32;
    let nanosecond = get("nanosecond").unwrap_or(0.0) as u32;

    let date =
        NaiveDate::from_ymd_opt(year, month, day).ok_or_else(|| "invalid date".to_string())?;
    let time = NaiveTime::from_hms_nano_opt(hour, minute, second, nanosecond)
        .ok_or_else(|| "invalid time".to_string())?;
    Ok(NaiveDateTime::new(date, time))
}

/// Convert a NaiveDateTime into a Ryo map { year, month, day, hour, minute, second }.
fn datetime_to_map(dt: NaiveDateTime) -> Value {
    let mut m = HashMap::new();
    m.insert(Arc::from("year"), Value::number(dt.year() as f64));
    m.insert(Arc::from("month"), Value::number(dt.month() as f64));
    m.insert(Arc::from("day"), Value::number(dt.day() as f64));
    m.insert(Arc::from("hour"), Value::number(dt.hour() as f64));
    m.insert(Arc::from("minute"), Value::number(dt.minute() as f64));
    m.insert(Arc::from("second"), Value::number(dt.second() as f64));
    m.insert(
        Arc::from("nanosecond"),
        Value::number(dt.nanosecond() as f64),
    );
    Value::map(m)
}
