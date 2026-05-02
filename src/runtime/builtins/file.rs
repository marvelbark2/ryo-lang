use crate::runtime::protocol::FileOpenMode;
use crate::runtime::value::{GcCell, ResourceDef, ResourceKind, Value};
use chrono::{DateTime, Utc};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::sync::{Arc, Mutex};

// ── Internal handle ───────────────────────────────────────────

enum FileHandle {
    Reader(BufReader<std::fs::File>),
    Writer(std::fs::File),
}

// SAFETY: std::fs::File is Send.
unsafe impl Send for FileHandle {}

// ── Dispatch ──────────────────────────────────────────────────

pub fn call(name: &str, args: &[Value]) -> Option<Result<Value, String>> {
    match name {
        // Handle-based — require an open File resource
        "__file_open" => file_open(args),
        "__file_close" => file_close(args),
        "__file_read_all" => file_read_all(args),
        "__file_read_line" => file_read_line(args),
        "__file_write" => file_write(args),
        "__file_append" => file_append(args),

        // Path-based one-shot helpers
        "__file_read_all_path" => file_read_all_path(args),
        "__file_read_bytes" => file_read_bytes(args),
        "__file_write_all" => file_write_all(args),
        "__file_append_all" => file_append_all(args),
        "__file_write_bytes" => file_write_bytes(args),

        // FS utilities
        "__file_exists" => file_exists(args),
        "__file_remove" => file_remove(args),
        "__file_copy" => file_copy(args),
        "__file_rename" => file_rename(args),
        "__file_mkdir" => file_mkdir(args),
        "__file_rmdir" => file_rmdir(args),
        "__file_list" => file_list(args),
        "__file_stat" => file_stat(args),

        _ => None,
    }
}

// ── Helpers ───────────────────────────────────────────────────

fn str_arg(args: &[Value], idx: usize, fn_name: &str) -> Result<String, String> {
    args.get(idx)
        .and_then(|v| v.as_str_val())
        .map(|s| s.to_string())
        .ok_or_else(|| format!("{fn_name}: argument {idx} must be a string"))
}

fn with_reader<F>(args: &[Value], fn_name: &str, f: F) -> Option<Result<Value, String>>
where
    F: FnOnce(&mut BufReader<std::fs::File>) -> Result<Value, String>,
{
    let res = match args.first().and_then(|v| v.as_resource()) {
        Some(r) => r,
        None => return Some(Err(format!("{fn_name}: expects a File resource"))),
    };
    let mut lock = res.handle.lock().unwrap();
    let any = match lock.as_mut() {
        Some(a) => a,
        None => return Some(Err(format!("{fn_name}: file is closed"))),
    };
    match any.downcast_mut::<FileHandle>() {
        Some(FileHandle::Reader(reader)) => Some(f(reader)),
        _ => Some(Err(format!("{fn_name}: file not opened in read mode"))),
    }
}

fn with_writer<F>(args: &[Value], fn_name: &str, f: F) -> Option<Result<Value, String>>
where
    F: FnOnce(&mut std::fs::File) -> Result<Value, String>,
{
    let res = match args.first().and_then(|v| v.as_resource()) {
        Some(r) => r,
        None => return Some(Err(format!("{fn_name}: expects a File resource"))),
    };
    let mut lock = res.handle.lock().unwrap();
    let any = match lock.as_mut() {
        Some(a) => a,
        None => return Some(Err(format!("{fn_name}: file is closed"))),
    };
    match any.downcast_mut::<FileHandle>() {
        Some(FileHandle::Writer(f_ref)) => Some(f(f_ref)),
        _ => Some(Err(format!(
            "{fn_name}: file not opened in write/append mode"
        ))),
    }
}

// ── __file_open ───────────────────────────────────────────────

