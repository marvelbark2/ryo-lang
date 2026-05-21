use ryo_value::protocol::{StorageDriver, UploadHashAlgorithm};

use super::{Executor, RuntimeControl, Value};

impl Executor {
    /// Dispatch method calls on an Upload value.
    ///
    /// Streaming-first: `save`, `save_to`, `hash`, `stream` all use bounded
    /// chunk reads (see `UPLOAD_CHUNK_SIZE_DEFAULT`). Materializing methods
    /// (`read_text`, `bytes`) refuse payloads above `max_materialize_size`
    /// (default 4 MiB, overridable per call).
    pub(super) async fn dispatch_upload_method(
        upload: &ryo_value::value::UploadData,
        method: &str,
        args: &[Value],
    ) -> Result<Value, RuntimeControl> {
        use ryo_compiler::ast::UPLOAD_MAX_MATERIALIZE_SIZE_DEFAULT;

        fn arg_limit(args: &[Value]) -> Option<usize> {
            args.first().and_then(|v| v.as_number()).map(|n| n as usize)
        }

        fn check_materialize(size: usize, args: &[Value]) -> Result<(), RuntimeControl> {
            let limit = arg_limit(args).unwrap_or(UPLOAD_MAX_MATERIALIZE_SIZE_DEFAULT);
            if size > limit {
                return Err(RuntimeControl::Error(format!(
                    "upload.too_large_to_materialize: payload is {size} bytes, limit is {limit}. \
                     Use upload.save(), upload.save_to(), upload.stream(), or pass a larger \
                     `limit` argument."
                )));
            }
            Ok(())
        }

        match method {
            "filename" => Ok(Value::str(&upload.filename)),
            "raw_filename" => Ok(upload
                .raw_filename
                .as_deref()
                .map_or(Value::null(), Value::str)),
            "content_type" => Ok(Value::str(&upload.content_type)),
            "detected_type" => Ok(upload
                .detected_type
                .as_deref()
                .map_or(Value::null(), Value::str)),
            "size" => Ok(Value::number(upload.size as f64)),
            "field_name" => Ok(Value::str(&upload.field_name)),
            "temp_path" => Ok(upload
                .temp_path()
                .as_deref()
                .map_or(Value::null(), Value::str)),
            "bytes" => {
                check_materialize(upload.size, args)?;
                let buf = upload
                    .source
                    .read_all()
                    .map_err(|e| RuntimeControl::Error(format!("upload.bytes(): {e}")))?;
                Ok(Value::bytes(buf))
            }
            "read_text" => {
                check_materialize(upload.size, args)?;
                let buf = upload
                    .source
                    .read_all()
                    .map_err(|e| RuntimeControl::Error(format!("upload.read_text(): {e}")))?;
                match String::from_utf8(buf) {
                    Ok(s) => Ok(Value::str(&s)),
                    Err(e) => Err(RuntimeControl::Error(format!(
                        "upload.read_text(): not valid UTF-8: {e}"
                    ))),
                }
            }
            "save" => {
                let dest = args.first().and_then(|v| v.as_str_val()).ok_or_else(|| {
                    RuntimeControl::Error(
                        "upload.save() requires a destination path argument".into(),
                    )
                })?;
                let final_path = resolve_upload_dest(&dest, &upload.filename);

                stream_upload_to_path(upload, &final_path, "upload.save()")
                    .await
                    .map(|_| Value::str(&final_path.to_string_lossy()))
            }
            "save_to" => {
                let first = args.first().ok_or_else(|| {
                    RuntimeControl::Error(
                        "upload.save_to() requires a directory path or storage handle".into(),
                    )
                })?;
                if let Some(dir) = first.as_str_val() {
                    let dir_path = std::path::Path::new(&*dir);
                    tokio::fs::create_dir_all(dir_path)
                        .await
                        .map_err(|e| RuntimeControl::Error(format!("upload.save_to(): {e}")))?;
                    let final_path = dir_path.join(&upload.filename);
                    stream_upload_to_path(upload, &final_path, "upload.save_to()")
                        .await
                        .map(|_| Value::str(&final_path.to_string_lossy()))
                } else {
                    Err(RuntimeControl::Error(
                        "upload.save_to(): first arg must be a directory path (string). \
                         Storage-handle overload is not yet wired — use \
                         storage.write(key, upload.stream()) instead."
                            .into(),
                    ))
                }
            }
            "hash" => {
                use sha1::Sha1;
                use sha2::{Digest, Sha256};
                let algo_str = args
                    .first()
                    .and_then(|v| v.as_str_val())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| "sha256".to_string());
                let algo = UploadHashAlgorithm::parse(&algo_str).ok_or_else(|| {
                    RuntimeControl::Error(format!(
                        "upload.hash(): unsupported algorithm '{}'. Supported: {}",
                        algo_str,
                        UploadHashAlgorithm::supported_list()
                    ))
                })?;

                let mut reader = upload
                    .source
                    .reader()
                    .map_err(|e| RuntimeControl::Error(format!("upload.hash(): {e}")))?;
                let mut buf = [0u8; 8192];

                match algo {
                    UploadHashAlgorithm::Sha256 => {
                        use std::io::Read;
                        let mut hasher = Sha256::new();
                        loop {
                            let n = reader.read(&mut buf).map_err(|e| {
                                RuntimeControl::Error(format!("upload.hash(): {e}"))
                            })?;
                            if n == 0 {
                                break;
                            }
                            hasher.update(&buf[..n]);
                        }
                        Ok(Value::str(&hex::encode(hasher.finalize())))
                    }
                    UploadHashAlgorithm::Sha1 => {
                        use std::io::Read;
                        let mut hasher = Sha1::new();
                        loop {
                            let n = reader.read(&mut buf).map_err(|e| {
                                RuntimeControl::Error(format!("upload.hash(): {e}"))
                            })?;
                            if n == 0 {
                                break;
                            }
                            hasher.update(&buf[..n]);
                        }
                        Ok(Value::str(&hex::encode(hasher.finalize())))
                    }
                }
            }
            "stream" => build_upload_chunk_stream(upload),
            "open" => build_upload_file_handle(upload),
            "save_storage" => {
                let svc_arg = args.first().ok_or_else(|| {
                    RuntimeControl::Error(
                        "upload.save_storage() requires a storage handle (e.g. `storage` or \
                         `storage.uploads`) as the first argument"
                            .into(),
                    )
                })?;
                let res = svc_arg.as_resource().ok_or_else(|| {
                    RuntimeControl::Error(
                        "upload.save_storage(): first argument must be a storage handle".into(),
                    )
                })?;
                let (kind, config_name) = {
                    let fields = res.fields.lock().unwrap();
                    let kind = fields
                        .get("kind")
                        .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                        .unwrap_or_default();
                    let name = fields
                        .get("config_name")
                        .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                        .unwrap_or_else(|| "default".to_string());
                    (kind, name)
                };
                if kind != "storage" {
                    return Err(RuntimeControl::Error(format!(
                        "upload.save_storage(): expected a storage handle, got '{}' handle",
                        if kind.is_empty() { "<unknown>" } else { &kind }
                    )));
                }
                let key = args
                    .get(1)
                    .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                    .unwrap_or_else(|| upload.filename.clone());

                let svc =
                    ryo_value::config_registry::get(&kind, &config_name).ok_or_else(|| {
                        RuntimeControl::Error(format!(
                            "upload.save_storage(): storage '{config_name}' is not registered"
                        ))
                    })?;
                let driver_str = svc.driver().unwrap_or("local");
                let driver = StorageDriver::parse(driver_str).ok_or_else(|| {
                    RuntimeControl::Error(format!(
                        "upload.save_storage(): driver '{}' is not supported. Currently supported: local, s3, minio",
                        driver_str
                    ))
                })?;

                match driver {
                    StorageDriver::Local => {
                        let base_path = svc.get_str("path").unwrap_or("./storage").to_string();
                        let final_path = std::path::PathBuf::from(&base_path).join(&key);
                        stream_upload_to_path(upload, &final_path, "upload.save_storage()")
                            .await
                            .map(|_| Value::str(&key))
                    }
                    StorageDriver::S3 | StorageDriver::Minio => {
                        let buf = upload.source.read_all().map_err(|e| {
                            RuntimeControl::Error(format!("upload.save_storage(): {e}"))
                        })?;
                        ryo_storage::s3_storage::write_bytes(&svc, &key, buf)
                            .await
                            .map_err(RuntimeControl::Error)?;
                        Ok(Value::str(&key))
                    }
                    _ => Err(RuntimeControl::Error(format!(
                        "upload.save_storage(): driver '{}' is not supported. Currently supported: local, s3, minio",
                        driver_str
                    ))),
                }
            }
            other => Err(RuntimeControl::Error(format!(
                "upload has no method '{other}'. \
                 Available: filename, content_type, size, temp_path, bytes, read_text, \
                 save, save_to, save_storage, hash, stream, open"
            ))),
        }
    }
}

