use chrono::{DateTime, Utc};
use memchr::memchr;
use ryo_value::protocol::FileOpenMode;
use ryo_value::value::{GcCell, ResourceDef, ResourceKind, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Seek, Write};
use std::sync::{Arc, Mutex};

#[cfg(unix)]
use std::os::fd::AsRawFd;

// ── Internal handle ───────────────────────────────────────────

enum FileHandle {
    Reader(BufReader<std::fs::File>),
    Writer(std::fs::File),
}

const DEFAULT_READ_CHUNK_SIZE: usize = 64 * 1024;
const MAX_READ_CHUNK_SIZE: usize = 64 * 1024 * 1024;
const RANDOM_ACCESS_SCAN_CHUNK_SIZE: usize = 64 * 1024;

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
        "__file_read_chunk" => file_read_chunk(args),
        "__file_read_at" => file_read_at(args),
        "__file_read_chunk_at" => file_read_chunk_at(args),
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

fn read_some_at(file: &std::fs::File, offset: u64, buf: &mut [u8]) -> std::io::Result<usize> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileExt;
        return file.read_at(buf, offset);
    }

    #[cfg(windows)]
    {
        use std::os::windows::fs::FileExt;
        return file.seek_read(buf, offset);
    }

    #[cfg(not(any(unix, windows)))]
    {
        let mut cloned = file.try_clone()?;
        cloned.seek(std::io::SeekFrom::Start(offset))?;
        cloned.read(buf)
    }
}

fn read_exact_at(file: &std::fs::File, start: u64, buf: &mut [u8]) -> std::io::Result<()> {
    let mut read = 0usize;
    while read < buf.len() {
        let n = read_some_at(file, start + read as u64, &mut buf[read..])?;
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "unexpected EOF",
            ));
        }
        read += n;
    }
    Ok(())
}

fn find_byte_at_or_after(
    file: &std::fs::File,
    start: u64,
    needle: u8,
    file_len: u64,
) -> Result<Option<u64>, String> {
    let mut offset = start;
    let mut scratch = [0u8; RANDOM_ACCESS_SCAN_CHUNK_SIZE];

    while offset < file_len {
        if crate::is_cancelled() {
            return Err("__CLIENT_CLOSED__".into());
        }

        let remaining = (file_len - offset) as usize;
        let to_read = remaining.min(scratch.len());
        let n = read_some_at(file, offset, &mut scratch[..to_read])
            .map_err(|e| format!("__file_read_chunk_at: read failed: {e}"))?;

        if n == 0 {
            break;
        }

        if let Some(pos) = memchr(needle, &scratch[..n]) {
            return Ok(Some(offset + pos as u64));
        }

        offset += n as u64;
    }

    Ok(None)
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
    if crate::is_cancelled() {
        return Some(Err("__CLIENT_CLOSED__".into()));
    }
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
            if let Err(err) = wait_for_reader_ready(reader) {
                return Some(Err(err));
            }
            let mut line = String::new();
            match reader.read_line(&mut line) {
                Ok(0) => Some(Ok(Value::null())), // EOF
                Ok(_) => Some(Ok(Value::str(line))),
                Err(e) => Some(Err(format!("__file_read_line: {e}"))),
            }
        }
        _ => Some(Err("__file_read_line: file not opened in read mode".into())),
    }
}

