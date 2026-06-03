use std::{collections::HashMap, sync::Arc};

use ryo_compiler::ast::{HttpMethod, Program, RouteDecl};

pub const ERR_INVALID_HOST: &str = "__400_HOST__";
pub const ERR_UNKNOWN_HOST: &str = "__404_UNKNOWN_HOST__";

// ── Radix trie for parameterized route matching ─────────────────────────────

/// A node in the radix trie used for parameterized route matching.
/// Each node corresponds to one path segment.
#[derive(Clone)]
struct TrieNode {
    /// Static segment children: "users" → child node.
    children: HashMap<String, TrieNode>,
    /// Parameterized child: `{id}` → (captured param name, child node).
    param_child: Option<(String, Box<TrieNode>)>,
    /// Wildcard child: `*` → catch-all that consumes all remaining segments.
    /// Lowest priority: static > param > wildcard.
    wildcard_child: Option<Box<TrieNode>>,
    /// Routes registered at this node (same method/path can exist on
    /// different virtual hosts).
    routes: Vec<Arc<RouteDecl>>,
}

impl TrieNode {
    fn new() -> Self {
        Self {
            children: HashMap::new(),
            param_child: None,
            wildcard_child: None,
            routes: Vec::new(),
        }
    }

    /// Insert a route at the given remaining path segments.
    fn insert(&mut self, segments: &[&str], route: Arc<RouteDecl>) {
        if segments.is_empty() {
            self.routes.push(route);
            return;
        }
        let seg = segments[0];
        let rest = &segments[1..];
        if seg == "*" {
            // Wildcard catch-all: consumes this segment and all that follow.
            // Any segments after `*` are intentionally ignored.
            self.wildcard_child
                .get_or_insert_with(|| Box::new(TrieNode::new()))
                .routes
                .push(route);
        } else if seg.starts_with('{') && seg.ends_with('}') {
            let param = seg[1..seg.len() - 1].to_string();
            let child = self
                .param_child
                .get_or_insert_with(|| (param.clone(), Box::new(TrieNode::new())));
            child.0 = param;
            child.1.insert(rest, route);
        } else {
            self.children
                .entry(seg.to_string())
                .or_insert_with(TrieNode::new)
                .insert(rest, route);
        }
    }

    /// Walk the trie with the given path segments, collecting params along the way.
    fn walk<'a>(
        &'a self,
        segments: &[&str],
        params: &mut Vec<(String, String)>,
    ) -> Option<&'a [Arc<RouteDecl>]> {
        if segments.is_empty() {
            return if self.routes.is_empty() {
                None
            } else {
                Some(self.routes.as_slice())
            };
        }
        let seg = segments[0];
        let rest = &segments[1..];

        // Static match has higher priority than param match.
        if let Some(child) = self.children.get(seg)
            && let Some(routes) = child.walk(rest, params)
        {
            return Some(routes);
        }
        // Try parameterized match.
        if let Some((param_name, child)) = &self.param_child {
            let mark = params.len();
            params.push((param_name.clone(), seg.to_string()));
            if let Some(routes) = child.walk(rest, params) {
                return Some(routes);
            }
            params.truncate(mark);
        }
        // Wildcard match (lowest priority): consume all remaining segments.
        if let Some(wc) = &self.wildcard_child
            && !wc.routes.is_empty() {
                // Capture the matched portion as the "*" param.
                params.push(("*".to_string(), segments.join("/")));
                return Some(wc.routes.as_slice());
            }
        None
    }
}

// ── Router ──────────────────────────────────────────────────────────────────

/// Matched route with extracted path parameters.
pub struct RouteMatch {
    pub route: Arc<RouteDecl>,
    /// Extracted path parameters in declaration order.
    pub params: Vec<(String, String)>,
}

#[derive(Clone)]
pub struct Router {
    // Two-level map: method → (path → route).
    // The inner HashMap<Arc<str>, _> supports .get(&str) via Arc<str>: Borrow<str>,
    // so lookups are zero-alloc.
    exact: HashMap<HttpMethod, HashMap<Arc<str>, Vec<Arc<RouteDecl>>>>,
    /// Per-method radix tries for parameterized routes — O(segments) lookup.
    /// Only populated when the program has parameterized routes.
    trie: HashMap<HttpMethod, TrieNode>,
    exact_hosts: Vec<String>,
    wildcard_hosts: Vec<String>,
    has_fallback: bool,
}

