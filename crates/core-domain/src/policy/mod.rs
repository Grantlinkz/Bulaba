//! Execution Policy Gate: capability token verification, anti-replay,
//! UTF-8 safe `15–25` char chunking, and `< 50 ms` containment abort triggers.

use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};

use serde::{Deserialize, Serialize};

#[cfg(feature = "profile-a-auto-capable")]
use crate::clock::MonotonicClock;
#[cfg(feature = "profile-a-auto-capable")]
use crate::ports::InputPort;
use crate::ports::TokenVerifier;
use crate::{AbortReason, DomainError};

/// Minimum target chunk size in Unicode scalar values (`char`s).
pub const CHUNK_MIN_CHARS: usize = 15;

/// Maximum chunk size in Unicode scalar values (`char`s).
pub const CHUNK_MAX_CHARS: usize = 25;

/// Signed capability token claims for `Presenting.Auto` (Target A only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CapabilityTokenClaims {
    pub session_id: String,
    pub issued_at_ms: u64,
    pub expires_at_ms: u64,
    pub hwnd_allowlist: Vec<u64>,
    pub nonce: String,
}

static NEXT_GATE_ID: AtomicU64 = AtomicU64::new(1);

/// Validates capability tokens, tracks single-session nonces, and gates `Presenting.Auto`.
#[derive(Debug)]
pub struct ExecutionPolicyGate {
    gate_id: u64,
    active_claims: Option<CapabilityTokenClaims>,
    used_nonces: HashSet<String>,
    panic_flagged: bool,
    auth_generation: u64,
}

impl Default for ExecutionPolicyGate {
    fn default() -> Self {
        Self {
            gate_id: NEXT_GATE_ID.fetch_add(1, Ordering::Relaxed),
            active_claims: None,
            used_nonces: HashSet::new(),
            panic_flagged: false,
            auth_generation: 0,
        }
    }
}

impl ExecutionPolicyGate {
    /// Creates a new policy gate with no active capability token.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the unique identity of this policy gate instance.
    #[must_use]
    pub const fn gate_id(&self) -> u64 {
        self.gate_id
    }

    /// Returns whether panic abort is currently active on this gate.
    #[must_use]
    pub const fn is_panic_flagged(&self) -> bool {
        self.panic_flagged
    }

    /// Returns the monotonic authorization generation for binding active batches.
    #[must_use]
    pub const fn auth_generation(&self) -> u64 {
        self.auth_generation
    }

    /// Verifies a raw capability token via [`TokenVerifier`], enforces TTL, non-empty
    /// `hwnd_allowlist`, and single-session `nonce` anti-replay.
    pub fn validate_and_activate_token(
        &mut self,
        verifier: &dyn TokenVerifier,
        raw_token: &str,
        now_ms: u64,
    ) -> Result<&CapabilityTokenClaims, DomainError> {
        self.validate_and_activate_token_internal(verifier, raw_token, None, now_ms)
    }

    /// Verifies a raw capability token and enforces an exact `expected_session_id` match
    /// before recording the `nonce` or activating claims.
    pub fn validate_and_activate_token_for_session(
        &mut self,
        verifier: &dyn TokenVerifier,
        raw_token: &str,
        expected_session_id: &str,
        now_ms: u64,
    ) -> Result<&CapabilityTokenClaims, DomainError> {
        self.validate_and_activate_token_internal(
            verifier,
            raw_token,
            Some(expected_session_id),
            now_ms,
        )
    }

