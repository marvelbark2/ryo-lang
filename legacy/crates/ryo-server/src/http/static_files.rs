use bytes::Bytes;
use hyper::{Response, http::StatusCode};

use super::*;

/// Security (roadmap #60): reject traversal at the URL layer (`..`, `.`, `\`,
/// NUL, absolute segments) AND confirm that the resolved filesystem path
/// (after following symlinks) is contained in the canonicalized root. Either
/// check alone is insufficient — the string check stops obvious attacks
/// without touching disk; the canonicalization check stops symlink escapes
/// that URL-level scrubbing can't see.
pub fn try_serve_static(static_dirs: &[String], req_path: &str) -> Option<Response<HttpBody>> {
    for dir in static_dirs {
        let prefix = if dir.starts_with('/') {
            dir.as_str()
        } else {
            return None;
        };
        if !(req_path.starts_with(prefix)
            && (req_path.len() == prefix.len()
                || req_path.as_bytes().get(prefix.len()) == Some(&b'/')))
        {
            continue;
        }

        // Map URL path → relative filesystem path. Strip the matching prefix
        // (not just the leading "/") so that `static "/assets"` mapped to
        // `./assets` does not double-prefix.
        let fs_rel = req_path[1..].to_string();

        // URL-level defense: reject any obviously dangerous shape before we
        // touch the filesystem. This keeps disk I/O off the attack path.
        if !is_safe_url_path(&fs_rel) {
            return Some(text_response(StatusCode::FORBIDDEN, "Forbidden"));
        }

        // Resolve the canonical root once. If the configured directory does
        // not exist we treat this as 404 rather than leaking config state.
        let root_rel = &prefix[1..]; // "/public" → "public"
        let root_canon = match std::fs::canonicalize(root_rel) {
            Ok(p) => p,
            Err(_) => return Some(text_response(StatusCode::NOT_FOUND, "Not Found")),
        };

        // Resolve the requested file. canonicalize() follows symlinks, so the
        // containment check below catches "symlink inside root pointing out".
        let target_canon = match std::fs::canonicalize(std::path::Path::new(&fs_rel)) {
            Ok(p) => p,
            Err(_) => return Some(text_response(StatusCode::NOT_FOUND, "Not Found")),
        };

        // Containment: the resolved file must live under the resolved root.
        if !target_canon.starts_with(&root_canon) {
            return Some(text_response(StatusCode::FORBIDDEN, "Forbidden"));
        }

        let md = match std::fs::metadata(&target_canon) {
            Ok(m) => m,
            Err(_) => return Some(text_response(StatusCode::NOT_FOUND, "Not Found")),
        };
        if !md.is_file() {
            // Directory listings and special files (sockets, fifos) are not
            // served — an attacker can't turn a mounted device into content.
            return Some(text_response(StatusCode::NOT_FOUND, "Not Found"));
        }

        return match std::fs::read(&target_canon) {
            Ok(contents) => {
                let mime = guess_content_type(&fs_rel);
                let resp = Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", mime)
                    .body(full_body(Bytes::from(contents)))
                    .unwrap_or_else(|_| {
                        Response::new(full_body(Bytes::from("Internal Server Error")))
                    });
                Some(resp)
            }
            Err(_) => Some(text_response(StatusCode::NOT_FOUND, "Not Found")),
        };
    }
    None
}

/// Validate a relative URL→FS path before it touches disk.
///
/// Accepts `a/b/c.txt`; rejects `..`, `.`, empty segments, NUL bytes,
/// backslashes (Windows traversal), percent-encoded traversal, and any
/// absolute segment. This is a URL-level defense-in-depth; the caller must
/// still do a canonicalize + containment check to catch symlink escapes.
pub fn is_safe_url_path(rel: &str) -> bool {
    if rel.is_empty() {
        return false;
    }
    if rel.as_bytes().contains(&0) {
        return false;
    }
    if rel.contains('\\') {
        return false;
    }
    // `%2e%2e` / `%2E%2E` — don't rely on the OS to reject this.
    let lowered = rel.to_ascii_lowercase();
    if lowered.contains("%2e%2e") || lowered.contains("%2e.") || lowered.contains(".%2e") {
        return false;
    }
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return false;
        }
    }
    true
}

pub fn guess_content_type(path: &str) -> &'static str {
    if let Some(ext) = path.rsplit('.').next() {
        match ext {
            "html" | "htm" => "text/html; charset=utf-8",
            "css" => "text/css; charset=utf-8",
            "js" | "mjs" => "application/javascript; charset=utf-8",
            "json" => "application/json; charset=utf-8",
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "svg" => "image/svg+xml",
            "ico" => "image/x-icon",
            "woff" => "font/woff",
            "woff2" => "font/woff2",
            "ttf" => "font/ttf",
            "txt" => "text/plain; charset=utf-8",
            "xml" => "application/xml; charset=utf-8",
            "pdf" => "application/pdf",
            "wasm" => "application/wasm",
            _ => "application/octet-stream",
        }
    } else {
        "application/octet-stream"
    }
}
