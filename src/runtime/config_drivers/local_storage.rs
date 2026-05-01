//! Local filesystem storage driver for `config storage { driver: "local" }`.

use crate::runtime::value::Value;
use std::path::PathBuf;

fn resolve_path(base: &str, file_path: &str) -> PathBuf {
    let base = PathBuf::from(base);
    let resolved = base.join(file_path);

    // Security: prevent path traversal outside base directory
    match resolved.canonicalize() {
        Ok(canonical) => {
            if let Ok(base_canonical) = base.canonicalize() {
                if !canonical.starts_with(&base_canonical) {
                    // Fallback: return base + filename only (strip ..)
                    return base.join(PathBuf::from(file_path).file_name().unwrap_or_default());
                }
            }
            canonical
        }
        Err(_) => resolved, // File doesn't exist yet, can't canonicalize
    }
}

pub async fn read(base: &str, file_path: &str) -> Result<Value, String> {
    let path = resolve_path(base, file_path);
    match tokio::fs::read_to_string(&path).await {
        Ok(content) => Ok(Value::str(&content)),
        Err(e) => Err(format!("storage.read('{}') failed: {}", file_path, e)),
    }
}

pub async fn write(base: &str, file_path: &str, content: &str) -> Result<Value, String> {
    let path = resolve_path(base, file_path);
    // Create parent directories if needed
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("storage.write: failed to create directories: {}", e))?;
    }
    tokio::fs::write(&path, content)
        .await
        .map_err(|e| format!("storage.write('{}') failed: {}", file_path, e))?;
    Ok(Value::null())
}

pub async fn delete(base: &str, file_path: &str) -> Result<Value, String> {
    let path = resolve_path(base, file_path);
    match tokio::fs::remove_file(&path).await {
        Ok(()) => Ok(Value::bool_(true)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Value::bool_(false)),
        Err(e) => Err(format!("storage.delete('{}') failed: {}", file_path, e)),
    }
}

pub fn exists(base: &str, file_path: &str) -> bool {
    let path = resolve_path(base, file_path);
    path.exists()
}

pub async fn list(base: &str, dir_path: &str) -> Result<Value, String> {
    let path = resolve_path(base, dir_path);
    let mut entries = Vec::new();

    let mut rd = tokio::fs::read_dir(&path)
        .await
        .map_err(|e| format!("storage.list('{}') failed: {}", dir_path, e))?;

    while let Some(entry) = rd
        .next_entry()
        .await
        .map_err(|e| format!("storage.list: {}", e))?
    {
        if let Some(name) = entry.file_name().to_str() {
            entries.push(Value::str(name));
        }
    }

    Ok(Value::list(entries))
}

pub async fn write_stream(base: &str, file_path: &str) -> Result<tokio::fs::File, String> {
    let path = resolve_path(base, file_path);
    // Create parent directories if needed
    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| format!("storage.write_stream: failed to create directories: {}", e))?;
    }
    tokio::fs::File::create(&path)
        .await
        .map_err(|e| format!("storage.write_stream('{}') failed: {}", file_path, e))
}