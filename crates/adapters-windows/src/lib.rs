//! `adapters-windows` — Windows-specific adapters for Build Target A.
//!
//! Compile-time isolation invariant:
//! This crate MUST NEVER be linked by `core-domain` or `build-target-b`.

pub mod overlay;
