//! `adapters-windows` — Windows-specific adapters for Build Target A.
//!
//! Compile-time isolation invariant:
//! This crate MUST NEVER be linked by `core-domain` or `build-target-b`.

pub mod capture;
pub mod credentials;
pub mod input;
pub mod overlay;

pub use credentials::WindowsCredentialProvider;
