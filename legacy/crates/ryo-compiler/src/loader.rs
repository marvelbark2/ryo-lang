use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::{ast::*, lexer, parser};

#[derive(Default)]
struct NamedImportClosure {
    functions: HashSet<String>,
    structs: HashSet<String>,
    events: HashSet<String>,
}

/// Loads and caches imported modules, merging their declarations into the main program.
pub struct ModuleLoader {
    loaded: HashMap<PathBuf, Program>,
    loading: HashSet<PathBuf>, // for circular import detection
    next_expr_id: u32,         // tracks the next available ExprId across all parsed modules
    /// Embedded source text keyed by build-machine path.
    /// Used by AOT binaries to resolve imports without filesystem access.
    virtual_sources: HashMap<PathBuf, String>,
}

impl Default for ModuleLoader {
    fn default() -> Self {
        Self::new()
    }
}

impl ModuleLoader {
    pub fn new() -> Self {
        Self {
            loaded: HashMap::new(),
            loading: HashSet::new(),
            next_expr_id: 0,
            virtual_sources: HashMap::new(),
        }
    }

    /// Set the starting ExprId counter (should be the main parser's next_expr_id
    /// so imported modules allocate non-overlapping IDs).
    pub fn set_next_expr_id(&mut self, id: u32) {
        self.next_expr_id = id;
    }

    /// Resolve all imports in `program`, loading and merging declarations.
    /// `current_file` is the absolute path of the file being processed.
    pub fn resolve_imports(
        &mut self,
        program: &mut Program,
        current_file: &Path,
    ) -> Result<(), String> {
        let imports = std::mem::take(&mut program.imports);

        for import in &imports {
            // Try filesystem resolution first; fall back to embedded lookup.
            let canonical = match resolve_import_path(current_file, &import.path) {
                Ok(target) => target.canonicalize().unwrap_or(target),
                Err(_) => self.resolve_embedded_path(current_file, &import.path)?,
            };

            // Circular import detection
            if self.loading.contains(&canonical) {
                return Err(format!(
                    "Circular import detected: {} -> {}",
                    current_file.display(),
                    canonical.display()
                ));
            }

            // Load the module if not cached
            if !self.loaded.contains_key(&canonical) {
                self.loading.insert(canonical.clone());
                let mut module = if canonical.exists() {
                    load_and_parse(&canonical, &mut self.next_expr_id)?
                } else {
                    self.parse_virtual_source(&canonical)?
                };
                // Recursively resolve imports in the loaded module
                self.resolve_imports(&mut module, &canonical)?;
                self.loading.remove(&canonical);
                self.loaded.insert(canonical.clone(), module);
            }

            let module = &self.loaded[&canonical];

            match &import.kind {
                ImportKind::Named(names) => {
                    // Named imports keep the public entrypoints, but they also need
                    // any top-level helpers referenced by those imported declarations.
                    let closure = collect_named_import_closure(module, names, &import.path)?;

                    let imported_struct_names: Vec<String> =
                        closure.structs.iter().cloned().collect();

                    for f in &module.functions {
                        if closure.functions.contains(&f.name)
                            && !program.functions.iter().any(|pf| pf.name == f.name)
                        {
                            program.functions.push(f.clone());
                        }
                    }
                    for s in &module.structs {
                        if closure.structs.contains(&s.name)
                            && !program.structs.iter().any(|ps| ps.name == s.name)
                        {
                            program.structs.push(s.clone());
                        }
                    }
                    for e in &module.events {
                        if closure.events.contains(&e.name)
                            && !program.events.iter().any(|pe| pe.name == e.name)
                        {
                            program.events.push(e.clone());
                        }
                    }

                    // Also import all methods from the module whose receiver type
                    // matches any imported struct (or any struct in the module, since
                    // functions may return resources with matching type_name).
                    for m in &module.methods {
                        if !program
                            .methods
                            .iter()
                            .any(|pm| pm.receiver_type == m.receiver_type && pm.name == m.name)
                        {
                            program.methods.push(m.clone());
                        }
                    }
                    // Import structs that methods reference (needed for type lookup)
                    for m in &module.methods {
                        if !imported_struct_names.contains(&m.receiver_type)
                            && let Some(s) =
                                module.structs.iter().find(|s| s.name == m.receiver_type)
                            && !program.structs.iter().any(|ps| ps.name == s.name)
                        {
                            program.structs.push(s.clone());
                        }
                    }
                }
                ImportKind::Module(alias) => {
                    // Module import: push ALL functions and record the binding
                    let fn_names: Vec<String> =
                        module.functions.iter().map(|f| f.name.clone()).collect();

                    for f in &module.functions {
                        // Only add if not already present (avoids duplicates from multiple imports)
                        if !program.functions.iter().any(|pf| pf.name == f.name) {
                            program.functions.push(f.clone());
                        }
                    }
                    for s in &module.structs {
                        if !program.structs.iter().any(|ps| ps.name == s.name) {
                            program.structs.push(s.clone());
                        }
                    }
                    for e in &module.events {
                        if !program.events.iter().any(|pe| pe.name == e.name) {
                            program.events.push(e.clone());
                        }
                    }
                    for m in &module.methods {
                        if !program
                            .methods
                            .iter()
                            .any(|pm| pm.receiver_type == m.receiver_type && pm.name == m.name)
                        {
                            program.methods.push(m.clone());
                        }
                    }

                    program.module_bindings.push((alias.clone(), fn_names));
                }
            }
        }

        // Restore imports on the program (for debugging/printing)
        program.imports = imports;
        Ok(())
    }

