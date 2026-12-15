//! Deterministic session FSM with fail-closed containment and first-run consent gate.

use serde::{Deserialize, Serialize};

use crate::policy::ExecutionPolicyGate;
use crate::ports::{AiMode, AssistantSuggestion, TokenVerifier};
use crate::{AbortReason, DomainError, DomainMetricsSnapshot};

/// Sub-mode when presenting suggestions to the operator.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresentingMode {
    Manual,
    Auto,
}

/// Deterministic states of the Bulaba session lifecycle.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FsmState {
    Idle,
    Capturing,
    Inferring,
    Presenting(PresentingMode),
    ContainmentAborting { reason: AbortReason },
}

impl FsmState {
    /// Returns a human-readable state name for diagnostics and structured logs.
    #[must_use]
    pub const fn label(&self) -> &'static str {
        match self {
            Self::Idle => "Idle",
            Self::Capturing => "Capturing",
            Self::Inferring => "Inferring",
            Self::Presenting(PresentingMode::Manual) => "Presenting.Manual",
            Self::Presenting(PresentingMode::Auto) => "Presenting.Auto",
            Self::ContainmentAborting { .. } => "Containment.Aborting",
        }
    }
}

/// Events driving deterministic [`SessionFsm`] transitions.
#[derive(Debug, Clone, PartialEq)]
pub enum FsmEvent {
    GrantCaptureConsent {
        accepted: bool,
    },
    SetAiMode {
        mode: AiMode,
        consent_confirmed: bool,
    },
    TriggerCapture,
    CaptureCompleted,
    InferenceCompleted {
        suggestion: AssistantSuggestion,
    },
    InferenceFailedSchema,
    RequestAutoMode {
        ui_toggle: bool,
        os_permission_ok: bool,
        raw_token: String,
        now_ms: u64,
    },
    PanicAbort,
    HwndMismatch,
    InvalidToken,
    ContainmentCompleted {
        revert_to_idle: bool,
    },
    DismissToIdle,
}

impl FsmEvent {
    const fn label(&self) -> &'static str {
        match self {
            Self::GrantCaptureConsent { .. } => "GrantCaptureConsent",
            Self::SetAiMode { .. } => "SetAiMode",
            Self::TriggerCapture => "TriggerCapture",
            Self::CaptureCompleted => "CaptureCompleted",
            Self::InferenceCompleted { .. } => "InferenceCompleted",
            Self::InferenceFailedSchema => "InferenceFailedSchema",
            Self::RequestAutoMode { .. } => "RequestAutoMode",
            Self::PanicAbort => "PanicAbort",
            Self::HwndMismatch => "HwndMismatch",
            Self::InvalidToken => "InvalidToken",
            Self::ContainmentCompleted { .. } => "ContainmentCompleted",
            Self::DismissToIdle => "DismissToIdle",
        }
    }
}

/// Pure deterministic FSM governing capture consent, AI mode, presentation, and containment.
#[derive(Debug)]
pub struct SessionFsm {
    session_id: String,
    state: FsmState,
    ai_mode: AiMode,
    capture_consent_granted: bool,
    cloud_consent_granted: bool,
    policy_gate: ExecutionPolicyGate,
    metrics: DomainMetricsSnapshot,
}

impl SessionFsm {
    /// Boots a new session in `Idle` with `Local` AI mode and zero consent granted.
    #[must_use]
    pub fn new(session_id: impl Into<String>) -> Self {
        Self {
            session_id: session_id.into(),
            state: FsmState::Idle,
            ai_mode: AiMode::Local,
            capture_consent_granted: false,
            cloud_consent_granted: false,
            policy_gate: ExecutionPolicyGate::new(),
            metrics: DomainMetricsSnapshot::default(),
        }
    }

    /// Current FSM state.
    #[must_use]
    pub const fn state(&self) -> FsmState {
        self.state
    }

    /// Active AI mode (`Local` by default).
    #[must_use]
    pub const fn ai_mode(&self) -> AiMode {
        self.ai_mode
    }

    /// Whether first-run capture consent has been granted.
    #[must_use]
    pub const fn capture_consent_granted(&self) -> bool {
        self.capture_consent_granted
    }

    /// Whether explicit Cloud Mode opt-in has been confirmed.
    #[must_use]
    pub const fn cloud_consent_granted(&self) -> bool {
        self.cloud_consent_granted
    }

    /// Immutable reference to the execution policy gate.
    #[must_use]
    pub const fn policy_gate(&self) -> &ExecutionPolicyGate {
        &self.policy_gate
    }

    /// Mutable reference to the execution policy gate.
    pub fn policy_gate_mut(&mut self) -> &mut ExecutionPolicyGate {
        &mut self.policy_gate
    }

