//! Execution Policy Gate: capability token verification, anti-replay,
//! UTF-8 safe `15–25` char chunking, and `< 50 ms` containment abort triggers.

use std::collections::{HashSet, VecDeque};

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

/// Validates capability tokens, tracks single-session nonces, and gates `Presenting.Auto`.
#[derive(Debug, Default)]
pub struct ExecutionPolicyGate {
    active_claims: Option<CapabilityTokenClaims>,
    used_nonces: HashSet<String>,
    panic_flagged: bool,
}

impl ExecutionPolicyGate {
    /// Creates a new policy gate with no active capability token.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Verifies a raw capability token via [`TokenVerifier`], enforces TTL, non-empty
    /// `hwnd_allowlist`, and single-session `nonce` anti-replay.
    pub fn validate_and_activate_token(
        &mut self,
        verifier: &dyn TokenVerifier,
        raw_token: &str,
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

    /// Marks the gate as panic-aborted and revokes active claims immediately.
    pub fn trigger_panic(&mut self) {
        self.panic_flagged = true;
        self.active_claims = None;
    }

    /// Revokes the active capability token without flagging panic (e.g., on `HwndMismatch` or `Idle`).
    pub fn revoke_active_token(&mut self) {
        self.active_claims = None;
    }

    /// Clears panic flag and active claims when returning to a clean manual/idle state.
    pub fn reset_containment(&mut self) {
        self.panic_flagged = false;
        self.active_claims = None;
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

/// Stateful `15–25` char batch dispatcher that re-verifies foreground `HWND`, token TTL,
/// and panic state before every chunk.
#[derive(Debug, Clone)]
pub struct StatefulBatchDispatcher {
    pending_chunks: VecDeque<String>,
    dispatched_chunks: usize,
    dispatched_chars: usize,
}

impl StatefulBatchDispatcher {
    /// Creates a new dispatcher by splitting `text` into UTF-8 safe `15–25` char chunks.
    pub fn new(text: &str) -> Result<Self, DomainError> {
        let chunks = chunk_text_utf8(text, CHUNK_MIN_CHARS, CHUNK_MAX_CHARS)?;
        Ok(Self {
            pending_chunks: VecDeque::from(chunks),
            dispatched_chunks: 0,
            dispatched_chars: 0,
        })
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

    /// Dispatches the next chunk only after re-verifying `HWND`, token TTL, and panic state.
    /// On any failure, flushes the queue and calls `input.abort_and_flush()` with zero chars leaked.
    #[cfg(feature = "profile-a-auto-capable")]
    pub fn dispatch_next(
        &mut self,
        gate: &mut ExecutionPolicyGate,
        input: &mut dyn InputPort,
        clock: &dyn MonotonicClock,
    ) -> Result<BatchStepOutcome, AbortReason> {
        if self.pending_chunks.is_empty() {
            return Ok(BatchStepOutcome::Completed);
        }

        let now_ms = clock.now_ms();
        let hwnd = match input.foreground_hwnd() {
            Ok(h) => h,
            Err(_) => {
                self.flush();
                gate.revoke_active_token();
                let _ = input.abort_and_flush();
                return Err(AbortReason::HwndMismatch);
            }
        };

        if let Err(reason) = gate.check_chunk_preconditions(hwnd, now_ms) {
            self.flush();
            gate.revoke_active_token();
            let _ = input.abort_and_flush();
            tracing::warn!(
                reason = reason.as_str(),
                hwnd = hwnd,
                "mid-batch containment abort triggered before chunk dispatch"
            );
            return Err(reason);
        }

        let chunk = self
            .pending_chunks
            .pop_front()
            .expect("front chunk verified present");
        let chunk_chars = chunk.chars().count();

        if input.send_text_chunk(hwnd, &chunk).is_err() {
            self.flush();
            gate.revoke_active_token();
            let _ = input.abort_and_flush();
            return Err(AbortReason::HwndMismatch);
        }

        self.dispatched_chunks += 1;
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