    /// Return an iterator over the paths of all loaded (imported) modules.
    pub fn loaded_sources(&self) -> impl Iterator<Item = &std::path::Path> {
        self.loaded.keys().map(|p| p.as_path())
    }

    /// Load imported modules from a JSON map `{ "path": "source_text", ... }`.
    /// Used by `ryo_boot` to resolve embedded import sources at runtime.
    pub fn load_from_json(&mut self, json: &str, program: &mut Program) -> Result<(), String> {
        let map: std::collections::HashMap<String, String> =
            serde_json::from_str(json).map_err(|e| format!("invalid imports JSON: {e}"))?;

        // Store all sources as virtual — they will be parsed on demand
        // when resolve_imports encounters them.
        for (path_str, source) in map {
            let path = std::path::PathBuf::from(path_str);
            self.virtual_sources.insert(path, source);
        }

        // Resolve the main program's imports. The modified resolve_imports
        // will find embedded modules via resolve_embedded_path and load them
        // from virtual_sources instead of the filesystem.
        let main_path = std::path::PathBuf::from("<embedded>");
        self.resolve_imports(program, &main_path)
    }

    /// Resolve an import specifier to a path using embedded/virtual sources.
    fn resolve_embedded_path(
        &self,
        current_file: &Path,
        import_path: &str,
    ) -> Result<PathBuf, String> {
        // For relative imports, construct the path relative to current_file
        if import_path.starts_with("./") || import_path.starts_with("../") {
            let base = current_file.parent().unwrap_or_else(|| Path::new("."));
            let mut target = base.join(import_path);
            if target.extension().is_none() {
                target.set_extension("ryo");
            }
            if self.loaded.contains_key(&target) || self.virtual_sources.contains_key(&target) {
                return Ok(target);
            }
        }

        // Suffix match: try to find by trailing path components
        let mut search = import_path.to_string();
        if !search.ends_with(".ryo") {
            search.push_str(".ryo");
        }
        let search = search.strip_prefix("./").unwrap_or(&search);

        for key in self.loaded.keys().chain(self.virtual_sources.keys()) {
            let key_str = key.to_string_lossy();
            if key_str.ends_with(search)
                && (key_str.len() == search.len()
                    || key_str.as_bytes()[key_str.len() - search.len() - 1] == b'/')
            {
                return Ok(key.clone());
            }
        }

        Err(format!(
            "Import not found: \"{}\" (resolved to {}.ryo)",
            import_path, import_path
        ))
    }

    /// Parse a module from virtual sources (embedded in the AOT binary).
    fn parse_virtual_source(&mut self, path: &Path) -> Result<Program, String> {
        let source = self
            .virtual_sources
            .get(path)
            .ok_or_else(|| format!("Cannot load module: {}", path.display()))?
            .clone();
        let tokens = lexer::lex_all(&source)
            .map_err(|e| format!("lex error in {}: {}", path.display(), e.message))?;
        let mut p = parser::Parser::new(tokens);
        p.set_next_expr_id(self.next_expr_id);
        let module = p
            .parse_program()
            .map_err(|e| format!("parse error in {}: {}", path.display(), e.message))?;
        self.next_expr_id = p.next_expr_id();
        Ok(module)
    }
}