    fn validate_and_activate_token_internal(
        &mut self,
        verifier: &dyn TokenVerifier,
        raw_token: &str,
        expected_session_id: Option<&str>,
        now_ms: u64,
    ) -> Result<&CapabilityTokenClaims, DomainError> {
        if raw_token.trim().is_empty() {
            return Err(DomainError::TokenVerification(
                "capability token must not be empty".to_string(),
            ));
        }

        let claims = verifier.verify(raw_token, now_ms)?;

        if claims.session_id.trim().is_empty() {
            return Err(DomainError::TokenVerification(
                "token session_id must not be empty".to_string(),
            ));
        }
        if let Some(expected_sid) = expected_session_id {
            if claims.session_id != expected_sid {
                return Err(DomainError::TokenVerification(format!(
                    "token session_id '{}' does not match active session '{}'",
                    claims.session_id, expected_sid
                )));
            }
        }
        if claims.nonce.trim().is_empty() {
            return Err(DomainError::TokenVerification(
                "token nonce must not be empty".to_string(),
            ));
        }
        if claims.issued_at_ms > claims.expires_at_ms {
            return Err(DomainError::TokenVerification(
                "token issued_at_ms exceeds expires_at_ms".to_string(),
            ));
        }
        if claims.expires_at_ms <= now_ms {
            return Err(DomainError::TokenVerification(
                "capability token has expired".to_string(),
            ));
        }
        if claims.hwnd_allowlist.is_empty() {
            return Err(DomainError::TokenVerification(
                "token hwnd_allowlist must not be empty".to_string(),
            ));
        }
        if !self.used_nonces.insert(claims.nonce.clone()) {
            return Err(DomainError::TokenVerification(
                "capability token nonce replay detected".to_string(),
            ));
        }

        self.panic_flagged = false;
        self.auth_generation = self.auth_generation.wrapping_add(1);
        self.active_claims = Some(claims);
        tracing::info!(
            session_id = %self.active_claims.as_ref().map_or("", |c| c.session_id.as_str()),
            allowlist_len = self.active_claims.as_ref().map_or(0, |c| c.hwnd_allowlist.len()),
            "capability token activated for Presenting.Auto"
        );
        Ok(self
            .active_claims
            .as_ref()
            .expect("active_claims was just set"))
    }

    /// Re-verifies panic flag, token expiration, and foreground `HWND` before every chunk.
    pub fn check_chunk_preconditions(
        &self,
        foreground_hwnd: u64,
        now_ms: u64,
    ) -> Result<(), AbortReason> {
        if self.panic_flagged {
            return Err(AbortReason::PanicHotkey);
        }
        let Some(claims) = &self.active_claims else {
            return Err(AbortReason::InvalidToken);
        };
        if claims.expires_at_ms <= now_ms {
            return Err(AbortReason::InvalidToken);
        }
        if !claims.hwnd_allowlist.contains(&foreground_hwnd) {
            return Err(AbortReason::HwndMismatch);
        }
        Ok(())
    }

    /// Marks the gate as panic-aborted, revokes active claims, and invalidates the
    /// current authorization generation immediately.
    pub fn trigger_panic(&mut self) {
        self.panic_flagged = true;
        self.active_claims = None;
        self.auth_generation = self.auth_generation.wrapping_add(1);
    }

    /// Revokes the active capability token and invalidates the current authorization
    /// generation without flagging panic (e.g., on `HwndMismatch` or `Idle`).
    pub fn revoke_active_token(&mut self) {
        self.active_claims = None;
        self.auth_generation = self.auth_generation.wrapping_add(1);
    }

    /// Clears panic flag and active claims when returning to a clean manual/idle state,
    /// advancing the authorization generation so prior batches cannot resume.
    pub fn reset_containment(&mut self) {
        self.panic_flagged = false;
        self.active_claims = None;
        self.auth_generation = self.auth_generation.wrapping_add(1);
    }

    /// Returns the currently active claims, if any.
    #[must_use]
    pub const fn active_claims(&self) -> Option<&CapabilityTokenClaims> {
        self.active_claims.as_ref()
    }
}

/// Splits `text` into UTF-8 `char`-safe chunks of at most `max_chars` (default `25`),
/// preserving `< min_chars` (`< 15`) final tail chunks and rejecting empty payloads.
pub fn chunk_text_utf8(
    text: &str,
    min_chars: usize,
    max_chars: usize,
) -> Result<Vec<String>, DomainError> {
    if text.is_empty() {
        return Err(DomainError::EmptyBatchPayload);
    }

    let min_c = min_chars.max(1);
    let max_c = max_chars.max(min_c);

    let mut chunks = Vec::new();
    let mut start_byte = 0usize;
    let mut char_count = 0usize;

    for (byte_idx, ch) in text.char_indices() {
        if char_count == max_c {
            chunks.push(text[start_byte..byte_idx].to_string());
            start_byte = byte_idx;
            char_count = 0;
        }
        char_count += 1;
        let _ = ch;
    }

    if start_byte < text.len() {
        chunks.push(text[start_byte..].to_string());
    }

    Ok(chunks)
}

/// Outcome of a single [`StatefulBatchDispatcher`] step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BatchStepOutcome {
    Dispatched {
        chunk_chars: usize,
        remaining_chunks: usize,
    },
    Completed,
}

