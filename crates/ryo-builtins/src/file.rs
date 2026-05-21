use chrono::{DateTime, Utc};
use memchr::memchr;
use ryo_value::protocol::FileOpenMode;
use ryo_value::value::{ByteSource, GcCell, ResourceDef, ResourceKind, RyoBytes, Value};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::ops::Range;
use std::sync::{Arc, Mutex};

#[cfg(unix)]
use std::os::fd::AsRawFd;

// ── Internal handle ───────────────────────────────────────────

enum FileHandle {
    Reader {
        file: Arc<std::fs::File>,
        mmap: Option<Arc<memmap2::Mmap>>,
        reader: BufReader<std::fs::File>,
    },
    Writer(std::fs::File),
}

const DEFAULT_READ_CHUNK_SIZE: usize = 64 * 1024;
const MAX_READ_CHUNK_SIZE: usize = 64 * 1024 * 1024;
const RANDOM_ACCESS_SCAN_CHUNK_SIZE: usize = 64 * 1024;

struct FileSliceBytes {
    file: Arc<std::fs::File>,
    offset: u64,
    len: usize,
}

impl FileSliceBytes {
    #[inline]
    fn new(file: Arc<std::fs::File>, offset: u64, len: usize) -> Self {
        Self { file, offset, len }
    }
}

impl ByteSource for FileSliceBytes {
    #[inline]
    fn len(&self) -> usize {
        self.len
    }

    fn read_exact_at(&self, offset: usize, mut dst: &mut [u8]) -> Result<(), String> {
        if offset > self.len || dst.len() > self.len - offset {
            return Err(format!(
                "file-backed bytes read out of bounds: {}..{} > len {}",
                offset,
                offset.saturating_add(dst.len()),
                self.len
            ));
        }

        let mut cursor = self.offset + offset as u64;
        while !dst.is_empty() {
            let n = read_some_at(self.file.as_ref(), cursor, dst)
                .map_err(|e| format!("file-backed bytes read failed: {e}"))?;
            if n == 0 {
                return Err("file-backed bytes read failed: unexpected EOF".into());
            }
            cursor += n as u64;
            let (_, rest) = dst.split_at_mut(n);
            dst = rest;
        }

        Ok(())
    }

    #[inline]
    fn slice(&self, range: Range<usize>) -> Arc<dyn ByteSource> {
        assert!(
            range.start <= range.end,
            "file-backed bytes slice start {} exceeds end {}",
            range.start,
            range.end
        );
        assert!(
            range.end <= self.len,
            "file-backed bytes slice out of bounds: end {} > len {}",
            range.end,
            self.len
        );

        Arc::new(Self::new(
            Arc::clone(&self.file),
            self.offset + range.start as u64,
            range.end - range.start,
        ))
    }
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
        "__file_partitions" => file_partitions(args),
        "__file_partitions_delimited" => file_partitions_delimited(args),
        "__file_read_partition" => file_read_partition(args),