    /// Current observability metrics snapshot.
    #[must_use]
    pub const fn metrics(&self) -> &DomainMetricsSnapshot {
        &self.metrics
    }

    /// Applies an [`FsmEvent`] deterministically, enforcing fail-closed containment.
    pub fn apply(
        &mut self,
        event: FsmEvent,
        verifier: Option<&dyn TokenVerifier>,
    ) -> Result<FsmState, DomainError> {
        let event_label = event.label();
        match event {
            FsmEvent::GrantCaptureConsent { accepted } => {
                self.capture_consent_granted = accepted;
                if !accepted && self.state != FsmState::Idle {
                    self.policy_gate.reset_containment();
                    self.state = FsmState::Idle;
                }
                tracing::info!(
                    session_id = %self.session_id,
                    accepted = accepted,
                    state = self.state.label(),
                    "capture consent updated"
                );
                Ok(self.state)
            }

            FsmEvent::SetAiMode {
                mode,
                consent_confirmed,
            } => match mode {
                AiMode::Local => {
                    self.ai_mode = AiMode::Local;
                    Ok(self.state)
                }
                AiMode::Cloud => {
                    if !consent_confirmed {
                        return Err(DomainError::CloudConsentRequired);
                    }
                    self.cloud_consent_granted = true;
                    self.ai_mode = AiMode::Cloud;
                    Ok(self.state)
                }
            },

            FsmEvent::TriggerCapture => {
                if !self.capture_consent_granted {
                    return Err(DomainError::ConsentRequired);
                }
                match self.state {
                    FsmState::Idle | FsmState::Presenting(PresentingMode::Manual) => {
                        self.state = FsmState::Capturing;
                        Ok(self.state)
                    }
                    FsmState::Presenting(PresentingMode::Auto) => {
                        self.policy_gate.revoke_active_token();
                        self.state = FsmState::Capturing;
                        Ok(self.state)
                    }
                    other => Err(DomainError::InvalidTransition {
                        from: other.label().to_string(),
                        event: event_label.to_string(),
                    }),
                }
            }

            FsmEvent::CaptureCompleted => match self.state {
                FsmState::Capturing => {
                    self.state = FsmState::Inferring;
                    Ok(self.state)
                }
                other => Err(DomainError::InvalidTransition {
                    from: other.label().to_string(),
                    event: event_label.to_string(),
                }),
            },

            FsmEvent::InferenceCompleted { suggestion } => match self.state {
                FsmState::Inferring => {
                    if let Err(err) = suggestion.validate() {
                        self.enter_containment(AbortReason::SchemaFail);
                        tracing::warn!(
                            session_id = %self.session_id,
                            reason = AbortReason::SchemaFail.as_str(),
                            error = %err,
                            "inference output failed fail-closed schema validation"
                        );
                        return Ok(self.state);
                    }
                    // Always boot presentation into Presenting.Manual; Auto requires explicit 3-gate promotion.
                    self.state = FsmState::Presenting(PresentingMode::Manual);
                    Ok(self.state)
                }
                other => Err(DomainError::InvalidTransition {
                    from: other.label().to_string(),
                    event: event_label.to_string(),
                }),
            },

            FsmEvent::InferenceFailedSchema => match self.state {
                FsmState::Inferring => {
                    self.enter_containment(AbortReason::SchemaFail);
                    Ok(self.state)
                }
                other => Err(DomainError::InvalidTransition {
                    from: other.label().to_string(),
                    event: event_label.to_string(),
                }),
            },

            FsmEvent::RequestAutoMode {
                ui_toggle,
                os_permission_ok,
                raw_token,
                now_ms,
            } => self.handle_auto_mode_request(
                ui_toggle,
                os_permission_ok,
                &raw_token,
                now_ms,
                verifier,
            ),

            FsmEvent::PanicAbort => match self.state {
                FsmState::Capturing | FsmState::Inferring | FsmState::Presenting(_) => {
                    self.policy_gate.trigger_panic();
                    self.enter_containment(AbortReason::PanicHotkey);
                    Ok(self.state)
                }
                FsmState::Idle | FsmState::ContainmentAborting { .. } => Ok(self.state),
            },

            FsmEvent::HwndMismatch => match self.state {
                FsmState::Presenting(PresentingMode::Auto) => {
                    self.policy_gate.revoke_active_token();
                    self.enter_containment(AbortReason::HwndMismatch);
                    Ok(self.state)
                }
                other => Err(DomainError::InvalidTransition {
                    from: other.label().to_string(),
                    event: event_label.to_string(),
                }),
            },

            FsmEvent::InvalidToken => match self.state {
                FsmState::Presenting(PresentingMode::Auto) => {
                    self.policy_gate.revoke_active_token();
                    self.enter_containment(AbortReason::InvalidToken);
                    Ok(self.state)
                }
                other => Err(DomainError::InvalidTransition {
                    from: other.label().to_string(),
                    event: event_label.to_string(),
                }),
            },

            FsmEvent::ContainmentCompleted { revert_to_idle } => match self.state {
                FsmState::ContainmentAborting { .. } => {
                    self.policy_gate.reset_containment();
                    self.state = if revert_to_idle {
                        FsmState::Idle
                    } else {
                        FsmState::Presenting(PresentingMode::Manual)
                    };
                    Ok(self.state)
                }
                other => Err(DomainError::InvalidTransition {
                    from: other.label().to_string(),
                    event: event_label.to_string(),
                }),
            },

            FsmEvent::DismissToIdle => {
                self.policy_gate.reset_containment();
                self.state = FsmState::Idle;
                Ok(self.state)
            }
        }
    }