fn collect_named_import_closure(
    module: &Program,
    names: &[String],
    import_path: &str,
) -> Result<NamedImportClosure, String> {
    let mut closure = NamedImportClosure::default();
    let mut pending_functions = Vec::new();
    let mut pending_events = Vec::new();

    for name in names {
        let mut found = false;

        if module.functions.iter().any(|f| f.name == *name) {
            if closure.functions.insert(name.clone()) {
                pending_functions.push(name.clone());
            }
            found = true;
        }
        if module.structs.iter().any(|s| s.name == *name) {
            closure.structs.insert(name.clone());
            found = true;
        }
        if module.events.iter().any(|e| e.name == *name) {
            if closure.events.insert(name.clone()) {
                pending_events.push(name.clone());
            }
            found = true;
        }

        if !found {
            return Err(format!("'{}' not found in \"{}\"", name, import_path));
        }
    }

    while let Some(name) = pending_functions.pop() {
        if let Some(function) = module.functions.iter().find(|f| f.name == name) {
            collect_fn_dependencies(
                function,
                module,
                &mut closure,
                &mut pending_functions,
                &mut pending_events,
            );
        }
    }

    while let Some(name) = pending_events.pop() {
        if let Some(event) = module.events.iter().find(|e| e.name == name) {
            collect_event_dependencies(
                event,
                module,
                &mut closure,
                &mut pending_functions,
                &mut pending_events,
            );
        }
    }

    Ok(closure)
}

fn collect_fn_dependencies(
    function: &FnDecl,
    module: &Program,
    closure: &mut NamedImportClosure,
    pending_functions: &mut Vec<String>,
    pending_events: &mut Vec<String>,
) {
    for param in &function.params {
        collect_type_annotation_dependency(
            param.type_ann.as_ref(),
            module,
            closure,
            pending_functions,
            pending_events,
        );
    }
    collect_block_dependencies(
        &function.body,
        module,
        closure,
        pending_functions,
        pending_events,
    );
}

fn collect_event_dependencies(
    event: &EventDecl,
    module: &Program,
    closure: &mut NamedImportClosure,
    pending_functions: &mut Vec<String>,
    pending_events: &mut Vec<String>,
) {
    for field in &event.fields {
        collect_type_annotation_dependency(
            field.type_ann.as_ref(),
            module,
            closure,
            pending_functions,
            pending_events,
        );
    }

    for handler in &event.handlers {
        match handler {
            EventHandler::Block { guard, body, .. } => {
                if let Some(guard) = guard {
                    collect_expr_dependencies(
                        guard,
                        module,
                        closure,
                        pending_functions,
                        pending_events,
                    );
                }
                collect_block_dependencies(
                    body,
                    module,
                    closure,
                    pending_functions,
                    pending_events,
                );
            }
            EventHandler::Pipeline { pipeline, .. } => {
                collect_expr_dependencies(
                    pipeline,
                    module,
                    closure,
                    pending_functions,
                    pending_events,
                );
            }
        }
    }
}

fn collect_block_dependencies(
    block: &Block,
    module: &Program,
    closure: &mut NamedImportClosure,
    pending_functions: &mut Vec<String>,
    pending_events: &mut Vec<String>,
) {
    for stmt in &block.stmts {
        collect_stmt_dependencies(stmt, module, closure, pending_functions, pending_events);
    }
}