fn file_open(args: &[Value]) -> Option<Result<Value, String>> {
    let path = match str_arg(args, 0, "__file_open") {
        Ok(s) => s,
        Err(e) => return Some(Err(e)),
    };
    let mode = args
        .get(1)
        .and_then(|v| v.as_str_val())
        .unwrap_or("r")
        .to_string();

    let open_mode = match FileOpenMode::parse(&mode) {
        Some(m) => m,
        None => {
            return Some(Err(format!(
                "__file_open: unknown mode \"{mode}\", use: {}",
                FileOpenMode::supported_list()
            )));
        }
    };

    let handle: FileHandle = match open_mode {
        FileOpenMode::Read => match std::fs::File::open(&path) {
            Ok(f) => FileHandle::Reader(BufReader::new(f)),
            Err(e) => return Some(Err(format!("open(\"{path}\"): {e}"))),
        },
        FileOpenMode::Write => match std::fs::File::create(&path) {
            Ok(f) => FileHandle::Writer(f),
            Err(e) => return Some(Err(format!("open(\"{path}\"): {e}"))),
        },
        FileOpenMode::Append => match std::fs::OpenOptions::new()
            .append(true)
            .create(true)
            .open(&path)
        {
            Ok(f) => FileHandle::Writer(f),
            Err(e) => return Some(Err(format!("open(\"{path}\"): {e}"))),
        },
    };

    let mut fields = HashMap::new();
    fields.insert(Arc::from("path"), Value::str(&path));
    fields.insert(Arc::from("mode"), Value::str(&mode));

    Some(Ok(Value::resource(ResourceDef {
        kind: ResourceKind::File,
        fields: GcCell::new(fields),
        handle: Arc::new(Mutex::new(Some(
            Box::new(handle) as Box<dyn std::any::Any + Send>
        ))),
    })))
}

// ── __file_close ──────────────────────────────────────────────

fn file_close(args: &[Value]) -> Option<Result<Value, String>> {
    let res = match args.first().and_then(|v| v.as_resource()) {
        Some(r) => r,
        None => return Some(Err("__file_close: expects a File resource".into())),
    };
    *res.handle.lock().unwrap() = None;
    Some(Ok(Value::null()))
}

// ── __file_read_all (from open handle) ───────────────────────

fn file_read_all(args: &[Value]) -> Option<Result<Value, String>> {
    with_reader(args, "__file_read_all", |reader| {
        let mut buf = String::new();
        reader
            .read_to_string(&mut buf)
            .map(|_| Value::str(buf))
            .map_err(|e| format!("__file_read_all: {e}"))
    })
}

// ── __file_read_line — the lazy-stream primitive ──────────────
//
// Called in a loop inside the `lines()` stream body.
// Returns the next line (newline stripped) or null at EOF.
// Memory: allocates exactly one line buffer per call.

fn file_read_line(args: &[Value]) -> Option<Result<Value, String>> {
    let res = match args.first().and_then(|v| v.as_resource()) {
        Some(r) => r,
        None => return Some(Err("__file_read_line: expects a File resource".into())),
    };
    let mut lock = res.handle.lock().unwrap();
    // Closed handle == treat as EOF so the stream loop breaks cleanly.
    let any = match lock.as_mut() {
        Some(a) => a,
        None => return Some(Ok(Value::null())),
    };
    match any.downcast_mut::<FileHandle>() {
        Some(FileHandle::Reader(reader)) => {
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) => Some(Ok(Value::null())), // EOF
                Ok(_) => {
                    // Strip trailing \n / \r\n
                    if line.ends_with('\n') {
                        line.pop();
                        if line.ends_with('\r') {
                            line.pop();
                        }
                    }
                    Some(Ok(Value::str(line)))
                }
                Err(e) => Some(Err(format!("__file_read_line: {e}"))),
            }
        }
        _ => Some(Err("__file_read_line: file not opened in read mode".into())),
    }
}

// ── __file_write ──────────────────────────────────────────────

fn file_write(args: &[Value]) -> Option<Result<Value, String>> {
    let content = match str_arg(args, 1, "__file_write") {
        Ok(s) => s,
        Err(e) => return Some(Err(e)),
    };
    with_writer(args, "__file_write", move |f| {
        f.write_all(content.as_bytes())
            .map(|_| Value::null())
            .map_err(|e| format!("__file_write: {e}"))
    })
}

// ── __file_append ─────────────────────────────────────────────

