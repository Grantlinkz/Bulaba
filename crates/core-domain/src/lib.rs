//! `core-domain` — 100% OS- and hardware-agnostic pure Rust core domain for Bulaba.
//!
//! Owns the deterministic FSM, bounded media buffers, monotonic A/V aligner,
//! execution policy gate, modality-aware prompt router, and hexagonal port traits.

pub mod buffers;
pub mod clock;
pub mod fsm;
pub mod policy;
pub mod ports;
pub mod router;

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Typed containment abort reasons aligned with `.ai/doc-api.md` and OpenAPI 3.1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AbortReason {
    PanicHotkey,
    HwndMismatch,
    InvalidToken,
    SchemaFail,
}

impl AbortReason {
    /// Returns the canonical metric label for `bulaba_containment_aborts_total`.
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::PanicHotkey => "panic_hotkey",
            Self::HwndMismatch => "hwnd_mismatch",
            Self::InvalidToken => "invalid_token",
            Self::SchemaFail => "schema_fail",
        }
    }
}

/// Pure domain errors returned by FSM transitions, schema validation, and policy gates.
#[derive(Debug, Error, Clone, PartialEq, Eq)]
pub enum DomainError {
    #[error("first-run capture consent has not been granted")]
    ConsentRequired,

    #[error("explicit cloud mode consent has not been confirmed")]
    CloudConsentRequired,

    #[error("invalid FSM transition from {from} on event {event}")]
    InvalidTransition { from: String, event: String },

    #[error("fail-closed schema validation error: {0}")]
    SchemaValidation(String),

    #[error("capability token verification failed: {0}")]
    TokenVerification(String),

    #[error("foreground HWND {actual} is not in allowlist")]
    HwndMismatch { actual: u64 },

    #[error("cannot dispatch empty text payload")]
    EmptyBatchPayload,

    #[error("auto_action is disabled in this build profile")]
    AutoCapabilityDisabled,

    #[error("port adapter error: {0}")]
    PortError(String),

    #[error("input adapter failure during {operation}: {message}")]
    BatchAdapterFailure {
        operation: String,
        message: String,
        flush_error: Option<String>,
    },

    #[error("containment abort triggered: {0:?}")]
    ContainmentAbort(AbortReason),

    #[error("containment abort triggered ({reason:?}) with flush error: {flush_error}")]
    ContainmentAbortWithFlushError {
        reason: AbortReason,
        flush_error: String,
    },
}

/// Snapshot of core-domain observability counters.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DomainMetricsSnapshot {
    pub video_ring_overflows: u64,
    pub audio_fifo_overflows: u64,
    pub containment_aborts_panic_hotkey: u64,
    pub containment_aborts_hwnd_mismatch: u64,
    pub containment_aborts_invalid_token: u64,
    pub containment_aborts_schema_fail: u64,
}

impl DomainMetricsSnapshot {
    /// Records a containment abort under the appropriate reason counter.
    pub fn record_abort(&mut self, reason: AbortReason) {
        match reason {
            AbortReason::PanicHotkey => self.containment_aborts_panic_hotkey += 1,
            AbortReason::HwndMismatch => self.containment_aborts_hwnd_mismatch += 1,
            AbortReason::InvalidToken => self.containment_aborts_invalid_token += 1,
            AbortReason::SchemaFail => self.containment_aborts_schema_fail += 1,
        }
    }
}