        "__file_drop_partition" => file_drop_partition(args),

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
        Some(FileHandle::Reader { reader, .. }) => Some(f(reader)),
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
        use std::io::Seek;
        let mut cloned = file.try_clone()?;
        cloned.seek(std::io::SeekFrom::Start(offset))?;
        cloned.read(buf)
    }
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
            Ok(f) => {
                let file = Arc::new(f.try_clone().unwrap());
                let mmap = unsafe { memmap2::Mmap::map(file.as_ref()) }.ok().map(Arc::new);
                FileHandle::Reader {
                    file,
                    mmap,
                    reader: BufReader::new(f),
                }
            }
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

    // Cache the file size at open time so callers never need to re-stat.
    let file_size: u64 = match &handle {
        FileHandle::Reader { file, .. } => file.metadata().map(|m| m.len()).unwrap_or(0),
        FileHandle::Writer(_) => 0,
    };

    let mut fields = HashMap::new();
    fields.insert(Arc::from("path"), Value::str(&path));
    fields.insert(Arc::from("mode"), Value::str(&mode));
    fields.insert(Arc::from("size"), Value::number(file_size as f64));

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
        Some(FileHandle::Reader { file, reader, .. }) => {
            if let Err(err) = wait_for_reader_ready(file) {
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
        Some(FileHandle::Reader { file, reader, .. }) => {
            if let Err(err) = wait_for_reader_ready(file) {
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
    let file = {
        let mut lock = res.handle.lock().unwrap();
        // Closed handle == treat as EOF so the stream loop breaks cleanly.
        let any = match lock.as_mut() {
            Some(a) => a,
            None => return Some(Ok(Value::null())),
        };
        match any.downcast_mut::<FileHandle>() {
            Some(FileHandle::Reader { file, .. }) => Arc::clone(file),
            _ => return Some(Err("__file_read_at: file not opened in read mode".into())),
        }
    };

    let mmap = match map_file(file.as_ref(), "__file_read_at") {
        Ok(m) => m,
        Err(e) => return Some(Err(e)),
    };
    let map_len = mmap.len();
    let start = (start_at as usize).min(map_len);
    let end = (end_at as usize).min(map_len);
    if end <= start {
        return Some(Ok(Value::null()));
    }

    let len = end - start;
    let ptr = unsafe { mmap.as_ptr().add(start) };
    Some(Ok(Value::bytes(RyoBytes::MmapSlice { mmap, ptr, len })))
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
            Some(FileHandle::Reader { file, .. }) => {
                let file = Arc::clone(file);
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

    let mmap = match map_file(file.as_ref(), "__file_read_chunk_at") {
        Ok(m) => m,
        Err(e) => return Some(Err(e)),
    };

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

    Some(Ok(Value::bytes(RyoBytes::MmapSlice {
        mmap: Arc::clone(&mmap),
        ptr: unsafe { mmap.as_ptr().add(start as usize) },
        len: (end - start) as usize,
    })))
}

#[cfg(unix)]
fn wait_for_reader_ready(file: &std::fs::File) -> Result<(), String> {
    let fd = file.as_raw_fd();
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
    match std::fs::File::open(&path) {
        Ok(f) => match unsafe { memmap2::Mmap::map(&f) } {
            Ok(m) => Some(Ok(Value::bytes(Arc::new(m)))),
            // Fall back to a plain heap read if mmap is unavailable (e.g. non-regular file).
            Err(_) => match std::fs::read(&path) {
                Ok(bytes) => Some(Ok(Value::bytes(bytes))),
                Err(e) => Some(Err(format!("read_bytes(\"{path}\"): {e}"))),
            },
        },
        Err(e) => Some(Err(format!("read_bytes(\"{path}\"): {e}"))),
    }
}

fn file_write_bytes(args: &[Value]) -> Option<Result<Value, String>> {
    let path = match str_arg(args, 0, "write_bytes") {
        Ok(s) => s,
        Err(e) => return Some(Err(e)),
    };
    let b = match args.get(1).and_then(|v| v.as_bytes_buf()) {
        Some(b) => b,
        None => {
            return Some(Err(
                "write_bytes: second argument must be a bytes value".into()
            ));
        }
    };
    match std::fs::write(&path, b.as_ref()) {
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

// ── __file_partitions ─────────────────────────────────────────
//
// Partition a file into nominal byte regions.
//
// Arguments:
//   args[0]  File resource (read mode)
//   args[1]  chunk_size - partition size in bytes (number)
//
// Each returned map: { offset, end, size, index }
fn file_partitions(args: &[Value]) -> Option<Result<Value, String>> {
    let chunk_size = match args.get(1).and_then(|v| v.as_number()) {
        Some(n) if n.is_finite() && n > 0.0 && n <= MAX_READ_CHUNK_SIZE as f64 => n as u64,
        Some(n) if n.is_finite() && n > MAX_READ_CHUNK_SIZE as f64 => {
            return Some(Err(format!(
                "__file_partitions: chunk_size must be <= {MAX_READ_CHUNK_SIZE} bytes"
            )));
        }
        _ => {
            return Some(Err(
                "__file_partitions: chunk_size must be a positive number".into(),
            ));
        }
    };

    let res = match args.first().and_then(|v| v.as_resource()) {
        Some(r) => r,
        None => return Some(Err("__file_partitions: expects a File resource".into())),
    };

    let size_from_fields: Option<u64> = {
        let fields = res.fields.lock().unwrap();
        fields
            .get("size")
            .and_then(|v| v.as_number())
            .filter(|&n| n > 0.0)
            .map(|n| n as u64)
    };

    let file_len = {
        let mut lock = res.handle.lock().unwrap();
        let any = match lock.as_mut() {
            Some(a) => a,
            None => return Some(Ok(Value::list(vec![]))),
        };
        match any.downcast_mut::<FileHandle>() {
            Some(FileHandle::Reader { file, .. }) => {
                size_from_fields.unwrap_or_else(|| file.metadata().map(|m| m.len()).unwrap_or(0))
            }
            _ => {
                return Some(Err("__file_partitions: file not opened in read mode".into()));
            }
        }
    };

    if file_len == 0 {
        return Some(Ok(Value::list(vec![])));
    }

    let estimated = (file_len.saturating_add(chunk_size - 1) / chunk_size) as usize;
    let mut out: Vec<Value> = Vec::with_capacity(estimated);

    let mut offset = 0_u64;
    let mut index = 0_usize;

    while offset < file_len {
        let end = offset.saturating_add(chunk_size).min(file_len);

        let mut map: HashMap<Arc<str>, Value> = HashMap::new();
        map.insert(Arc::from("offset"), Value::number(offset as f64));
        map.insert(Arc::from("end"), Value::number(end as f64));
        map.insert(Arc::from("size"), Value::number((end - offset) as f64));
        map.insert(Arc::from("index"), Value::number(index as f64));
        out.push(Value::map(map));

        offset = end;
        index += 1;
    }

    Some(Ok(Value::list(out)))
}

// ── __file_partitions_delimited ───────────────────────────────
//
// Partition a file into delimiter-aligned byte regions.
//
// Arguments:
//   args[0]  File resource (read mode)
//   args[1]  chunk_size  – nominal partition size in bytes (number)
//   args[2]  delimiter   – boundary byte 0..255 (number, e.g. 10 for '\n')
//
// Each returned map: { offset, end, size, index }
// The `size` field is accurate — partitions tile the file exactly with no
// overlap.  The algorithm is equivalent to PartitionUnit::DelimiterByte from
// the 1BRC reference implementation: nominal boundaries are extended forward
// until the delimiter byte is found so no record is split across partitions.
fn file_partitions_delimited(args: &[Value]) -> Option<Result<Value, String>> {
    let chunk_size = match args.get(1).and_then(|v| v.as_number()) {
        Some(n) if n.is_finite() && n > 0.0 && n <= MAX_READ_CHUNK_SIZE as f64 => n as u64,
        Some(n) if n.is_finite() && n > MAX_READ_CHUNK_SIZE as f64 => {
            return Some(Err(format!(
                "__file_partitions_delimited: chunk_size must be <= {MAX_READ_CHUNK_SIZE} bytes"
            )));
        }
        _ => {
            return Some(Err(
                "__file_partitions_delimited: chunk_size must be a positive number".into(),
            ));
        }
    };

    let delimiter = match args.get(2).and_then(|v| v.as_number()) {
        Some(n) if n.is_finite() && n.fract() == 0.0 && (0.0..=255.0).contains(&n) => n as u8,
        _ => {
            return Some(Err(
                "__file_partitions_delimited: delimiter must be a byte value 0..255".into(),
            ));
        }
    };

    let res = match args.first().and_then(|v| v.as_resource()) {
        Some(r) => r,
        None => {
            return Some(Err(
                "__file_partitions_delimited: expects a File resource".into()
            ));
        }
    };

    // File size was stored at open time — read from ResourceDef fields (no
    // extra syscall).  Falls back to metadata() if the field is absent.
    let size_from_fields: Option<u64> = {
        let fields = res.fields.lock().unwrap();
        fields
            .get("size")
            .and_then(|v| v.as_number())
            .filter(|&n| n > 0.0)
            .map(|n| n as u64)
    };

    // Clone the raw file fd — use pread without disturbing the BufReader cursor.
    let (file, file_len) = {
        let mut lock = res.handle.lock().unwrap();
        let any = match lock.as_mut() {
            Some(a) => a,
            None => return Some(Ok(Value::list(vec![]))),
        };
        match any.downcast_mut::<FileHandle>() {
            Some(FileHandle::Reader { file, .. }) => {
                let file = Arc::clone(file);
                let file_len = size_from_fields
                    .unwrap_or_else(|| file.metadata().map(|m| m.len()).unwrap_or(0));
                (file, file_len)
            }
            _ => {
                return Some(Err(
                    "__file_partitions_delimited: file not opened in read mode".into(),
                ));
            }
        }
    };

    if file_len == 0 {
        return Some(Ok(Value::list(vec![])));
    }

    let estimated = (file_len.saturating_add(chunk_size - 1) / chunk_size) as usize;
    let mut out: Vec<Value> = Vec::with_capacity(estimated);

    let mut offset = 0_u64;
    let mut index = 0_usize;

    while offset < file_len {
        let nominal_end = offset.saturating_add(chunk_size).min(file_len);

        // If nominal_end is already at EOF there is nothing to scan.
        // Otherwise scan from nominal_end-1 so that a delimiter landing
        // exactly on nominal_end is included in THIS partition, not the next.
        let end = if nominal_end >= file_len {
            file_len
        } else {
            let scan_from = nominal_end.saturating_sub(1);
            match find_byte_at_or_after(&file, scan_from, delimiter, file_len) {
                Ok(Some(pos)) => pos + 1, // include the delimiter byte
                Ok(None) => file_len,
                Err(e) => return Some(Err(e)),
            }
        };

        let mut map: HashMap<Arc<str>, Value> = HashMap::new();
        map.insert(Arc::from("offset"), Value::number(offset as f64));
        map.insert(Arc::from("end"), Value::number(end as f64));
        map.insert(Arc::from("size"), Value::number((end - offset) as f64));
        map.insert(Arc::from("index"), Value::number(index as f64));
        out.push(Value::map(map));

        offset = end;
        index += 1;
    }

    Some(Ok(Value::list(out)))
}

fn map_file(file: &std::fs::File, fn_name: &str) -> Result<Arc<memmap2::Mmap>, String> {
    unsafe { memmap2::Mmap::map(file) }
        .map(Arc::new)
        .map_err(|e| format!("{fn_name}: mmap failed: {e}"))
}

fn extract_partition_bounds(
    args: &[Value],
    fn_name: &str,
) -> Option<Result<(u64, u64, Option<Arc<std::fs::File>>, Option<Arc<memmap2::Mmap>>, u64), String>>
{
    let offset = match args.get(1).and_then(|v| v.as_number()) {
        Some(n) if n.is_finite() && n >= 0.0 => n as u64,
        _ => {
            return Some(Err(format!(
                "{fn_name}: offset must be a non-negative number"
            )));
        }
    };

    let end = match args.get(2).and_then(|v| v.as_number()) {
        Some(n) if n.is_finite() && n >= 0.0 => n as u64,
        _ => {
            return Some(Err(format!("{fn_name}: end must be a non-negative number")));
        }
    };

    if end <= offset {
        return Some(Ok((offset, end, None, None, 0)));
    }

    let res = match args.first().and_then(|v| v.as_resource()) {
        Some(r) => r,
        None => {
            return Some(Err(format!("{fn_name}: expects a File resource")));
        }
    };

    let (file, mmap, file_len) = {
        let mut lock = res.handle.lock().unwrap();
        let any = match lock.as_mut() {
            Some(a) => a,
            None => return Some(Ok((offset, end, None, None, 0))),
        };
        match any.downcast_mut::<FileHandle>() {
            Some(FileHandle::Reader { file, mmap, .. }) => {
                let file = Arc::clone(file);
                let mmap = mmap.as_ref().map(Arc::clone);
                let file_len = match file.metadata() {
                    Ok(meta) => meta.len(),
                    Err(e) => return Some(Err(format!("{fn_name}: metadata failed: {e}"))),
                };
                (file, mmap, file_len)
            }
            _ => {
                return Some(Err(format!("{fn_name}: file not opened in read mode")));
            }
        }
    };

    Some(Ok((offset, end.min(file_len), Some(file), mmap, file_len)))
}

// ── __file_read_partition ─────────────────────────────────────────────────
//
// Virtual read of a pre-computed partition descriptor.
//
// Arguments:
//   args[0]  File resource (read mode)
//   args[1]  offset  – start byte (inclusive, number)
//   args[2]  end     – end byte   (exclusive, number)
//
// Unlike chunk_at there is no boundary scanning, no cursor advancement, and
// no eager buffer allocation. The returned bytes value reads from the file via
// random-access windows when byte methods inspect it.
fn file_read_partition(args: &[Value]) -> Option<Result<Value, String>> {
    if crate::is_cancelled() {
        return Some(Err("__CLIENT_CLOSED__".into()));
    }

    let (offset, end, file, mmap, file_len) =
        match extract_partition_bounds(args, "__file_read_partition")? {
            Ok(values) => values,
            Err(e) => return Some(Err(e)),
        };

    if end <= offset || offset >= file_len {
        return Some(Ok(Value::null()));
    }

    let file = match file {
        Some(file) => file,
        None => return Some(Ok(Value::null())),
    };

    if let Some(mmap) = mmap {
        let start = offset as usize;
        let len = (end - offset) as usize;
        return Some(Ok(Value::bytes(RyoBytes::MmapSlice {
            mmap: Arc::clone(&mmap),
            ptr: unsafe { mmap.as_ptr().add(start) },
            len,
        })));
    }

    let source = FileSliceBytes::new(file, offset, (end - offset) as usize);
    Some(Ok(Value::bytes(RyoBytes::virtual_bytes(Arc::new(source)))))
}

fn file_drop_partition(args: &[Value]) -> Option<Result<Value, String>> {
    if crate::is_cancelled() {
        return Some(Err("__CLIENT_CLOSED__".into()));
    }

    match extract_partition_bounds(args, "__file_drop_partition")? {
        Ok(_) => {}
        Err(e) => return Some(Err(e)),
    }

    Some(Ok(Value::null()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn field_number(value: &Value, field: &str) -> f64 {
        let map = value.as_map().expect("partition map");
        map.get(field)
            .and_then(Value::as_number)
            .unwrap_or_else(|| panic!("missing numeric field {field}"))
    }

    #[test]
    fn file_partitions_returns_nominal_ranges() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("parts.txt");
        std::fs::write(&path, b"0123456789").expect("write fixture");
        let path = path.to_string_lossy().into_owned();

        let handle = call("__file_open", &[Value::str(&path), Value::str("r")])
            .expect("file_open dispatch")
            .expect("file_open ok");
        let partitions = call("__file_partitions", &[handle, Value::number(4.0)])
            .expect("file_partitions dispatch")
            .expect("file_partitions ok");

        let list = partitions.as_list().expect("partition list");
        assert_eq!(list.len(), 3);

        assert_eq!(field_number(&list[0], "offset"), 0.0);
        assert_eq!(field_number(&list[0], "end"), 4.0);
        assert_eq!(field_number(&list[0], "size"), 4.0);
        assert_eq!(field_number(&list[0], "index"), 0.0);

        assert_eq!(field_number(&list[1], "offset"), 4.0);
        assert_eq!(field_number(&list[1], "end"), 8.0);
        assert_eq!(field_number(&list[1], "size"), 4.0);
        assert_eq!(field_number(&list[1], "index"), 1.0);

        assert_eq!(field_number(&list[2], "offset"), 8.0);
        assert_eq!(field_number(&list[2], "end"), 10.0);
        assert_eq!(field_number(&list[2], "size"), 2.0);
        assert_eq!(field_number(&list[2], "index"), 2.0);
    }

    #[test]
    fn file_read_partition_returns_file_backed_bytes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("full.txt");
        std::fs::write(&path, b"alpha\nbeta\n").expect("write fixture");
        let path = path.to_string_lossy().into_owned();

        let handle = call("__file_open", &[Value::str(&path), Value::str("r")])
            .expect("file_open dispatch")
            .expect("file_open ok");
        let bytes = call(
            "__file_read_partition",
            &[handle, Value::number(0.0), Value::number(11.0)],
        )
        .expect("file_read_partition dispatch")
        .expect("file_read_partition ok");

        let bytes = bytes.as_bytes_buf().expect("bytes result");
        assert!(bytes.is_file_backed());
        assert!(matches!(bytes, RyoBytes::MmapSlice { .. }));
        assert_eq!(bytes.as_ref(), b"alpha\nbeta\n");
        assert_eq!(bytes.index_of_byte(b'\n', 0).expect("index_of"), Some(5));
    }
}