fn collect_stmt_dependencies(
    stmt: &Stmt,
    module: &Program,
    closure: &mut NamedImportClosure,
    pending_functions: &mut Vec<String>,
    pending_events: &mut Vec<String>,
) {
    match stmt {
        Stmt::Let { init, .. }
        | Stmt::Return { value: init, .. }
        | Stmt::While { cond: init, .. }
        | Stmt::Emit { value: init, .. }
        | Stmt::EmitFrom { value: init, .. }
        | Stmt::Expr { expr: init, .. }
        | Stmt::Throw { value: init, .. } => {
            collect_expr_dependencies(init, module, closure, pending_functions, pending_events);
        }
        Stmt::If {
            cond, then_, else_, ..
        } => {
            collect_expr_dependencies(cond, module, closure, pending_functions, pending_events);
            collect_block_dependencies(then_, module, closure, pending_functions, pending_events);
            if let Some(else_block) = else_ {
                collect_block_dependencies(
                    else_block,
                    module,
                    closure,
                    pending_functions,
                    pending_events,
                );
            }
        }
        Stmt::ForIn { iterable, body, .. } => {
            collect_expr_dependencies(iterable, module, closure, pending_functions, pending_events);
            collect_block_dependencies(body, module, closure, pending_functions, pending_events);
        }

        Stmt::Is { cond, .. } => {
            collect_expr_dependencies(cond, module, closure, pending_functions, pending_events);
        }
        Stmt::EmitEvent {
            event_name, fields, ..
        } => {
            register_dependency(
                event_name,
                module,
                closure,
                pending_functions,
                pending_events,
            );
            for (_, value) in fields {
                collect_expr_dependencies(
                    value,
                    module,
                    closure,
                    pending_functions,
                    pending_events,
                );
            }
        }
        Stmt::Loop { body, .. } | Stmt::Defer { body, .. } | Stmt::Block(body) => {
            collect_block_dependencies(body, module, closure, pending_functions, pending_events);
        }
        Stmt::Parallel { tasks, .. } => {
            for task in tasks {
                collect_expr_dependencies(
                    &task.expr,
                    module,
                    closure,
                    pending_functions,
                    pending_events,
                );
            }
        }
        Stmt::Break { .. } | Stmt::Continue { .. } => {}
        Stmt::SetHeaders { fields, .. } => {
            for (_, val) in fields {
                collect_expr_dependencies(val, module, closure, pending_functions, pending_events);
            }
        }
        Stmt::SetCookies { entries, .. } => {
            use crate::ast::CookieOption;
            for entry in entries {
                collect_expr_dependencies(
                    &entry.value,
                    module,
                    closure,
                    pending_functions,
                    pending_events,
                );
                for opt in &entry.options {
                    if let CookieOption::MaxAge(expr) = opt {
                        collect_expr_dependencies(
                            expr,
                            module,
                            closure,
                            pending_functions,
                            pending_events,
                        );
                    }
                }
            }
        }
        Stmt::Assert { expr, message, .. } => {
            collect_expr_dependencies(expr, module, closure, pending_functions, pending_events);
            if let Some(msg) = message {
                collect_expr_dependencies(msg, module, closure, pending_functions, pending_events);
            }
        }
        Stmt::AssertThrows {
            expr, expected_msg, ..
        } => {
            collect_expr_dependencies(expr, module, closure, pending_functions, pending_events);
            if let Some(msg) = expected_msg {
                collect_expr_dependencies(msg, module, closure, pending_functions, pending_events);
            }
        }
        Stmt::AssertApprox {
            left,
            right,
            tolerance,
            ..
        } => {
            collect_expr_dependencies(left, module, closure, pending_functions, pending_events);
            collect_expr_dependencies(right, module, closure, pending_functions, pending_events);
            if let Some(tol) = tolerance {
                collect_expr_dependencies(tol, module, closure, pending_functions, pending_events);
            }
        }
    }
}