fn file_append(args: &[Value]) -> Option<Result<Value, String>> {
    let content = match str_arg(args, 1, "__file_append") {
        Ok(s) => s,
        Err(e) => return Some(Err(e)),
    };
    with_writer(args, "__file_append", move |f| {
        f.write_all(content.as_bytes())
            .map(|_| Value::null())
            .map_err(|e| format!("__file_append: {e}"))
    })
}

// ── Path-based one-shot helpers ───────────────────────────────

fn file_read_all_path(args: &[Value]) -> Option<Result<Value, String>> {
    let path = match str_arg(args, 0, "read") {
        Ok(s) => s,
        Err(e) => return Some(Err(e)),
    };
    match std::fs::read_to_string(&path) {
        Ok(s) => Some(Ok(Value::str(s))),
        Err(e) => Some(Err(format!("read(\"{path}\"): {e}"))),
    }
}

fn file_read_bytes(args: &[Value]) -> Option<Result<Value, String>> {
    let path = match str_arg(args, 0, "read_bytes") {
        Ok(s) => s,
        Err(e) => return Some(Err(e)),
    };
    match std::fs::read(&path) {
        Ok(bytes) => Some(Ok(Value::bytes(bytes))),
        Err(e) => Some(Err(format!("read_bytes(\"{path}\"): {e}"))),
    }
}

fn file_write_bytes(args: &[Value]) -> Option<Result<Value, String>> {
    let path = match str_arg(args, 0, "write_bytes") {
        Ok(s) => s,
        Err(e) => return Some(Err(e)),
    };
    let b = match args.get(1).and_then(|v| v.as_bytes_val()) {
        Some(b) => b.to_vec(),
        None => {
            return Some(Err(
                "write_bytes: second argument must be a bytes value".into()
            ));
        }
    };
    match std::fs::write(&path, &b) {
        Ok(_) => Some(Ok(Value::null())),
        Err(e) => Some(Err(format!("write_bytes(\"{path}\"): {e}"))),
    }
}

fn file_write_all(args: &[Value]) -> Option<Result<Value, String>> {
    let path = match str_arg(args, 0, "write") {
        Ok(s) => s,
        Err(e) => return Some(Err(e)),
    };
    let content = match str_arg(args, 1, "write") {
        Ok(s) => s,
        Err(e) => return Some(Err(e)),
    };
    match std::fs::write(&path, content.as_bytes()) {
        Ok(_) => Some(Ok(Value::null())),
        Err(e) => Some(Err(format!("write(\"{path}\"): {e}"))),
    }
}

fn file_append_all(args: &[Value]) -> Option<Result<Value, String>> {
    let path = match str_arg(args, 0, "append") {
        Ok(s) => s,
        Err(e) => return Some(Err(e)),
    };
    let content = match str_arg(args, 1, "append") {
        Ok(s) => s,
        Err(e) => return Some(Err(e)),
    };
    match std::fs::OpenOptions::new()
        .append(true)
        .create(true)
        .open(&path)
    {
        Ok(mut f) => match f.write_all(content.as_bytes()) {
            Ok(_) => Some(Ok(Value::null())),
            Err(e) => Some(Err(format!("append(\"{path}\"): {e}"))),
        },
        Err(e) => Some(Err(format!("append(\"{path}\"): {e}"))),
    }
}

// ── FS utilities ──────────────────────────────────────────────

fn file_exists(args: &[Value]) -> Option<Result<Value, String>> {
    let path = match str_arg(args, 0, "exists") {
        Ok(s) => s,
        Err(e) => return Some(Err(e)),
    };
    Some(Ok(Value::bool_(std::path::Path::new(&path).exists())))
}

fn file_remove(args: &[Value]) -> Option<Result<Value, String>> {
    let path = match str_arg(args, 0, "remove") {
        Ok(s) => s,
        Err(e) => return Some(Err(e)),
    };
    match std::fs::remove_file(&path) {
        Ok(_) => Some(Ok(Value::null())),
        Err(e) => Some(Err(format!("remove(\"{path}\"): {e}"))),
    }
}

fn file_copy(args: &[Value]) -> Option<Result<Value, String>> {
    let src = match str_arg(args, 0, "copy") {
        Ok(s) => s,
        Err(e) => return Some(Err(e)),
    };
    let dst = match str_arg(args, 1, "copy") {
        Ok(s) => s,
        Err(e) => return Some(Err(e)),
    };
    match std::fs::copy(&src, &dst) {
        Ok(_) => Some(Ok(Value::null())),
        Err(e) => Some(Err(format!("copy(\"{src}\", \"{dst}\"): {e}"))),
    }
}