impl Router {
    pub fn compile(program: &Program) -> Self {
        let mut exact: HashMap<HttpMethod, HashMap<Arc<str>, Vec<Arc<RouteDecl>>>> = HashMap::new();
        let mut trie: HashMap<HttpMethod, TrieNode> = HashMap::new();

        let mut exact_hosts = Vec::new();
        let mut wildcard_hosts = Vec::new();
        let mut has_fallback = false;

        if !program.servers.is_empty() {
            for vs in &program.servers {
                if vs.fallback {
                    has_fallback = true;
                    continue;
                }
                for host in &vs.hosts {
                    if let Ok(normalized) = normalize_declared_host(host) {
                        if normalized.starts_with("*.") {
                            wildcard_hosts.push(normalized);
                        } else {
                            exact_hosts.push(normalized);
                        }
                    }
                }
            }
        } else {
            // Backward-compatible single-server mode.
            has_fallback = true;
        }

        for r in &program.server.routes {
            let arc = Arc::new(r.clone());
            if r.path.contains('{') || r.path.contains('*') {
                // Parameterized / wildcard route → put in trie only.
                let segments: Vec<&str> = r
                    .path
                    .trim_matches('/')
                    .split('/')
                    .filter(|s| !s.is_empty())
                    .collect();
                trie.entry(r.method)
                    .or_insert_with(TrieNode::new)
                    .insert(&segments, arc);
            } else {
                // Static route → put in exact map.
                exact
                    .entry(r.method)
                    .or_default()
                    .entry(Arc::<str>::from(r.path.as_str()))
                    .or_default()
                    .push(arc);
            }
        }

        Self {
            exact,
            trie,
            exact_hosts,
            wildcard_hosts,
            has_fallback,
        }
    }

    fn resolve_host_scope(&self, host_header: Option<&str>) -> Result<HostScope, &'static str> {
        let Some(host_header) = host_header else {
            return Ok(HostScope::Any);
        };

        let host = normalize_request_host(host_header).map_err(|_| ERR_INVALID_HOST)?;

        if self.exact_hosts.iter().any(|h| h == &host)
            || self
                .wildcard_hosts
                .iter()
                .any(|pat| wildcard_match_len(pat, &host).is_some())
        {
            return Ok(HostScope::Named(host));
        }

        if self.has_fallback {
            Ok(HostScope::Fallback)
        } else {
            Err(ERR_UNKNOWN_HOST)
        }
    }

    fn candidates_for(
        &self,
        method: HttpMethod,
        path: &str,
    ) -> Option<(&[Arc<RouteDecl>], Vec<(String, String)>)> {
        // 1. Exact match O(1).
        if let Some(by_path) = self.exact.get(&method)
            && let Some(routes) = by_path.get(path)
        {
            return Some((routes.as_slice(), Vec::new()));
        }
        // 2. Trie match O(path segments).
        if let Some(root) = self.trie.get(&method) {
            // Use a stack array for segments to avoid a heap alloc on every param route lookup.
            let mut seg_buf = [""; 16];
            let mut seg_len = 0;
            for s in path.trim_matches('/').split('/').filter(|s| !s.is_empty()) {
                if seg_len < 16 {
                    seg_buf[seg_len] = s;
                    seg_len += 1;
                }
            }
            let segments = &seg_buf[..seg_len];
            // Pre-allocate for typical 1-2 path params.
            let mut params = Vec::with_capacity(2);
            if let Some(routes) = root.walk(segments, &mut params) {
                return Some((routes, params));
            }
        }
        None
    }

    pub fn find_for_host(
        &self,
        method: HttpMethod,
        path: &str,
        host_header: Option<&str>,
    ) -> Result<Option<RouteMatch>, &'static str> {
        let Some((candidates, params)) = self.candidates_for(method, path) else {
            return Ok(None);
        };

        let scope = self.resolve_host_scope(host_header)?;

        let picked = match scope {
            HostScope::Any => candidates.first().cloned(),
            HostScope::Fallback => candidates.iter().find(|r| r.fallback_host).cloned(),
            HostScope::Named(host) => {
                let mut best: Option<(u8, usize, Arc<RouteDecl>)> = None;
                for route in candidates {
                    if route.fallback_host {
                        continue;
                    }
                    let score = score_host_match(route, &host);
                    let Some((tier, detail)) = score else {
                        continue;
                    };
                    match &best {
                        Some((bt, bd, _)) if (tier, detail) <= (*bt, *bd) => {}
                        _ => best = Some((tier, detail, route.clone())),
                    }
                }
                best.map(|(_, _, r)| r)
            }
        };

        Ok(picked.map(|route| RouteMatch { route, params }))
    }

    /// Find a route for the given method and path.
    /// Returns the matched route and any extracted path parameters.
    pub fn find(&self, method: HttpMethod, path: &str) -> Option<RouteMatch> {
        self.find_for_host(method, path, None).ok().flatten()
    }

    /// Legacy adapter: returns the route Arc for code that doesn't need params.
    /// Parameterized path params are still available via `find()`.
    pub fn find_exact(&self, method: HttpMethod, path: &str) -> Option<Arc<RouteDecl>> {
        self.find(method, path).map(|m| m.route)
    }
}