fn collect_expr_dependencies(
    expr: &Expr,
    module: &Program,
    closure: &mut NamedImportClosure,
    pending_functions: &mut Vec<String>,
    pending_events: &mut Vec<String>,
) {
    match &expr.kind {
        ExprKind::Null
        | ExprKind::Bool(_)
        | ExprKind::Number(_)
        | ExprKind::Duration(_)
        | ExprKind::Str(_)
        | ExprKind::Ident(_) => {}
        ExprKind::InterpolatedStr(parts) | ExprKind::List(parts) => {
            for part in parts {
                collect_expr_dependencies(part, module, closure, pending_functions, pending_events);
            }
        }
        ExprKind::Index(left, right)
        | ExprKind::Binary(left, _, right)
        | ExprKind::Coalesce(left, right)
        | ExprKind::Pipe(left, right)
        | ExprKind::FieldAssign(left, _, right) => {
            collect_expr_dependencies(left, module, closure, pending_functions, pending_events);
            collect_expr_dependencies(right, module, closure, pending_functions, pending_events);
        }
        ExprKind::Map(entries) => {
            for (_, value) in entries {
                collect_expr_dependencies(
                    value,
                    module,
                    closure,
                    pending_functions,
                    pending_events,
                );
            }
        }
        ExprKind::Call(callee, args) => {
            if let ExprKind::Ident(name) = &callee.kind {
                register_dependency(name, module, closure, pending_functions, pending_events);
            }
            collect_expr_dependencies(callee, module, closure, pending_functions, pending_events);
            for arg in args {
                collect_expr_dependencies(
                    arg.expr(),
                    module,
                    closure,
                    pending_functions,
                    pending_events,
                );
            }
        }
        ExprKind::Fetch { base, selection } => {
            collect_expr_dependencies(base, module, closure, pending_functions, pending_events);
            for arg in crate::ast::selection_arg_exprs(selection) {
                collect_expr_dependencies(arg, module, closure, pending_functions, pending_events);
            }
        }
        ExprKind::Member(target, _)
        | ExprKind::OptMember(target, _)
        | ExprKind::Unary(_, target) => {
            collect_expr_dependencies(target, module, closure, pending_functions, pending_events);
        }
        ExprKind::Assign(_, value) => {
            collect_expr_dependencies(value, module, closure, pending_functions, pending_events);
        }
        ExprKind::IndexAssign(target, index, value) => {
            collect_expr_dependencies(target, module, closure, pending_functions, pending_events);
            collect_expr_dependencies(index, module, closure, pending_functions, pending_events);
            collect_expr_dependencies(value, module, closure, pending_functions, pending_events);
        }
        ExprKind::ForceThrow(inner) => {
            collect_expr_dependencies(inner, module, closure, pending_functions, pending_events);
        }
        ExprKind::Catch(target, handler) => {
            collect_expr_dependencies(target, module, closure, pending_functions, pending_events);
            match handler {
                CatchHandler::Block(_, block) => {
                    collect_block_dependencies(
                        block,
                        module,
                        closure,
                        pending_functions,
                        pending_events,
                    );
                }
                CatchHandler::Arrow(_, fallback) => {
                    collect_expr_dependencies(
                        fallback,
                        module,
                        closure,
                        pending_functions,
                        pending_events,
                    );
                }
            }
        }
        ExprKind::Stream(block) => {
            collect_block_dependencies(block, module, closure, pending_functions, pending_events);
        }
        ExprKind::ParallelStream {
            source,
            limit,
            body,
            ..
        } => {
            collect_expr_dependencies(source, module, closure, pending_functions, pending_events);
            if let Some(limit_expr) = limit {
                collect_expr_dependencies(
                    limit_expr,
                    module,
                    closure,
                    pending_functions,
                    pending_events,
                );
            }
            collect_block_dependencies(body, module, closure, pending_functions, pending_events);
        }
        ExprKind::Lambda(_, body) => {
            collect_expr_dependencies(body, module, closure, pending_functions, pending_events);
        }
        ExprKind::Match { value, arms } => {
            collect_expr_dependencies(value, module, closure, pending_functions, pending_events);
            for (_, arm_expr) in arms {
                collect_expr_dependencies(
                    arm_expr,
                    module,
                    closure,
                    pending_functions,
                    pending_events,
                );
            }
        }
        ExprKind::StructInit(name, fields) => {
            register_dependency(name, module, closure, pending_functions, pending_events);
            for (_, value) in fields {
                collect_expr_dependencies(
                    value,
                    module,
                    closure,
                    pending_functions,
                    pending_events,
                );
            }
        }
        ExprKind::Html(nodes) => {
            collect_html_dependencies(nodes, module, closure, pending_functions, pending_events);
        }
        ExprKind::IsType(inner, _) => {
            collect_expr_dependencies(inner, module, closure, pending_functions, pending_events);
        }
        ExprKind::TraceBlock { name, body } => {
            collect_expr_dependencies(name, module, closure, pending_functions, pending_events);
            for stmt in &body.stmts {
                collect_stmt_dependencies(stmt, module, closure, pending_functions, pending_events);
            }
        }
        ExprKind::ShCmd { parts, opts: _ } => {
            for p in parts {
                collect_expr_dependencies(p, module, closure, pending_functions, pending_events);
            }
        }
        ExprKind::ShBlock { lines, opts: _ } => {
            for line in lines {
                for p in line {
                    collect_expr_dependencies(
                        p,
                        module,
                        closure,
                        pending_functions,
                        pending_events,
                    );
                }
            }
        }
    }
}

