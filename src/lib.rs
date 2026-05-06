// ── Core utilities ─────────────────────────────────────────────────────────
pub mod core;

// ── Compiler frontend ──────────────────────────────────────────────────────
pub mod compiler;

// ── Runtime ────────────────────────────────────────────────────────────────
pub mod runtime;

// ── HTTP server ────────────────────────────────────────────────────────────
pub mod server;

// ── Process supervisor ─────────────────────────────────────────────────────
pub mod supervisor;

// ── Language Server Protocol ───────────────────────────────────────────────
pub mod lsp;

// ── Schema migration tool (roadmap #87) ────────────────────────────────────
pub use ryo_builtins::migrate;