#[derive(Clone)]
enum HostScope {
    Any,
    Named(String),
    Fallback,
}

fn score_host_match(route: &RouteDecl, host: &str) -> Option<(u8, usize)> {
    let mut best: Option<(u8, usize)> = None;
    for raw in &route.host_targets {
        let Ok(target) = normalize_declared_host(raw) else {
            continue;
        };
        if target.starts_with("*.") {
            if let Some(suffix_len) = wildcard_match_len(&target, host) {
                let cand = (1u8, suffix_len);
                if best.map(|b| cand > b).unwrap_or(true) {
                    best = Some(cand);
                }
            }
        } else if target == host {
            let cand = (2u8, target.len());
            if best.map(|b| cand > b).unwrap_or(true) {
                best = Some(cand);
            }
        }
    }
    best
}

fn wildcard_match_len(pattern: &str, host: &str) -> Option<usize> {
    let suffix = pattern.strip_prefix("*.")?;
    let want = format!(".{suffix}");
    if host.ends_with(&want) {
        let prefix = &host[..host.len() - want.len()];
        if !prefix.is_empty() {
            return Some(suffix.len());
        }
    }
    None
}

pub fn normalize_declared_host(host: &str) -> Result<String, String> {
    let h = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if h.is_empty() {
        return Err("empty host".to_string());
    }
    if h.chars().any(|c| c.is_whitespace())
        || h.contains("://")
        || h.contains('/')
        || h.contains(':')
    {
        return Err("invalid host literal".to_string());
    }
    if let Some(rest) = h.strip_prefix("*.") {
        if rest.is_empty() || rest.contains('*') {
            return Err("invalid wildcard host".to_string());
        }
        return Ok(h);
    }
    if h.contains('*') {
        return Err("invalid wildcard host".to_string());
    }
    Ok(h)
}

pub(crate) fn normalize_request_host(host_header: &str) -> Result<String, String> {
    let raw = host_header.trim();
    if raw.is_empty() {
        return Err("empty host".to_string());
    }
    if raw.chars().any(|c| c.is_whitespace()) || raw.contains("://") || raw.contains('/') {
        return Err("invalid host header".to_string());
    }

    // IPv6 literal in bracket form: [::1]:8080
    let host_only = if let Some(rest) = raw.strip_prefix('[') {
        let end = rest
            .find(']')
            .ok_or_else(|| "invalid ipv6 host".to_string())?;
        let host = &rest[..end];
        let tail = &rest[end + 1..];
        if !tail.is_empty() && !tail.starts_with(':') {
            return Err("invalid host header".to_string());
        }
        host.to_string()
    } else {
        match raw.split_once(':') {
            Some((h, _port)) => h.to_string(),
            None => raw.to_string(),
        }
    };

    let host = host_only.trim_end_matches('.').to_ascii_lowercase();
    if host.is_empty() {
        return Err("empty host".to_string());
    }
    Ok(host)
}