/// Error returned by [`StatefulBatchDispatcher::dispatch_next`], preserving the original
/// abort reason or adapter failure alongside any `abort_and_flush()` cleanup error.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum BatchDispatchError {
    #[error("batch containment abort ({reason:?})")]
    ContainmentAbort {
        reason: AbortReason,
        flush_error: Option<String>,
    },
    #[error("batch authorization is stale or belongs to a different policy gate")]
    StaleBatch,
    #[error("input adapter failure during {operation}: {message}")]
    AdapterFailure {
        operation: &'static str,
        message: String,
        flush_error: Option<String>,
    },
}

impl BatchDispatchError {
    /// Returns the containment [`AbortReason`] if this error was a policy/containment abort.
    #[must_use]
    pub const fn abort_reason(&self) -> Option<AbortReason> {
        match self {
            Self::ContainmentAbort { reason, .. } => Some(*reason),
            Self::StaleBatch => Some(AbortReason::InvalidToken),
            Self::AdapterFailure { .. } => None,
        }
    }

    /// Returns any `abort_and_flush()` cleanup error observed during fail-closed abort.
    #[must_use]
    pub fn flush_error(&self) -> Option<&str> {
        match self {
            Self::ContainmentAbort { flush_error, .. }
            | Self::AdapterFailure { flush_error, .. } => flush_error.as_deref(),
            Self::StaleBatch => None,
        }
    }
}

impl From<BatchDispatchError> for DomainError {
    fn from(err: BatchDispatchError) -> Self {
        match err {
            BatchDispatchError::ContainmentAbort {
                reason,
                flush_error: None,
            } => Self::ContainmentAbort(reason),
            BatchDispatchError::ContainmentAbort {
                reason,
                flush_error: Some(flush_err),
            } => Self::ContainmentAbortWithFlushError {
                reason,
                flush_error: flush_err,
            },
            BatchDispatchError::StaleBatch => Self::ContainmentAbort(AbortReason::InvalidToken),
            BatchDispatchError::AdapterFailure {
                operation,
                message,
                flush_error,
            } => Self::BatchAdapterFailure {
                operation: operation.to_string(),
                message,
                flush_error,
            },
        }
    }
}

/// Stateful `15–25` char batch dispatcher that re-verifies foreground `HWND`, token TTL,
/// authorization generation, and panic state before every chunk.
#[derive(Debug, Clone)]
pub struct StatefulBatchDispatcher {
    pending_chunks: VecDeque<String>,
    dispatched_chars: usize,
    #[cfg_attr(not(feature = "profile-a-auto-capable"), allow(dead_code))]
    target_hwnd: Option<u64>,
    #[cfg_attr(not(feature = "profile-a-auto-capable"), allow(dead_code))]
    bound_gate_id: u64,
    #[cfg_attr(not(feature = "profile-a-auto-capable"), allow(dead_code))]
    bound_generation: u64,
    terminal_abort: Option<BatchDispatchError>,
}

impl StatefulBatchDispatcher {
    /// Creates a new dispatcher bound to the gate's identity and current authorization generation.
    pub fn new_for_gate(text: &str, gate: &ExecutionPolicyGate) -> Result<Self, DomainError> {
        let chunks = chunk_text_utf8(text, CHUNK_MIN_CHARS, CHUNK_MAX_CHARS)?;
        Ok(Self {
            pending_chunks: VecDeque::from(chunks),
            dispatched_chars: 0,
            target_hwnd: None,
            bound_gate_id: gate.gate_id(),
            bound_generation: gate.auth_generation(),
            terminal_abort: None,
        })
    }

    /// Returns whether this dispatcher has already recorded a terminal abort.
    #[must_use]
    pub const fn has_terminal_abort(&self) -> bool {
        self.terminal_abort.is_some()
    }

    /// Returns the number of remaining chunks in the queue.
    #[must_use]
    pub fn remaining_chunks(&self) -> usize {
        self.pending_chunks.len()
    }

    /// Returns total characters successfully dispatched so far.
    #[must_use]
    pub const fn dispatched_chars(&self) -> usize {
        self.dispatched_chars
    }

    /// Immediately flushes all pending chunks (called on containment abort).
    pub fn flush(&mut self) {
        self.pending_chunks.clear();
    }