    fn enter_containment(&mut self, reason: AbortReason) {
        self.metrics.record_abort(reason);
        self.state = FsmState::ContainmentAborting { reason };
        tracing::warn!(
            session_id = %self.session_id,
            reason = reason.as_str(),
            "entered Containment.Aborting"
        );
    }

    #[cfg(not(feature = "profile-a-auto-capable"))]
    fn handle_auto_mode_request(
        &mut self,
        _ui_toggle: bool,
        _os_permission_ok: bool,
        _raw_token: &str,
        _now_ms: u64,
        _verifier: Option<&dyn TokenVerifier>,
    ) -> Result<FsmState, DomainError> {
        Err(DomainError::AutoCapabilityDisabled)
    }

    #[cfg(feature = "profile-a-auto-capable")]
    fn handle_auto_mode_request(
        &mut self,
        ui_toggle: bool,
        os_permission_ok: bool,
        raw_token: &str,
        now_ms: u64,
        verifier: Option<&dyn TokenVerifier>,
    ) -> Result<FsmState, DomainError> {
        let FsmState::Presenting(PresentingMode::Manual) = self.state else {
            return Err(DomainError::InvalidTransition {
                from: self.state.label().to_string(),
                event: "RequestAutoMode".to_string(),
            });
        };

        if !ui_toggle || !os_permission_ok {
            return Ok(FsmState::Presenting(PresentingMode::Manual));
        }

        let Some(token_verifier) = verifier else {
            self.enter_containment(AbortReason::InvalidToken);
            return Ok(self.state);
        };

        match self
            .policy_gate
            .validate_and_activate_token_for_session(
                token_verifier,
                raw_token,
                &self.session_id,
                now_ms,
            )
        {
            Ok(_) => {
                self.state = FsmState::Presenting(PresentingMode::Auto);
                tracing::info!(
                    session_id = %self.session_id,
                    state = self.state.label(),
                    "promoted to Presenting.Auto after 3-precondition gate"
                );
                Ok(self.state)
            }
            Err(_) => {
                self.enter_containment(AbortReason::InvalidToken);
                Ok(self.state)
            }
        }
    }

    /// Single entry point for dispatching the next batch chunk within this session.
    ///
    /// Owns both [`crate::policy::StatefulBatchDispatcher::dispatch_next`] and the
    /// corresponding fail-closed FSM transition (`FsmEvent::HwndMismatch`,
    /// `FsmEvent::InvalidToken`, or `FsmEvent::PanicAbort`) whenever an abort occurs.
    #[cfg(feature = "profile-a-auto-capable")]
    pub fn dispatch_next_batch_chunk(
        &mut self,
        dispatcher: &mut crate::policy::StatefulBatchDispatcher,
        input: &mut dyn crate::ports::InputPort,
        clock: &dyn crate::clock::MonotonicClock,
    ) -> Result<crate::policy::BatchStepOutcome, crate::policy::BatchDispatchError> {
        let was_already_aborted = dispatcher.has_terminal_abort();
        match dispatcher.dispatch_next(&mut self.policy_gate, input, clock) {
            Ok(outcome) => Ok(outcome),
            Err(err) => {
                if was_already_aborted
                    || matches!(err, crate::policy::BatchDispatchError::StaleBatch)
                {
                    return Err(err);
                }
                match err.abort_reason() {
                    Some(AbortReason::HwndMismatch) => {
                        let _ = self.apply(FsmEvent::HwndMismatch, None);
                    }
                    Some(AbortReason::InvalidToken) => {
                        let _ = self.apply(FsmEvent::InvalidToken, None);
                    }
                    Some(AbortReason::PanicHotkey) => {
                        let _ = self.apply(FsmEvent::PanicAbort, None);
                    }
                    Some(AbortReason::SchemaFail) | None => {
                        if matches!(self.state, FsmState::Presenting(PresentingMode::Auto)) {
                            let _ = self.apply(FsmEvent::InvalidToken, None);
                        }
                    }
                }
                Err(err)
            }
        }
    }
}
