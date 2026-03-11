use std::{collections::HashMap, sync::Arc};

use crate::compiler::ast::{HttpMethod, Program, RouteDecl};

// ── Radix trie for parameterized route matching ─────────────────────────────

/// A node in the radix trie used for parameterized route matching.
/// Each node corresponds to one path segment.
#[derive(Clone)]
struct TrieNode {
    /// Static segment children: "users" → child node.
    children: HashMap<String, TrieNode>,
    /// Parameterized child: `{id}` → (captured param name, child node).
    param_child: Option<(String, Box<TrieNode>)>,
    /// Route registered at this node (if any).
    route: Option<Arc<RouteDecl>>,
}

impl TrieNode {
    fn new() -> Self {
        Self {
            children: HashMap::new(),
            param_child: None,
            route: None,
        }
    }

    /// Insert a route at the given remaining path segments.
    fn insert(&mut self, segments: &[&str], route: Arc<RouteDecl>) {
        if segments.is_empty() {
            self.route = Some(route);
            return;
        }
        let seg = segments[0];
        let rest = &segments[1..];
        if seg.starts_with('{') && seg.ends_with('}') {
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
    ) -> Option<Arc<RouteDecl>> {
        if segments.is_empty() {
            return self.route.clone();
        }
        let seg = segments[0];
        let rest = &segments[1..];

        // Static match has higher priority than param match.
        if let Some(child) = self.children.get(seg) {
            if let Some(route) = child.walk(rest, params) {
                return Some(route);
            }
        }
        // Try parameterized match.
        if let Some((param_name, child)) = &self.param_child {
            let mark = params.len();
            params.push((param_name.clone(), seg.to_string()));
            if let Some(route) = child.walk(rest, params) {
                return Some(route);
            }
            params.truncate(mark);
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
    exact: HashMap<HttpMethod, HashMap<Arc<str>, Arc<RouteDecl>>>,
    /// Per-method radix tries for parameterized routes — O(segments) lookup.
    /// Only populated when the program has parameterized routes.
    trie: HashMap<HttpMethod, TrieNode>,
}

impl Router {
    pub fn compile(program: &Program) -> Self {
        let mut exact: HashMap<HttpMethod, HashMap<Arc<str>, Arc<RouteDecl>>> = HashMap::new();
        let mut trie: HashMap<HttpMethod, TrieNode> = HashMap::new();

        for r in &program.server.routes {
            let arc = Arc::new(r.clone());
            if r.path.contains('{') {
                // Parameterized route → put in trie only.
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
                    .insert(Arc::<str>::from(r.path.as_str()), arc);
            }
        }

        Self { exact, trie }
    }

    /// Find a route for the given method and path.
    /// Returns the matched route and any extracted path parameters.
    pub fn find(&self, method: HttpMethod, path: &str) -> Option<RouteMatch> {
        // 1. Exact match O(1).
        if let Some(by_path) = self.exact.get(&method) {
            if let Some(route) = by_path.get(path) {
                return Some(RouteMatch {
                    route: route.clone(),
                    params: Vec::new(),
                });
            }
        }
        // 2. Trie match O(path segments).
        if let Some(root) = self.trie.get(&method) {
            let segments: Vec<&str> = path
                .trim_matches('/')
                .split('/')
                .filter(|s| !s.is_empty())
                .collect();
            let mut params = Vec::new();
            if let Some(route) = root.walk(&segments, &mut params) {
                return Some(RouteMatch { route, params });
            }
        }
        None
    }

    /// Legacy adapter: returns the route Arc for code that doesn't need params.
    /// Parameterized path params are still available via `find()`.
    pub fn find_exact(&self, method: HttpMethod, path: &str) -> Option<Arc<RouteDecl>> {
        self.find(method, path).map(|m| m.route)
    }
}
