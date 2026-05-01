/// Multipart/form-data parser for file upload support.
///
/// Parses `multipart/form-data` bodies into a list of [`MultipartPart`] values.
/// Handles filename sanitization, content-type sniffing, per-file size limits,
/// and temp file management.
use std::collections::HashMap;
use std::io::Write;
use std::sync::Arc;

use crate::compiler::ast::{
    UPLOAD_DEFAULT_MAX_FIELDS, UPLOAD_DEFAULT_MAX_FIELD_SIZE, UPLOAD_DEFAULT_MAX_FILES,
    UPLOAD_DEFAULT_MAX_FILE_SIZE, UPLOAD_DEFAULT_MAX_TOTAL_SIZE, UPLOAD_SPILL_THRESHOLD,
    UploadConfig,
};
use crate::runtime::value::{UploadData, UploadSource, Value};

/// A parsed multipart part — either a file or a text field.
#[derive(Debug, Clone)]
pub struct MultipartPart {
    /// The field name from the form.
    pub field_name: String,
    /// Original filename (unsanitized) — `None` for text fields.
    pub raw_filename: Option<String>,
    /// Sanitized filename — `None` for text fields.
    pub filename: Option<String>,
    /// Client-declared content-type.
    pub content_type: Option<String>,
    /// Detected content-type from sniffing.
    pub detected_type: Option<String>,
    /// Whether this part is a file upload.
    pub is_file: bool,
    /// Raw bytes of the part body.
    pub data: Vec<u8>,
}

/// Parsed result of a multipart/form-data body.
#[derive(Debug)]
pub struct MultipartResult {
    /// File parts as upload values.
    pub files: HashMap<Arc<str>, Vec<Value>>,
    /// Text field parts.
    pub form: HashMap<Arc<str>, Value>,
    /// All parts in order (for `req.parts`).
    pub parts: Vec<MultipartPart>,
}

/// Error from multipart parsing.
#[derive(Debug)]
pub struct MultipartError {
    pub status: u16,
    pub error: String,
    pub field: Option<String>,
}

impl MultipartError {
    fn bad_request(error: &str) -> Self {
        Self {
            status: 400,
            error: error.to_string(),
            field: None,
        }
    }

    fn too_large(error: &str) -> Self {
        Self {
            status: 413,
            error: error.to_string(),
            field: None,
        }
    }

    fn too_large_field(error: &str, field: &str) -> Self {
        Self {
            status: 413,
            error: error.to_string(),
            field: Some(field.to_string()),
        }
    }

    fn bad_request_field(error: &str, field: &str) -> Self {
        Self {
            status: 400,
            error: error.to_string(),
            field: Some(field.to_string()),
        }
    }