fn collect_html_dependencies(
    nodes: &[HtmlNode],
    module: &Program,
    closure: &mut NamedImportClosure,
    pending_functions: &mut Vec<String>,
    pending_events: &mut Vec<String>,
) {
    for node in nodes {
        match node {
            HtmlNode::Text(_) => {}
            HtmlNode::Interpolation(expr) => {
                collect_expr_dependencies(expr, module, closure, pending_functions, pending_events);
            }
            HtmlNode::Element {
                attrs, children, ..
            } => {
                collect_html_attrs_dependencies(
                    attrs,
                    module,
                    closure,
                    pending_functions,
                    pending_events,
                );
                collect_html_dependencies(
                    children,
                    module,
                    closure,
                    pending_functions,
                    pending_events,
                );
            }
            HtmlNode::Component {
                name,
                attrs,
                children,
                ..
            } => {
                register_dependency(name, module, closure, pending_functions, pending_events);
                collect_html_attrs_dependencies(
                    attrs,
                    module,
                    closure,
                    pending_functions,
                    pending_events,
                );
                collect_html_dependencies(
                    children,
                    module,
                    closure,
                    pending_functions,
                    pending_events,
                );
            }
            HtmlNode::If { cond, then_, else_ } => {
                collect_expr_dependencies(cond, module, closure, pending_functions, pending_events);
                collect_html_dependencies(
                    then_,
                    module,
                    closure,
                    pending_functions,
                    pending_events,
                );
                collect_html_dependencies(
                    else_,
                    module,
                    closure,
                    pending_functions,
                    pending_events,
                );
            }
            HtmlNode::ForIn { iterable, body, .. } => {
                collect_expr_dependencies(
                    iterable,
                    module,
                    closure,
                    pending_functions,
                    pending_events,
                );
                collect_html_dependencies(body, module, closure, pending_functions, pending_events);
            }
        }
    }
}

fn collect_html_attrs_dependencies(
    attrs: &[HtmlAttr],
    module: &Program,
    closure: &mut NamedImportClosure,
    pending_functions: &mut Vec<String>,
    pending_events: &mut Vec<String>,
) {
    for attr in attrs {
        if let HtmlAttr::Dynamic { value, .. } = attr {
            collect_expr_dependencies(value, module, closure, pending_functions, pending_events);
        }
    }
}

fn collect_type_annotation_dependency(
    type_ann: Option<&TypeAnnotation>,
    module: &Program,
    closure: &mut NamedImportClosure,
    pending_functions: &mut Vec<String>,
    pending_events: &mut Vec<String>,
) {
    if let Some(TypeAnnotation::Struct(name)) = type_ann {
        register_dependency(name, module, closure, pending_functions, pending_events);
    }
}

fn register_dependency(
    name: &str,
    module: &Program,
    closure: &mut NamedImportClosure,
    pending_functions: &mut Vec<String>,
    pending_events: &mut Vec<String>,
) {
    if module.functions.iter().any(|f| f.name == name) && closure.functions.insert(name.to_string())
    {
        pending_functions.push(name.to_string());
    }

    if module.structs.iter().any(|s| s.name == name) {
        closure.structs.insert(name.to_string());
    }

    if module.events.iter().any(|e| e.name == name) && closure.events.insert(name.to_string()) {
        pending_events.push(name.to_string());
    }
}

/// Resolve an import path relative to the current file.
/// Paths starting with `"std/"` resolve to the bundled standard library.
fn resolve_import_path(current_file: &Path, import_path: &str) -> Result<PathBuf, String> {
    if let Some(module_name) = import_path.strip_prefix("std/") {
        // Resolve std library relative to the executable, or fallback to a known location
        let stdlib_root = find_stdlib_root()?;
        // strip "std/"
        let mut target = stdlib_root.join(module_name);
        if target.extension().is_none() {
            target.set_extension("ryo");
        }

        if !target.exists() {
            return Err(format!(
                "Standard library module not found: {}",
                import_path
            ));
        }
        return Ok(target);
    }

    // Relative import: resolve from the importing file's directory
    let base = current_file.parent().unwrap_or_else(|| Path::new("."));
    let mut target = base.join(import_path);
    if target.extension().is_none() {
        target.set_extension("ryo");
    }
    if !target.exists() {
        return Err(format!(
            "Import not found: \"{}\" (resolved to {})",
            import_path,
            target.display()
        ));
    }
    Ok(target)
}

