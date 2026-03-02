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
        self.exact.get(&key).cloned()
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