fn file_read_chunk(args: &[Value]) -> Option<Result<Value, String>> {
    if crate::is_cancelled() {
        return Some(Err("__CLIENT_CLOSED__".into()));
    }

    let chunk_size = match args.get(1).and_then(|v| v.as_number()) {
        Some(n) if n.is_finite() && n > 0.0 && n <= MAX_READ_CHUNK_SIZE as f64 => n as usize,
        Some(n) if n.is_finite() && n > MAX_READ_CHUNK_SIZE as f64 => {
            return Some(Err(format!(
                "__file_read_chunk: chunk size must be <= {MAX_READ_CHUNK_SIZE} bytes"
            )));
        }
        Some(_) => {
            return Some(Err(
                "__file_read_chunk: second argument must be a positive number".into(),
            ));
        }
        None => DEFAULT_READ_CHUNK_SIZE,
    };

    if chunk_size == 0 {
        return Some(Err(
            "__file_read_chunk: chunk size is too small after conversion".into(),
        ));
    }

    let stop_byte = match args.get(2) {
        Some(v) if v.is_null() => None,
        Some(v) => match v.as_number() {
            Some(n) if n.is_finite() && n.fract() == 0.0 && (0.0..=255.0).contains(&n) => {
                Some(n as u8)
            }
            _ => {
                return Some(Err(
                    "__file_read_chunk: third argument must be a byte number in the range 0..255"
                        .into(),
                ));
            }
        },
        None => None,
    };

    let res = match args.first().and_then(|v| v.as_resource()) {
        Some(r) => r,
        None => return Some(Err("__file_read_chunk: expects a File resource".into())),
    };
    let mut lock = res.handle.lock().unwrap();
    let any = match lock.as_mut() {
        Some(a) => a,
        None => return Some(Ok(Value::null())),
    };

    match any.downcast_mut::<FileHandle>() {
        Some(FileHandle::Reader(reader)) => {
            if let Err(err) = wait_for_reader_ready(reader) {
                return Some(Err(err));
            }
            let mut chunk = Vec::with_capacity(chunk_size);

            let initial_read = {
                let mut limited = reader.take(chunk_size as u64);
                limited.read_to_end(&mut chunk)
            };

            match initial_read {
                Ok(0) => Some(Ok(Value::null())),
                Ok(_) => {
                    if let Some(stop) = stop_byte {
                        let reached_target = chunk.len() >= chunk_size;
                        let ends_on_stop = chunk.last().copied() == Some(stop);
                        if reached_target && !ends_on_stop {
                            if let Err(e) = reader.read_until(stop, &mut chunk) {
                                return Some(Err(format!("__file_read_chunk: {e}")));
                            }
                        }
                    }
                    Some(Ok(Value::bytes(chunk)))
                }
                Err(e) => Some(Err(format!("__file_read_chunk: {e}"))),
            }
        }
        _ => Some(Err("__file_read_chunk: file not opened in read mode".into())),
    }
}

fn file_read_at(args: &[Value]) -> Option<Result<Value, String>> {
    if crate::is_cancelled() {
        return Some(Err("__CLIENT_CLOSED__".into()));
    }
    let res = match args.first().and_then(|v| v.as_resource()) {
        Some(r) => r,
        None => return Some(Err("__file_read_at: expects a File resource".into())),
    };

    let start_at = match args.get(1).and_then(|v| v.as_number()) {
        Some(n) if n >= 0.0 => n as u64,
        _ => {
            return Some(Err(
                "__file_read_at: second argument must be a non-negative number".into(),
            ));
        }
    };

    let end_at = match args.get(2).and_then(|v| v.as_number()) {
        Some(n) if n >= 0.0 => n as u64,
        _ => {
            return Some(Err(
                "__file_read_at: third argument must be a non-negative number".into(),
            ));
        }
    };
    let mut lock = res.handle.lock().unwrap();
    // Closed handle == treat as EOF so the stream loop breaks cleanly.
    let any = match lock.as_mut() {
        Some(a) => a,
        None => return Some(Ok(Value::null())),
    };
    match any.downcast_mut::<FileHandle>() {
        Some(FileHandle::Reader(reader)) => {
            if let Err(err) = wait_for_reader_ready(reader) {
                return Some(Err(err));
            }

            let mut handle = reader.get_ref();
            if let Err(e) = handle.seek(std::io::SeekFrom::Start(start_at)) {
                return Some(Err(format!("__file_read_at: seek failed: {e}")));
            }
            let to_read = end_at.saturating_sub(start_at);
            let mut buf = vec![0; to_read as usize];
            if let Err(e) = handle.read_exact(&mut buf) {
                return Some(Err(format!("__file_read_at: read failed: {e}")));
            }
            Some(Ok(Value::bytes(buf)))
        }
        _ => Some(Err("__file_read_at: file not opened in read mode".into())),
    }
}