// ── Tests ────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod tests {
    use super::*;
    use ryo_compiler::ast::{Block, FnExpr, HttpMethod, Program, RouteDecl, ServerDecl};
    use ryo_core::span::Span;

    const S: Span = Span { start: 0, end: 0 };

    fn empty_handler() -> FnExpr {
        FnExpr {
            span: S,
            params: vec![],
            has_defer: false,
            body: Block {
                span: S,
                stmts: vec![],
            },
            local_count: 0,
        }
    }

    fn make_route(method: HttpMethod, path: &str) -> RouteDecl {
        RouteDecl {
            span: S,
            method,
            path: path.to_string(),
            body_type: None,
            headers_type: None,
            cookies_type: None,
            handler: empty_handler(),
            path_params: vec![],
            query_params: vec![],
            uses_state: false,
            uses_body: false,
            uses_req: false,
            uses_query: false,
            uses_headers: false,
            uses_cookies: false,
            prebuilt: false,
            sse: false,
            heartbeat_ms: None,
            events_type: None,
            inherited_mw: vec![],
            with_mw: vec![],
            without_mw: vec![],
            providers: vec![],
            middleware_chain: vec![],
            max_body_size: None,
            timeout_ms: None,
            rate_limit: None,
            auth_mode: None,
            csrf: None,
            cors_origins: None,
            route_headers: vec![],
            upload_config: None,
            host_targets: vec![],
            fallback_host: true,
        }
    }

    fn program_with_routes(routes: Vec<RouteDecl>) -> Program {
        Program {
            imports: vec![],
            functions: vec![],
            types: vec![],
            structs: vec![],
            methods: vec![],
            events: vec![],
            interfaces: vec![],
            clients: vec![],
            server: ServerDecl {
                span: S,
                config: vec![],
                security: vec![],
                state: vec![],
                routes,
                ws_routes: vec![],
                graphql: vec![],
                statics: vec![],
                middlewares: vec![],
                telemetry: None,
                lifecycle_handlers: vec![],
            },
            servers: vec![],
            module_bindings: vec![],
            database: None,
            schedule: None,
            tests: vec![],
            fixtures: vec![],
            middleware_decls: vec![],
            providers: vec![],
            stores: vec![],
            configs: vec![],
            resources: vec![],
            query_registry: ryo_compiler::query_registry::QueryRegistry::default(),
        }
    }

    // --- wildcard route matching ---

    #[test]
    fn wildcard_matches_single_segment() {
        let prog = program_with_routes(vec![make_route(HttpMethod::Get, "/*")]);
        let router = Router::compile(&prog);
        let m = router.find(HttpMethod::Get, "/anything");
        assert!(m.is_some(), "/* should match /anything");
        let m = m.unwrap();
        assert_eq!(
            m.params
                .iter()
                .find(|(k, _)| k == "*")
                .map(|(_, v)| v.as_str()),
            Some("anything")
        );
    }

    #[test]
    fn wildcard_matches_deep_path() {
        let prog = program_with_routes(vec![make_route(HttpMethod::Get, "/*")]);
        let router = Router::compile(&prog);
        let m = router.find(HttpMethod::Get, "/a/b/c");
        assert!(m.is_some(), "/* should match /a/b/c");
        let m = m.unwrap();
        assert_eq!(
            m.params
                .iter()
                .find(|(k, _)| k == "*")
                .map(|(_, v)| v.as_str()),
            Some("a/b/c")
        );
    }

    #[test]
    fn wildcard_not_matched_by_exact() {
        // /hello is an exact route; /* should not be chosen for it.
        let prog = program_with_routes(vec![
            make_route(HttpMethod::Get, "/hello"),
            make_route(HttpMethod::Get, "/*"),
        ]);
        let router = Router::compile(&prog);
        let m = router.find(HttpMethod::Get, "/hello").unwrap();
        assert_eq!(
            m.route.path, "/hello",
            "exact route should win over wildcard"
        );
        assert!(m.params.is_empty());
    }

    #[test]
    fn wildcard_with_prefix_segment() {
        // /files/* should match /files/foo/bar but not /other/foo.
        let prog = program_with_routes(vec![make_route(HttpMethod::Get, "/files/*")]);
        let router = Router::compile(&prog);

        let m = router.find(HttpMethod::Get, "/files/foo/bar");
        assert!(m.is_some(), "/files/* should match /files/foo/bar");
        let m = m.unwrap();
        assert_eq!(
            m.params
                .iter()
                .find(|(k, _)| k == "*")
                .map(|(_, v)| v.as_str()),
            Some("foo/bar")
        );

        let no = router.find(HttpMethod::Get, "/other/foo");
        assert!(no.is_none(), "/files/* should not match /other/foo");
    }

    #[test]
    fn wildcard_does_not_match_root_itself() {
        // /* must require at least one segment after the wildcard node.
        // /  → segments == []  → trie root.routes is empty → no match from wildcard.
        let prog = program_with_routes(vec![make_route(HttpMethod::Get, "/*")]);
        let router = Router::compile(&prog);
        // "/" normalises to zero segments; the wildcard node has no routes at depth 0.
        let m = router.find(HttpMethod::Get, "/");
        assert!(m.is_none(), "/* should not match bare /");
    }

    #[test]
    fn param_wins_over_wildcard() {
        let prog = program_with_routes(vec![
            make_route(HttpMethod::Get, "/{id}"),
            make_route(HttpMethod::Get, "/*"),
        ]);
        let router = Router::compile(&prog);
        let m = router.find(HttpMethod::Get, "/42").unwrap();
        assert!(
            m.params.iter().any(|(k, v)| k == "id" && v == "42"),
            ":param should win over wildcard for a single segment"
        );
    }
}
