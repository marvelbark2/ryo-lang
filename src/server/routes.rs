use std::{collections::HashMap, sync::Arc};

use crate::compiler::ast::{HttpMethod, Program, RouteDecl};

#[derive(Clone)]
pub struct Router {
    // Two-level map: method → (path → route).
    // The inner HashMap<Arc<str>, _> supports .get(&str) via Arc<str>: Borrow<str>,
    // so lookups are zero-alloc.
    exact: HashMap<HttpMethod, HashMap<Arc<str>, Arc<RouteDecl>>>,
}

impl Router {
    pub fn compile(program: &Program) -> Self {
        let mut exact: HashMap<HttpMethod, HashMap<Arc<str>, Arc<RouteDecl>>> = HashMap::new();

        for r in &program.server.routes {
            exact
                .entry(r.method)
                .or_default()
                .insert(Arc::<str>::from(r.path.as_str()), Arc::new(r.clone()));
        }

        Self { exact }
    }

    pub fn find_exact(&self, method: HttpMethod, path: &str) -> Option<Arc<RouteDecl>> {
        if let Some(by_path) = self.exact.get(&method) {
            // Zero-alloc lookup: Arc<str> implements Borrow<str>
            if let Some(route) = by_path.get(path) {
                return Some(route.clone());
            }

            // No exact match — check for path parameters (linear scan).
            for (k, v) in by_path {
                if Self::match_path(k, path) {
                    return Some(v.clone());
                }
            }
        }
        None
    }

    fn match_path(route_path: &str, req_path: &str) -> bool {
        let route_parts: Vec<&str> = route_path.split('/').collect();
        let req_parts: Vec<&str> = req_path.split('/').collect();

        if route_parts.len() != req_parts.len() {
            return false;
        }

        for (rp, qp) in route_parts.iter().zip(req_parts.iter()) {
            if rp.starts_with('{') && rp.ends_with('}') {
                continue; // path parameter, matches anything
            }
            if rp != qp {
                return false; // static segment mismatch
            }
        }
        true
    }
}