    /// Serialize as JSON error body.
    pub fn to_json(&self) -> String {
        if let Some(field) = &self.field {
            format!(
                r#"{{"error":"{}","field":"{}"}}"#,
                self.error,
                field.replace('"', r#"\""#)
            )
        } else {
            format!(r#"{{"error":"{}"}}"#, self.error)
        }
    }
}

/// Extract boundary from Content-Type header.
pub fn extract_boundary(content_type: &str) -> Option<String> {
    // Content-Type: multipart/form-data; boundary=----WebKitFormBoundary...
    let ct = content_type.to_ascii_lowercase();
    if !ct.starts_with("multipart/form-data") {
        return None;
    }
    for part in content_type.split(';') {
        let trimmed = part.trim();
        if let Some(val) = trimmed
            .strip_prefix("boundary=")
            .or_else(|| trimmed.strip_prefix("boundary ="))
        {
            let val = val.trim();
            // Remove quotes if present
            let val = val
                .strip_prefix('"')
                .and_then(|v| v.strip_suffix('"'))
                .unwrap_or(val);
            if val.is_empty() {
                return None;
            }
            return Some(val.to_string());
        }
    }
    None
}

/// Check if content type is multipart/form-data.
pub fn is_multipart(content_type: Option<&str>) -> bool {
    content_type
        .map(|ct| ct.to_ascii_lowercase().starts_with("multipart/form-data"))
        .unwrap_or(false)
}

/// Parse a multipart/form-data body.
pub fn parse_multipart(
    body: &[u8],
    boundary: &str,
    config: Option<&UploadConfig>,
) -> Result<MultipartResult, MultipartError> {
    let delimiter = format!("--{}", boundary);
    let end_delimiter = format!("--{}--", boundary);

    // Defaults from spec §6 — also applied when the route omits `upload { ... }`
    // entirely (roadmap #64). Every request has a file/field/size cap.
    let max_files = config
        .and_then(|c| c.max_files)
        .unwrap_or(UPLOAD_DEFAULT_MAX_FILES);
    let max_file_size = config
        .and_then(|c| c.max_file_size)
        .unwrap_or(UPLOAD_DEFAULT_MAX_FILE_SIZE);
    let max_total_size = config
        .and_then(|c| c.max_total_size)
        .unwrap_or(UPLOAD_DEFAULT_MAX_TOTAL_SIZE);
    let max_fields = UPLOAD_DEFAULT_MAX_FIELDS;
    let max_field_size = UPLOAD_DEFAULT_MAX_FIELD_SIZE;

    let parts = split_multipart_parts(body, &delimiter, &end_delimiter)?;

    let mut file_count = 0usize;
    let mut field_count = 0usize;
    let mut total_file_size = 0usize;
    let mut files: HashMap<Arc<str>, Vec<Value>> = HashMap::new();
    let mut form: HashMap<Arc<str>, Value> = HashMap::new();
    let mut all_parts = Vec::new();

    for part_bytes in parts {
        let parsed = parse_part(&part_bytes)?;

        if parsed.is_file {
            file_count += 1;
            if file_count > max_files {
                return Err(MultipartError::bad_request("too_many_files"));
            }

            if parsed.data.len() > max_file_size {
                return Err(MultipartError::too_large_field(
                    "file_too_large",
                    &parsed.field_name,
                ));
            }

            total_file_size += parsed.data.len();
            if total_file_size > max_total_size {
                return Err(MultipartError::too_large("body_too_large"));
            }

            // Check allowed_types
            if let Some(config) = config {
                if let Some(allowed) = &config.allowed_types {
                    let ct = parsed
                        .content_type
                        .as_deref()
                        .unwrap_or("application/octet-stream");
                    if !type_matches_list(ct, allowed) {
                        return Err(MultipartError::bad_request_field(
                            "unsupported_type",
                            &parsed.field_name,
                        ));
                    }
                }
                if let Some(rejected) = &config.reject_types {
                    let ct = parsed
                        .content_type
                        .as_deref()
                        .unwrap_or("application/octet-stream");
                    if type_matches_list(ct, rejected) {
                        return Err(MultipartError::bad_request_field(
                            "unsupported_type",
                            &parsed.field_name,
                        ));
                    }
                }
                if let Some(allowed_exts) = &config.allowed_exts {
                    let filename = parsed.filename.as_deref().unwrap_or("");
                    if !filename.is_empty() {
                        let ext = filename.rfind('.').map(|i| &filename[i..]).unwrap_or("");
                        if !allowed_exts.iter().any(|e| e.eq_ignore_ascii_case(ext)) {
                            return Err(MultipartError::bad_request_field(
                                "unsupported_ext",
                                &parsed.field_name,
                            ));
                        }
                    }
                }
            }

            // Content-type sniffing: compare declared vs detected family
            let detected = sniff_content_type(&parsed.data);
            let declared = parsed
                .content_type
                .as_deref()
                .unwrap_or("application/octet-stream");

            // If allowed_types is set and sniffed family differs, reject
            if config.and_then(|c| c.allowed_types.as_ref()).is_some() {
                let declared_family = mime_family(declared);
                let detected_family = mime_family(&detected);
                if declared_family != detected_family && detected_family != "application" {
                    return Err(MultipartError::bad_request_field(
                        "unsupported_type",
                        &parsed.field_name,
                    ));
                }
            }

            // Spill large parts to a temp file (O(1) memory for downstream ops);
            // keep small parts in memory for the fast path.  The payload bytes
            // are still in `parsed.data` here because the current parser is
            // vector-based; the move to tempfile-backed source means all
            // later reads (save, hash, stream) go through a bounded buffer.
            let size = parsed.data.len();
            let temp_dir_hint = config.and_then(|c| c.temp_dir.as_deref());
            let source = if size >= UPLOAD_SPILL_THRESHOLD {
                match spill_to_tempfile(&parsed.data, temp_dir_hint) {
                    Ok(src) => src,
                    Err(_) => {
                        return Err(MultipartError {
                            status: 500,
                            error: "upload_spill_failed".into(),
                            field: Some(parsed.field_name.clone()),
                        });
                    }
                }
            } else {
                UploadSource::InMemory(Arc::new(parsed.data.clone()))
            };

            let upload = UploadData {
                filename: parsed
                    .filename
                    .clone()
                    .unwrap_or_else(|| "unnamed".to_string()),
                raw_filename: parsed.raw_filename.clone(),
                content_type: declared.to_string(),
                detected_type: Some(detected),
                size,
                source,
                field_name: parsed.field_name.clone(),
                is_fixture: false,
            };

            let key = Arc::<str>::from(parsed.field_name.as_str());
            files.entry(key).or_default().push(Value::upload(upload));
        } else {
            // Text field — also bounded, so a hostile client can't stream
            // megabytes of `name="x"` text fields inside the body budget.
            field_count += 1;
            if field_count > max_fields {
                return Err(MultipartError::bad_request("too_many_fields"));
            }
            if parsed.data.len() > max_field_size {
                return Err(MultipartError::too_large_field(
                    "field_too_large",
                    &parsed.field_name,
                ));
            }
            let text = String::from_utf8_lossy(&parsed.data).to_string();
            let key = Arc::<str>::from(parsed.field_name.as_str());
            form.insert(key, Value::str(&text));
        }

        all_parts.push(parsed);
    }

    Ok(MultipartResult {
        files,
        form,
        parts: all_parts,
    })
}

/// Check if a content-type matches any entry in a list (supports wildcards like `image/*`).
fn type_matches_list(content_type: &str, list: &[String]) -> bool {
    let ct_lower = content_type.to_ascii_lowercase();
    for pattern in list {
        let pat = pattern.to_ascii_lowercase();
        if pat == ct_lower {
            return true;
        }
        // Support wildcard: "image/*" matches "image/png"
        if let Some(prefix) = pat.strip_suffix("/*") {
            if ct_lower.starts_with(prefix) && ct_lower.as_bytes().get(prefix.len()) == Some(&b'/')
            {
                return true;
            }
        }
    }
    false
}

/// Extract the top-level MIME family (e.g. "image" from "image/png").
fn mime_family(content_type: &str) -> &str {
    content_type.split('/').next().unwrap_or("application")
}

/// Sniff content type from the first 512 bytes (magic number detection).
fn sniff_content_type(data: &[u8]) -> String {
    let head: &[u8] = if data.len() >= 512 {
        &data[..512]
    } else {
        data
    };

    // PNG: 89 50 4E 47
    if head.len() >= 4 && head[..4] == [0x89, 0x50, 0x4E, 0x47] {
        return "image/png".into();
    }
    // JPEG: FF D8 FF
    if head.len() >= 3 && head[..3] == [0xFF, 0xD8, 0xFF] {
        return "image/jpeg".into();
    }
    // GIF: GIF87a or GIF89a
    if head.len() >= 6 && (head[..6] == *b"GIF87a" || head[..6] == *b"GIF89a") {
        return "image/gif".into();
    }
    // WebP: RIFF....WEBP
    if head.len() >= 12 && head[..4] == *b"RIFF" && head[8..12] == *b"WEBP" {
        return "image/webp".into();
    }
    // PDF: %PDF
    if head.len() >= 4 && head[..4] == *b"%PDF" {
        return "application/pdf".into();
    }
    // ZIP/DOCX/XLSX/etc: PK\x03\x04
    if head.len() >= 4 && head[..4] == [0x50, 0x4B, 0x03, 0x04] {
        return "application/zip".into();
    }
    // BMP: BM
    if head.len() >= 2 && head[..2] == *b"BM" {
        return "image/bmp".into();
    }
    // TIFF: II or MM
    if head.len() >= 4
        && ((head[..2] == *b"II" && head[2] == 42 && head[3] == 0)
            || (head[..2] == *b"MM" && head[2] == 0 && head[3] == 42))
    {
        return "image/tiff".into();
    }
    // SVG (text-based, check for XML/svg tags)
    if let Ok(text) = std::str::from_utf8(head) {
        let trimmed = text.trim_start();
        if trimmed.starts_with("<?xml") || trimmed.starts_with("<svg") {
            return "image/svg+xml".into();
        }
    }

    // Default fallback
    "application/octet-stream".into()
}

/// Split body into parts based on multipart boundary.
fn split_multipart_parts(
    body: &[u8],
    delimiter: &str,
    end_delimiter: &str,
) -> Result<Vec<Vec<u8>>, MultipartError> {
    let delim_bytes = delimiter.as_bytes();
    let end_delim_bytes = end_delimiter.as_bytes();

    let mut parts = Vec::new();
    let mut pos = 0;

    // Skip preamble: find first delimiter
    match find_bytes(body, delim_bytes, pos) {
        Some(start) => {
            pos = start + delim_bytes.len();
            // Skip CRLF or LF after delimiter
            pos = skip_line_ending(body, pos);
        }
        None => {
            return Err(MultipartError::bad_request("malformed_multipart"));
        }
    }

    loop {
        // Check for end delimiter
        if pos + end_delim_bytes.len() <= body.len() {
            let window = &body[pos..];
            if window.starts_with(end_delim_bytes) {
                break;
            }
        }

        // Find next delimiter
        match find_bytes(body, delim_bytes, pos) {
            Some(next_start) => {
                // Part body is from pos to next_start, minus trailing CRLF
                let mut end = next_start;
                // Remove trailing \r\n or \n before the delimiter
                if end >= 2 && body[end - 2] == b'\r' && body[end - 1] == b'\n' {
                    end -= 2;
                } else if end >= 1 && body[end - 1] == b'\n' {
                    end -= 1;
                }
                parts.push(body[pos..end].to_vec());
                pos = next_start + delim_bytes.len();
                // Check if this is the end delimiter
                if pos + 2 <= body.len() && body[pos..pos + 2] == *b"--" {
                    break;
                }
                pos = skip_line_ending(body, pos);
            }
            None => {
                // No more delimiters — take rest (excluding end delimiter)
                if pos < body.len() {
                    parts.push(body[pos..].to_vec());
                }
                break;
            }
        }
    }

    Ok(parts)
}

/// Find needle in haystack starting from offset.
fn find_bytes(haystack: &[u8], needle: &[u8], offset: usize) -> Option<usize> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    let end = haystack.len() - needle.len() + 1;
    for i in offset..end {
        if haystack[i..i + needle.len()] == *needle {
            return Some(i);
        }
    }
    None
}

/// Skip \r\n or \n at position.
fn skip_line_ending(data: &[u8], pos: usize) -> usize {
    if pos < data.len() && data[pos] == b'\r' && pos + 1 < data.len() && data[pos + 1] == b'\n' {
        pos + 2
    } else if pos < data.len() && data[pos] == b'\n' {
        pos + 1
    } else {
        pos
    }
}

/// Parse a single multipart part (headers + body).
fn parse_part(data: &[u8]) -> Result<MultipartPart, MultipartError> {
    // Find end of headers (blank line: \r\n\r\n or \n\n)
    let (header_end, body_start) =
        find_header_end(data).ok_or_else(|| MultipartError::bad_request("malformed_multipart"))?;

    let header_bytes = &data[..header_end];
    let body = data[body_start..].to_vec();

    let headers_str = String::from_utf8_lossy(header_bytes);
    let mut field_name = String::new();
    let mut raw_filename: Option<String> = None;
    let mut content_type: Option<String> = None;

    for line in headers_str.lines() {
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("content-disposition:") {
            let value = &line["content-disposition:".len()..];
            field_name = extract_header_param(value, "name").unwrap_or_default();
            raw_filename = extract_header_param(value, "filename");
        } else if lower.starts_with("content-type:") {
            content_type = Some(line["content-type:".len()..].trim().to_string());
        }
    }

    let is_file = raw_filename.is_some();
    let filename = raw_filename.as_deref().map(sanitize_filename);

    Ok(MultipartPart {
        field_name,
        raw_filename,
        filename,
        content_type,
        detected_type: None, // filled by caller
        is_file,
        data: body,
    })
}

/// Find the end of HTTP headers in multipart part data.
fn find_header_end(data: &[u8]) -> Option<(usize, usize)> {
    // Look for \r\n\r\n
    for i in 0..data.len().saturating_sub(3) {
        if data[i] == b'\r' && data[i + 1] == b'\n' && data[i + 2] == b'\r' && data[i + 3] == b'\n'
        {
            return Some((i, i + 4));
        }
    }
    // Look for \n\n
    for i in 0..data.len().saturating_sub(1) {
        if data[i] == b'\n' && data[i + 1] == b'\n' {
            return Some((i, i + 2));
        }
    }
    None
}

/// Extract a named parameter from a Content-Disposition header value.
fn extract_header_param(header_value: &str, param_name: &str) -> Option<String> {
    let search = format!("{}=", param_name);
    let lower = header_value.to_ascii_lowercase();
    let start = lower.find(&search)?;
    let value_start = start + search.len();
    let rest = &header_value[value_start..];

    if rest.starts_with('"') {
        // Quoted value
        let inner = &rest[1..];
        let end = inner.find('"').unwrap_or(inner.len());
        Some(inner[..end].to_string())
    } else {
        // Unquoted value — ends at ; or end of string
        let end = rest.find(';').unwrap_or(rest.len());
        Some(rest[..end].trim().to_string())
    }
}

/// Sanitize a filename per spec §7.2:
/// - Strip path separators (`/`, `\`), null bytes, and control chars.
/// - Collapse to basename (no directory traversal).
/// - Truncate to 255 bytes.
/// - Empty → "unnamed".
pub fn sanitize_filename(raw: &str) -> String {
    // Take basename only — strip directory components
    let basename = raw.rsplit(|c| c == '/' || c == '\\').next().unwrap_or(raw);

    // Remove null bytes and control characters
    let cleaned: String = basename
        .chars()
        .filter(|c| !c.is_control() && *c != '\0')
        .collect();

    // Truncate to 255 bytes (UTF-8 safe)
    let truncated = if cleaned.len() > 255 {
        let mut end = 255;
        while end > 0 && !cleaned.is_char_boundary(end) {
            end -= 1;
        }
        &cleaned[..end]
    } else {
        &cleaned
    };

    if truncated.is_empty() {
        "unnamed".to_string()
    } else {
        truncated.to_string()
    }
}

/// Write the part payload to a fresh named temp file and return an
/// `UploadSource::TempFile` backed by it.  The temp file is unlinked when
/// the last `Arc<NamedTempFile>` clone is dropped.
fn spill_to_tempfile(data: &[u8], temp_dir: Option<&str>) -> std::io::Result<UploadSource> {
    let mut builder = tempfile::Builder::new();
    builder.prefix("ryo-upload-").suffix(".part");
    let ntf = match temp_dir {
        Some(dir) => builder.tempfile_in(dir)?,
        None => builder.tempfile()?,
    };
    {
        let file = ntf.as_file();
        let mut file_ref: &std::fs::File = file;
        file_ref.write_all(data)?;
        file_ref.flush()?;
    }
    // Restrict temp file permissions to owner-only on Unix (0600).
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(meta) = ntf.as_file().metadata() {
            let mut perms = meta.permissions();
            perms.set_mode(0o600);
            let _ = std::fs::set_permissions(ntf.path(), perms);
        }
    }
    Ok(UploadSource::TempFile(Arc::new(ntf)))
}

