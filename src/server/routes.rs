use std::{
    collections::HashMap,
    hash::{Hash, Hasher},
    sync::Arc,
};

use crate::compiler::ast::{HttpMethod, Program, RouteDecl};

#[derive(Clone)]
pub struct Router {
    exact: HashMap<RouteKey, Arc<RouteDecl>>,
}

impl Router {
    pub fn compile(program: &Program) -> Self {
        let mut exact = HashMap::new();

        for r in &program.server.routes {
            let key = RouteKey {
                method: r.method,
                path: Arc::<str>::from(r.path.as_str()),
            };
            exact.insert(key, Arc::new(r.clone()));
        }

        Self { exact }
    }

    pub fn find_exact(&self, method: HttpMethod, path: &str) -> Option<Arc<RouteDecl>> {
        let key = RouteKey {
            method,
            path: Arc::<str>::from(path),
        };

        let route = self.exact.get(&key).cloned();
        if let Some(route) = route {
            return Some(route.clone());
        } else {
            // No exact match found. Check for path parameters.
            for (k, v) in &self.exact {
                if k.method == method && Self::match_path(&k.path, path) {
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

#[derive(Clone)]
struct RouteKey {
    method: HttpMethod,
    path: Arc<str>,
}

// We need Hash/Eq for RouteKey to use as HashMap key.
impl PartialEq for RouteKey {
    fn eq(&self, other: &Self) -> bool {
        self.method == other.method && self.path.as_ref() == other.path.as_ref()
    }
}
impl Eq for RouteKey {}

impl Hash for RouteKey {
    fn hash<H: Hasher>(&self, state: &mut H) {
        // method is an enum; we can hash its discriminant by casting
        (self.method as u8).hash(state);
        self.path.as_ref().hash(state);
    }
}