fn resolve_upload_dest(dest: &str, filename: &str) -> std::path::PathBuf {
    let dest_path = std::path::Path::new(dest);
    if dest_path.is_dir() {
        dest_path.join(filename)
    } else {
        dest_path.to_path_buf()
    }
}

async fn stream_upload_to_path(
    upload: &ryo_value::value::UploadData,
    final_path: &std::path::Path,
    ctx: &'static str,
) -> Result<u64, RuntimeControl> {
    if let Some(parent) = final_path.parent()
        && !parent.as_os_str().is_empty()
    {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| RuntimeControl::Error(format!("{ctx}: {e}")))?;
    }

    let source = upload.source.clone();
    let dest = final_path.to_path_buf();

    let bytes_written = tokio::task::spawn_blocking(move || -> std::io::Result<u64> {
        let mut reader = source.reader()?;
        let mut file = std::fs::File::create(&dest)?;
        let n = std::io::copy(&mut reader, &mut file)?;
        file.sync_all().ok();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o600));
        }
        Ok(n)
    })
    .await
    .map_err(|e| RuntimeControl::Error(format!("{ctx}: join error: {e}")))?
    .map_err(|e| RuntimeControl::Error(format!("{ctx}: {e}")))?;

    Ok(bytes_written)
}

fn build_upload_chunk_stream(
    upload: &ryo_value::value::UploadData,
) -> Result<Value, RuntimeControl> {
    use ryo_compiler::ast::{UPLOAD_CHUNK_SIZE_DEFAULT, UPLOAD_MAX_MATERIALIZE_SIZE_DEFAULT};
    use std::io::Read;

    if upload.size > UPLOAD_MAX_MATERIALIZE_SIZE_DEFAULT {
        return Err(RuntimeControl::Error(format!(
            "upload.stream(): payload is {} bytes, exceeds max_materialize_size ({}). \
             For larger files use upload.save_to(dir) or upload.hash() directly.",
            upload.size, UPLOAD_MAX_MATERIALIZE_SIZE_DEFAULT
        )));
    }

    let mut reader = upload
        .source
        .reader()
        .map_err(|e| RuntimeControl::Error(format!("upload.stream(): {e}")))?;
    let mut buf = vec![0u8; UPLOAD_CHUNK_SIZE_DEFAULT];
    let mut chunks: Vec<Value> = Vec::new();
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| RuntimeControl::Error(format!("upload.stream(): {e}")))?;
        if n == 0 {
            break;
        }
        chunks.push(Value::bytes_copy(&buf[..n]));
    }
    Ok(Value::list(chunks))
}

fn build_upload_file_handle(
    upload: &ryo_value::value::UploadData,
) -> Result<Value, RuntimeControl> {
    let path = upload.temp_path().ok_or_else(|| {
        RuntimeControl::Error(
            "upload.open(): this upload has no backing temp file (in-memory fixture). \
             Save it first with upload.save(path), then file.open(path)."
                .into(),
        )
    })?;

    let mut map: std::collections::HashMap<std::sync::Arc<str>, Value> =
        std::collections::HashMap::new();
    map.insert(std::sync::Arc::<str>::from("path"), Value::str(&path));
    map.insert(std::sync::Arc::<str>::from("mode"), Value::str("r"));
    map.insert(std::sync::Arc::<str>::from("handle"), Value::null());
    map.insert(std::sync::Arc::<str>::from("open"), Value::bool_(false));
    map.insert(
        std::sync::Arc::<str>::from("filename"),
        Value::str(&upload.filename),
    );
    map.insert(
        std::sync::Arc::<str>::from("size"),
        Value::number(upload.size as f64),
    );
    Ok(Value::map(map))
}