fn file_rename(args: &[Value]) -> Option<Result<Value, String>> {
    let src = match str_arg(args, 0, "rename") {
        Ok(s) => s,
        Err(e) => return Some(Err(e)),
    };
    let dst = match str_arg(args, 1, "rename") {
        Ok(s) => s,
        Err(e) => return Some(Err(e)),
    };
    match std::fs::rename(&src, &dst) {
        Ok(_) => Some(Ok(Value::null())),
        Err(e) => Some(Err(format!("rename(\"{src}\", \"{dst}\"): {e}"))),
    }
}

fn file_mkdir(args: &[Value]) -> Option<Result<Value, String>> {
    let path = match str_arg(args, 0, "mkdir") {
        Ok(s) => s,
        Err(e) => return Some(Err(e)),
    };
    match std::fs::create_dir_all(&path) {
        Ok(_) => Some(Ok(Value::null())),
        Err(e) => Some(Err(format!("mkdir(\"{path}\"): {e}"))),
    }
}

fn file_rmdir(args: &[Value]) -> Option<Result<Value, String>> {
    let path = match str_arg(args, 0, "rmdir") {
        Ok(s) => s,
        Err(e) => return Some(Err(e)),
    };
    match std::fs::remove_dir_all(&path) {
        Ok(_) => Some(Ok(Value::null())),
        Err(e) => Some(Err(format!("rmdir(\"{path}\"): {e}"))),
    }
}

fn file_list(args: &[Value]) -> Option<Result<Value, String>> {
    let path = match str_arg(args, 0, "list") {
        Ok(s) => s,
        Err(e) => return Some(Err(e)),
    };
    match std::fs::read_dir(&path) {
        Ok(entries) => {
            let mut names: Vec<Value> = entries
                .flatten()
                .map(|e| Value::str(e.file_name().to_string_lossy()))
                .collect();
            names.sort_by(|a, b| {
                a.as_str_val()
                    .unwrap_or("")
                    .cmp(b.as_str_val().unwrap_or(""))
            });
            Some(Ok(Value::list(names)))
        }
        Err(e) => Some(Err(format!("list(\"{path}\"): {e}"))),
    }
}

fn file_stat(args: &[Value]) -> Option<Result<Value, String>> {
    let path = match str_arg(args, 0, "stat") {
        Ok(s) => s,
        Err(e) => return Some(Err(e)),
    };
    let p = std::path::Path::new(&path);

    // symlink_metadata does NOT follow symlinks → is_symlink() is accurate.
    let is_symlink = std::fs::symlink_metadata(p)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false);

    match std::fs::metadata(p) {
        Ok(meta) => {
            let modified = meta
                .modified()
                .ok()
                .map(|t| {
                    let dt: DateTime<Utc> = t.into();
                    dt.format("%Y-%m-%dT%H:%M:%SZ").to_string()
                })
                .unwrap_or_default();

            let name = p
                .file_name()
                .map(|n| n.to_string_lossy().to_string())
                .unwrap_or_default();
            let ext = p
                .extension()
                .map(|e| format!(".{}", e.to_string_lossy()))
                .unwrap_or_default();

            let mut map: HashMap<Arc<str>, Value> = HashMap::new();
            map.insert(Arc::from("path"), Value::str(&path));
            map.insert(Arc::from("name"), Value::str(&name));
            map.insert(Arc::from("extension"), Value::str(&ext));
            map.insert(Arc::from("size"), Value::number(meta.len() as f64));
            map.insert(Arc::from("modified"), Value::str(&modified));
            map.insert(Arc::from("is_file"), Value::bool_(meta.is_file()));
            map.insert(Arc::from("is_dir"), Value::bool_(meta.is_dir()));
            map.insert(Arc::from("is_symlink"), Value::bool_(is_symlink));

            Some(Ok(Value::map(map)))
        }
        Err(e) => Some(Err(format!("stat(\"{path}\"): {e}"))),
    }
}