/// Find the stdlib root directory.
/// Searches in order:
///   1. `std/` next to the current executable
///   2. `std/` next to the source file (for development)
///   3. `RYO_STDLIB` environment variable
fn find_stdlib_root() -> Result<PathBuf, String> {
    // 1. Check env var first (most explicit)
    if let Ok(path) = std::env::var("RYO_STDLIB") {
        let p = PathBuf::from(path);
        if p.is_dir() {
            return Ok(p);
        }
    }

    // 2. Next to the executable
    if let Ok(exe) = std::env::current_exe() {
        let dir = exe.parent().unwrap_or_else(|| Path::new(".")).join("std");
        if dir.is_dir() {
            return Ok(dir);
        }
    }

    // 3. Current working directory
    let cwd_std = PathBuf::from("std");
    if cwd_std.is_dir() {
        return Ok(cwd_std);
    }

    Err("Cannot find Ryo standard library. Set RYO_STDLIB env var or place std/ next to the binary.".into())
}

/// Lex, parse a single .ryo file into a Program.
/// `next_expr_id` is updated so subsequent calls allocate non-overlapping IDs.
fn load_and_parse(path: &Path, next_expr_id: &mut u32) -> Result<Program, String> {
    let src = std::fs::read_to_string(path)
        .map_err(|e| format!("Cannot read {}: {}", path.display(), e))?;

    let tokens = lexer::lex_all(&src)
        .map_err(|e| format!("Lex error in {}: {}", path.display(), e.message))?;

    let mut p = parser::Parser::new(tokens);
    p.set_next_expr_id(*next_expr_id);
    let program = p
        .parse_program()
        .map_err(|e| format!("Parse error in {}: {}", path.display(), e.message))?;
    *next_expr_id = p.next_expr_id();

    Ok(program)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resolver::Resolver;
    use std::fs;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn named_imports_include_nested_function_and_component_dependencies() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("ryo-loader-test-{unique}"));
        fs::create_dir_all(&root).expect("create temp test dir");

        let main_path = root.join("app.ryo");
        let pages_path = root.join("pages.ryo");
        let streams_path = root.join("streams.ryo");
        let components_path = root.join("components.ryo");

        fs::write(
            &streams_path,
            r#"
                        fn priority_labels() {
                            return ["Low", "High"]
                        }
                        "#,
        )
        .expect("write streams module");

        fs::write(
            &components_path,
            r#"
                        fn Layout(children) {
                            return html { <div>${children}</div> }
                        }
                        "#,
        )
        .expect("write components module");

        fs::write(
            &pages_path,
            r#"
                        import { Layout } from "./components"
                        import { priority_labels } from "./streams"

                        fn render_dashboard() {
                            let labels = priority_labels()
                            return html {
                                <Layout>
                                    <p>${labels}</p>
                                </Layout>
                            }
                        }
                        "#,
        )
        .expect("write pages module");

        fs::write(
            &main_path,
            r#"
                        import { render_dashboard } from "./pages"

                        server {
                            get "/" {
                                return render_dashboard()
                            }
                        }
                        "#,
        )
        .expect("write main module");

        let mut program = load_and_parse(&main_path, &mut 0).expect("parse main module");
        let mut loader = ModuleLoader::new();
        loader
            .resolve_imports(&mut program, &main_path)
            .expect("resolve imports");

        assert!(
            program
                .functions
                .iter()
                .any(|f| f.name == "render_dashboard")
        );
        assert!(
            program
                .functions
                .iter()
                .any(|f| f.name == "priority_labels")
        );
        assert!(program.functions.iter().any(|f| f.name == "Layout"));

        let mut resolver = Resolver::new();
        resolver.resolve(&mut program).expect("resolve program");

        let _ = fs::remove_dir_all(root);
    }
}
