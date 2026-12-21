//! Black-box cases for task T-FE-01 (syntax kinds, lossless tree, typed
//! accessors, and the parser and lexer interfaces), written from §2 and §3
//! of the specification, the plan's task entry and the integrator's brief,
//! against the public API of `ryo-syntax` only.
//!
//! | Module | What it checks |
//! |---|---|
//! | `registry` | the `G-*` productions of `spec/rules.json` and the kinds, both ways; every §3 production has an accessor; the tokens of §2.5, §2.8 and §3.1 |
//! | `printing` | printing reproduces the source byte for byte, trivia included |
//! | `cursors` | offsets, parent links and navigation agree on every node and token |
//! | `identity` | node identity is stable when the same file is built twice |
//! | `accessors` | accessors return the right children: one construct of each declaration kind, and expressions shaped by §3.10 |
//! | `lexer_modes` | the lexer interface expresses every mode switch of §2.2, with a modal test lexer driven by the parser core |
//! | `replay` | the parser core, fed the tokens of each hand-built tree by a lexer double and the grammar's decisions, builds the same tree: `NEWLINE` and `DOC` where §2.9 and §2.3 put them |
//! | `memory` | a tree costs at most 3 times its source on a generated input of 2 MiB (ruling D-27): the peak of a parse, driven like a grammar, and the tree it leaves; densely written text is reported, not asserted |

#![forbid(unsafe_code)]

mod accessors;
mod cursors;
mod fixtures;
mod generate;
#[path = "../common/grammar.rs"]
mod grammar;
mod identity;
mod lexer_modes;
mod memory;
mod printing;
mod registry;
mod replay;
mod support;