    #[cfg(feature = "profile-a-auto-capable")]
    fn abort_with_reason(
        &mut self,
        gate: &mut ExecutionPolicyGate,
        input: &mut dyn InputPort,
        reason: AbortReason,
    ) -> BatchDispatchError {
        self.flush();
        gate.revoke_active_token();
        let flush_error = input.abort_and_flush().err().map(|e| e.to_string());
        let err = BatchDispatchError::ContainmentAbort {
            reason,
            flush_error,
        };
        self.terminal_abort = Some(err.clone());
        err
    }

    #[cfg(feature = "profile-a-auto-capable")]
    fn abort_with_adapter_error(
        &mut self,
        gate: &mut ExecutionPolicyGate,
        input: &mut dyn InputPort,
        operation: &'static str,
        message: String,
    ) -> BatchDispatchError {
        self.flush();
        gate.revoke_active_token();
        let flush_error = input.abort_and_flush().err().map(|e| e.to_string());
        let err = BatchDispatchError::AdapterFailure {
            operation,
            message,
            flush_error,
        };
        self.terminal_abort = Some(err.clone());
        err
    }

    /// Dispatches the next chunk only after re-verifying `HWND` (bound to the batch's verified
    /// target window), token TTL, authorization generation, and panic state.
    /// On any failure, flushes the queue, revokes the active token, and calls
    /// `input.abort_and_flush()` with zero chars leaked.
    #[cfg(feature = "profile-a-auto-capable")]
    pub fn dispatch_next(
        &mut self,
        gate: &mut ExecutionPolicyGate,
        input: &mut dyn InputPort,
        clock: &dyn MonotonicClock,
    ) -> Result<BatchStepOutcome, BatchDispatchError> {
        if let Some(abort) = &self.terminal_abort {
            return Err(abort.clone());
        }
        if self.pending_chunks.is_empty() {
            return Ok(BatchStepOutcome::Completed);
        }

        if gate.gate_id() != self.bound_gate_id {
            self.flush();
            let err = BatchDispatchError::StaleBatch;
            self.terminal_abort = Some(err.clone());
            return Err(err);
        }

        if gate.is_panic_flagged() {
            return Err(self.abort_with_reason(gate, input, AbortReason::PanicHotkey));
        }

        if self.bound_generation != gate.auth_generation() {
            self.flush();
            let err = BatchDispatchError::StaleBatch;
            self.terminal_abort = Some(err.clone());
            return Err(err);
        }

        let hwnd = match input.foreground_hwnd() {
            Ok(h) => h,
            Err(err @ DomainError::HwndMismatch { .. }) => {
                tracing::warn!(error = %err, "foreground_hwnd reported HWND mismatch");
                return Err(self.abort_with_reason(gate, input, AbortReason::HwndMismatch));
            }
            Err(err) => {
                tracing::warn!(error = %err, "foreground_hwnd adapter error");
                return Err(self.abort_with_adapter_error(
                    gate,
                    input,
                    "foreground_hwnd",
                    err.to_string(),
                ));
            }
        };

        let now_ms = clock.now_ms();

        if let Err(reason) = gate.check_chunk_preconditions(hwnd, now_ms) {
            tracing::warn!(
                reason = reason.as_str(),
                hwnd = hwnd,
                "mid-batch containment abort triggered before chunk dispatch"
            );
            return Err(self.abort_with_reason(gate, input, reason));
        }

        if let Some(expected_hwnd) = self.target_hwnd {
            if hwnd != expected_hwnd {
                tracing::warn!(
                    expected_hwnd = expected_hwnd,
                    actual_hwnd = hwnd,
                    "mid-batch target HWND changed"
                );
                return Err(self.abort_with_reason(gate, input, AbortReason::HwndMismatch));
            }
        } else {
            self.target_hwnd = Some(hwnd);
        }

        let chunk = self
            .pending_chunks
            .pop_front()
            .expect("front chunk verified present");
        let chunk_chars = chunk.chars().count();

        if let Err(err) = input.send_text_chunk(hwnd, &chunk) {
            return match err {
                DomainError::HwndMismatch { .. } => {
                    Err(self.abort_with_reason(gate, input, AbortReason::HwndMismatch))
                }
                other => Err(self.abort_with_adapter_error(
                    gate,
                    input,
                    "send_text_chunk",
                    other.to_string(),
                )),
            };
        }

        self.dispatched_chars += chunk_chars;

        if self.pending_chunks.is_empty() {
            Ok(BatchStepOutcome::Completed)
        } else {
            Ok(BatchStepOutcome::Dispatched {
                chunk_chars,
                remaining_chunks: self.pending_chunks.len(),
            })
        }
    }
}
