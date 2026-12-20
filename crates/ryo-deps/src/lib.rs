//! Anchor crate of the Ryo 1.0 workspace (plan ch. 7.4, task T-G-02).
//!
//! It depends on every approved third-party crate, so that `Cargo.lock` pins
//! every version before the lanes start and no task needs to change the lock
//! file. It contains no code. Adding a dependency is a one-line change to the
//! workspace manifest and to this crate's manifest, made by the integrator.

#![forbid(unsafe_code)]