fn file_read_chunk_at(args: &[Value]) -> Option<Result<Value, String>> {
    if crate::is_cancelled() {
        return Some(Err("__CLIENT_CLOSED__".into()));
    }

    let offset = match args.get(1).and_then(|v| v.as_number()) {
        Some(n) if n.is_finite() && n >= 0.0 => n as u64,
        _ => {
            return Some(Err(
                "__file_read_chunk_at: second argument must be a non-negative number".into(),
            ));
        }
    };

    let chunk_size = match args.get(2).and_then(|v| v.as_number()) {
        Some(n) if n.is_finite() && n > 0.0 && n <= MAX_READ_CHUNK_SIZE as f64 => n as usize,
        Some(n) if n.is_finite() && n > MAX_READ_CHUNK_SIZE as f64 => {
            return Some(Err(format!(
                "__file_read_chunk_at: chunk size must be <= {MAX_READ_CHUNK_SIZE} bytes"
            )));
        }
        Some(_) => {
            return Some(Err(
                "__file_read_chunk_at: third argument must be a positive number".into(),
            ));
        }
        None => DEFAULT_READ_CHUNK_SIZE,
    };

    let stop_byte = match args.get(3) {
        Some(v) if v.is_null() => None,
        Some(v) => match v.as_number() {
            Some(n) if n.is_finite() && n.fract() == 0.0 && (0.0..=255.0).contains(&n) => {
                Some(n as u8)
            }
            _ => {
                return Some(Err(
                    "__file_read_chunk_at: fourth argument must be a byte number in the range 0..255"
                        .into(),
                ));
            }
        },
        None => None,
    };

    let res = match args.first().and_then(|v| v.as_resource()) {
        Some(r) => r,
        None => return Some(Err("__file_read_chunk_at: expects a File resource".into())),
    };

    let (file, file_len) = {
        let mut lock = res.handle.lock().unwrap();
        let any = match lock.as_mut() {
            Some(a) => a,
            None => return Some(Ok(Value::null())),
        };

        match any.downcast_mut::<FileHandle>() {
            Some(FileHandle::Reader(reader)) => {
                let file = match reader.get_ref().try_clone() {
                    Ok(file) => file,
                    Err(e) => {
                        return Some(Err(format!("__file_read_chunk_at: clone failed: {e}")));
                    }
                };
                let file_len = match file.metadata() {
                    Ok(meta) => meta.len(),
                    Err(e) => {
                        return Some(Err(format!("__file_read_chunk_at: metadata failed: {e}")));
                    }
                };
                (file, file_len)
            }
            _ => {
                return Some(Err(
                    "__file_read_chunk_at: file not opened in read mode".into()
                ));
            }
        }
    };

    if offset >= file_len {
        return Some(Ok(Value::null()));
    }

    let mut start = offset;
    if offset != 0 {
        if let Some(stop) = stop_byte {
            start = match find_byte_at_or_after(&file, offset, stop, file_len) {
                Ok(Some(pos)) => pos.saturating_add(1),
                Ok(None) => return Some(Ok(Value::null())),
                Err(e) => return Some(Err(e)),
            };
            if start >= file_len {
                return Some(Ok(Value::null()));
            }
        }
    }

    let mut end = offset.saturating_add(chunk_size as u64).min(file_len);
    if end < start {
        end = start;
    }

    if let Some(stop) = stop_byte {
        if end < file_len {
            end = match find_byte_at_or_after(&file, end, stop, file_len) {
                Ok(Some(pos)) => pos.saturating_add(1),
                Ok(None) => file_len,
                Err(e) => return Some(Err(e)),
            };
        }
    }

    if end <= start {
        return Some(Ok(Value::null()));
    }

    let mut chunk = vec![0; (end - start) as usize];
    match read_exact_at(&file, start, &mut chunk) {
        Ok(()) => Some(Ok(Value::bytes(chunk))),
        Err(e) => Some(Err(format!("__file_read_chunk_at: read failed: {e}"))),
    }
}

#[cfg(unix)]
fn wait_for_reader_ready(reader: &BufReader<std::fs::File>) -> Result<(), String> {
    if !reader.buffer().is_empty() {
        return Ok(());
    }

    let fd = reader.get_ref().as_raw_fd();
    loop {
        if crate::is_cancelled() {
            return Err("__CLIENT_CLOSED__".into());
        }

        let mut fds = libc::pollfd {
            fd,
            events: libc::POLLIN | libc::POLLHUP | libc::POLLERR,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&mut fds, 1, 25) };
        if rc > 0 {
            return Ok(());
        }
        if rc == 0 {
            continue;
        }
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::Interrupted {
            continue;
        }
        return Err(format!("__file_read_line: poll failed: {err}"));
    }
}

#[cfg(not(unix))]
fn wait_for_reader_ready(_reader: &BufReader<std::fs::File>) -> Result<(), String> {
    if crate::is_cancelled() {
        Err("__CLIENT_CLOSED__".into())
    } else {
        Ok(())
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
