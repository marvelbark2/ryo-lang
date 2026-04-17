use super::Builtin;
use crate::runtime::value::Value;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

pub fn call(b: Builtin, _args: &[Value]) -> Option<Result<Value, String>> {
    match b {
        Builtin::CpuTimes => Some(Ok(read_cpu_times())),
        Builtin::CpuUsage => Some(Ok(read_cpu_usage())),
        _ => None,
    }
}

#[derive(Clone)]
struct CpuTimes {
    user: f64,
    nice: f64,
    system: f64,
    idle: f64,
    irq: f64,
}

fn times_to_value(t: &CpuTimes) -> Value {
    let mut m = HashMap::new();
    m.insert(Arc::from("user"), Value::number(t.user));
    m.insert(Arc::from("nice"), Value::number(t.nice));
    m.insert(Arc::from("system"), Value::number(t.system));
    m.insert(Arc::from("idle"), Value::number(t.idle));
    m.insert(Arc::from("irq"), Value::number(t.irq));
    Value::map(m)
}

fn read_cpu_times() -> Value {
    let times = platform_cpu_times();
    let list: Vec<Value> = times.iter().map(times_to_value).collect();
    Value::list(list)
}

// ── cpu_usage(): returns per-core usage % with internal delta tracking ─────

static PREV_TIMES: Mutex<Option<Vec<CpuTimes>>> = Mutex::new(None);

fn read_cpu_usage() -> Value {
    let current = platform_cpu_times();
    let mut prev_guard = PREV_TIMES.lock().unwrap();

    let usage: Vec<Value> = if let Some(prev) = prev_guard.as_ref() {
        current
            .iter()
            .zip(prev.iter())
            .map(|(c, p)| {
                let total = (c.user - p.user)
                    + (c.nice - p.nice)
                    + (c.system - p.system)
                    + (c.idle - p.idle)
                    + (c.irq - p.irq);
                if total == 0.0 {
                    Value::number(0.0)
                } else {
                    let busy = (c.user - p.user)
                        + (c.nice - p.nice)
                        + (c.system - p.system)
                        + (c.irq - p.irq);
                    Value::number((busy / total * 100.0).round())
                }
            })
            .collect()
    } else {
        current.iter().map(|_| Value::number(0.0)).collect()
    };

    *prev_guard = Some(current);
    Value::list(usage)
}

// ── macOS ──────────────────────────────────────────────────────────────────────

#[cfg(target_os = "macos")]
mod mach {
    pub const PROCESSOR_CPU_LOAD_INFO: i32 = 2;
    pub const CPU_STATE_USER: usize = 0;
    pub const CPU_STATE_SYSTEM: usize = 1;
    pub const CPU_STATE_IDLE: usize = 2;
    pub const CPU_STATE_NICE: usize = 3;
    pub const CPU_STATE_MAX: usize = 4;

    unsafe extern "C" {
        pub fn mach_host_self() -> u32;
        pub static mach_task_self_: u32;
        pub fn host_processor_info(
            host: u32,
            flavor: i32,
            out_processor_count: *mut u32,
            out_processor_info: *mut *mut i32,
            out_processor_info_cnt: *mut u32,
        ) -> i32;
        pub fn vm_deallocate(target_task: u32, address: usize, size: usize) -> i32;
    }
}

#[cfg(target_os = "macos")]
fn platform_cpu_times() -> Vec<CpuTimes> {
    use mach::*;

    unsafe {
        let host = mach_host_self();
        let mut num_cpus: u32 = 0;
        let mut info: *mut i32 = std::ptr::null_mut();
        let mut info_cnt: u32 = 0;

        let ret = host_processor_info(
            host,
            PROCESSOR_CPU_LOAD_INFO,
            &mut num_cpus,
            &mut info,
            &mut info_cnt,
        );

        if ret != 0 {
            return vec![];
        }

        let mut result = Vec::with_capacity(num_cpus as usize);
        for i in 0..num_cpus as usize {
            let base = i * CPU_STATE_MAX;
            result.push(CpuTimes {
                user: *info.add(base + CPU_STATE_USER) as f64,
                nice: *info.add(base + CPU_STATE_NICE) as f64,
                system: *info.add(base + CPU_STATE_SYSTEM) as f64,
                idle: *info.add(base + CPU_STATE_IDLE) as f64,
                irq: 0.0,
            });
        }

        vm_deallocate(
            mach_task_self_,
            info as usize,
            info_cnt as usize * std::mem::size_of::<i32>(),
        );

        result
    }
}

// ── Linux ──────────────────────────────────────────────────────────────────────

#[cfg(target_os = "linux")]
fn platform_cpu_times() -> Vec<CpuTimes> {
    let content = match std::fs::read_to_string("/proc/stat") {
        Ok(c) => c,
        Err(_) => return vec![],
    };

    let mut result = vec![];
    for line in content.lines() {
        // Individual CPU lines: cpu0, cpu1, ...  (skip the aggregate "cpu " line)
        if line.starts_with("cpu") && !line.starts_with("cpu ") {
            let parts: Vec<&str> = line.split_whitespace().collect();
            if parts.len() >= 8 {
                result.push(CpuTimes {
                    user: parts[1].parse().unwrap_or(0.0),
                    nice: parts[2].parse().unwrap_or(0.0),
                    system: parts[3].parse().unwrap_or(0.0),
                    idle: parts[4].parse().unwrap_or(0.0),
                    irq: parts[6].parse().unwrap_or(0.0),
                });
            }
        }
    }
    result
}

// ── Fallback for other OSes ────────────────────────────────────────────────────

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn platform_cpu_times() -> Vec<CpuTimes> {
    vec![]
}
