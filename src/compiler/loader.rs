use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

use crate::compiler::{ast::*, lexer, parser};

/// Loads and caches imported modules, merging their declarations into the main program.
pub struct ModuleLoader {
    loaded: HashMap<PathBuf, Program>,
    loading: HashSet<PathBuf>, // for circular import detection
    next_expr_id: u32,         // tracks the next available ExprId across all parsed modules
}

impl ModuleLoader {
    pub fn new() -> Self {
        Self {
            loaded: HashMap::new(),
            loading: HashSet::new(),
            next_expr_id: 0,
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
            let target = resolve_import_path(current_file, &import.path)?;
            let canonical = target
                .canonicalize()
                .map_err(|e| format!("Cannot resolve '{}': {}", target.display(), e))?;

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
                let mut module = load_and_parse(&canonical, &mut self.next_expr_id)?;
                // Recursively resolve imports in the loaded module
                self.resolve_imports(&mut module, &canonical)?;
                self.loading.remove(&canonical);
                self.loaded.insert(canonical.clone(), module);
            }

            let module = &self.loaded[&canonical];

            match &import.kind {
                ImportKind::Named(names) => {
                    // Named import: extract only the requested names
                    let mut imported_struct_names = Vec::new();

                    for name in names {
                        let mut found = false;

                        if let Some(f) = module.functions.iter().find(|f| f.name == *name) {
                            program.functions.push(f.clone());
                            found = true;
                        }
                        if let Some(s) = module.structs.iter().find(|s| s.name == *name) {
                            program.structs.push(s.clone());
                            imported_struct_names.push(s.name.clone());
                            found = true;
                        }
                        if let Some(e) = module.events.iter().find(|e| e.name == *name) {
                            program.events.push(e.clone());
                            found = true;
                        }

                        if !found {
                            return Err(format!("'{}' not found in \"{}\"", name, import.path));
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
                        if !imported_struct_names.contains(&m.receiver_type) {
                            if let Some(s) =
                                module.structs.iter().find(|s| s.name == m.receiver_type)
                            {
                                if !program.structs.iter().any(|ps| ps.name == s.name) {
                                    program.structs.push(s.clone());
                                }
                            }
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
}

/// Resolve an import path relative to the current file.
/// Paths starting with `"std/"` resolve to the bundled standard library.
fn resolve_import_path(current_file: &Path, import_path: &str) -> Result<PathBuf, String> {
    if import_path.starts_with("std/") {
        // Resolve std library relative to the executable, or fallback to a known location
        let stdlib_root = find_stdlib_root()?;
        let module_name = &import_path[4..]; // strip "std/"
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