/// Convert multipart result into a Value map suitable for `req.files`.
pub fn files_to_value(files: &HashMap<Arc<str>, Vec<Value>>) -> Value {
    let mut map = HashMap::new();
    for (key, uploads) in files {
        map.insert(key.clone(), Value::list(uploads.clone()));
    }
    Value::map(map)
}

/// Convert multipart text fields into a Value map suitable for `req.form`.
pub fn form_to_value(form: &HashMap<Arc<str>, Value>) -> Value {
    let mut map = HashMap::new();
    for (key, val) in form {
        map.insert(key.clone(), val.clone());
    }
    Value::map(map)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_extract_boundary() {
        let ct = "multipart/form-data; boundary=----WebKitFormBoundaryXYZ";
        assert_eq!(
            extract_boundary(ct),
            Some("----WebKitFormBoundaryXYZ".to_string())
        );

        let ct2 = "multipart/form-data; boundary=\"abc123\"";
        assert_eq!(extract_boundary(ct2), Some("abc123".to_string()));

        assert_eq!(extract_boundary("application/json"), None);
    }

    #[test]
    fn test_sanitize_filename() {
        assert_eq!(sanitize_filename("photo.png"), "photo.png");
        assert_eq!(sanitize_filename("../../../etc/passwd"), "passwd");
        assert_eq!(sanitize_filename("C:\\Users\\evil\\file.exe"), "file.exe");
        assert_eq!(sanitize_filename(""), "unnamed");
        assert_eq!(sanitize_filename("\0\x01\x02"), "unnamed");
        assert_eq!(sanitize_filename("normal/subdir/file.txt"), "file.txt");
    }

    #[test]
    fn test_sniff_content_type() {
        assert_eq!(
            sniff_content_type(&[0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A]),
            "image/png"
        );
        assert_eq!(sniff_content_type(&[0xFF, 0xD8, 0xFF, 0xE0]), "image/jpeg");
        assert_eq!(sniff_content_type(b"%PDF-1.4"), "application/pdf");
        assert_eq!(
            sniff_content_type(b"hello world"),
            "application/octet-stream"
        );
    }

    #[test]
    fn test_parse_simple_multipart() {
        let boundary = "----boundary";
        let body = format!(
            "------boundary\r\nContent-Disposition: form-data; name=\"title\"\r\n\r\nHello\r\n------boundary\r\nContent-Disposition: form-data; name=\"file\"; filename=\"test.txt\"\r\nContent-Type: text/plain\r\n\r\nfile content\r\n------boundary--\r\n"
        );

        let result = parse_multipart(body.as_bytes(), boundary, None).unwrap();
        assert_eq!(result.form.len(), 1);
        assert!(result.form.contains_key("title"));
        assert_eq!(result.files.len(), 1);
        assert!(result.files.contains_key("file"));

        let file_list = &result.files[&Arc::<str>::from("file")];
        assert_eq!(file_list.len(), 1);
        let upload = file_list[0].as_upload().unwrap();
        assert_eq!(upload.filename, "test.txt");
        assert_eq!(upload.content_type, "text/plain");
        assert_eq!(upload.source.read_all().unwrap(), b"file content");
    }

    #[test]
    fn test_type_matches_list() {
        assert!(type_matches_list("image/png", &["image/*".to_string()]));
        assert!(type_matches_list("image/png", &["image/png".to_string()]));
        assert!(!type_matches_list("text/plain", &["image/*".to_string()]));
    }

    /// Parts under `UPLOAD_SPILL_THRESHOLD` stay in memory; no temp file is created.
    #[test]
    fn small_part_stays_in_memory() {
        let boundary = "----b";
        let body = "------b\r\nContent-Disposition: form-data; name=\"f\"; filename=\"tiny.txt\"\r\nContent-Type: text/plain\r\n\r\nhi\r\n------b--\r\n";
        let res = parse_multipart(body.as_bytes(), boundary, None).unwrap();
        let upload = res.files[&Arc::<str>::from("f")][0].as_upload().unwrap();
        assert!(matches!(upload.source, UploadSource::InMemory(_)));
        assert!(upload.temp_path().is_none());
    }

    /// Parts at or above the spill threshold are written to a temp file on disk.
    #[test]
    fn large_part_spills_to_tempfile() {
        let boundary = "----b";
        // Build a 300 KiB body — spills at 256 KiB.
        let big = "A".repeat(300 * 1024);
        let body = format!(
            "------b\r\nContent-Disposition: form-data; name=\"f\"; filename=\"big.bin\"\r\nContent-Type: application/octet-stream\r\n\r\n{big}\r\n------b--\r\n"
        );
        let res = parse_multipart(body.as_bytes(), boundary, None).unwrap();
        let upload = res.files[&Arc::<str>::from("f")][0].as_upload().unwrap();
        match &upload.source {
            UploadSource::TempFile(ntf) => {
                assert!(ntf.path().exists(), "temp file should exist on disk");
                assert_eq!(upload.size, 300 * 1024);
            }
            UploadSource::InMemory(_) => panic!("expected spill to temp file"),
        }
        // Streaming read from the temp file yields the original bytes.
        assert_eq!(upload.source.read_all().unwrap().len(), 300 * 1024);
    }

    /// Dropping the last clone of an upload should unlink the temp file.
    #[test]
    fn tempfile_unlinks_on_last_drop() {
        let big = vec![b'x'; 300 * 1024];
        let src = spill_to_tempfile(&big, None).unwrap();
        let path = match &src {
            UploadSource::TempFile(ntf) => ntf.path().to_path_buf(),
            _ => panic!("expected TempFile variant"),
        };
        assert!(path.exists());
        drop(src);
        assert!(!path.exists(), "temp file must be unlinked on drop");
    }
}
