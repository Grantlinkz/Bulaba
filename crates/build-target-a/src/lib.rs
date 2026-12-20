//! `build-target-a` — Windows Same-OS Overlay host (Tauri v2, `profile-a-auto-capable`).
//!
//! Boots fail-closed into `FsmState::Idle`, `AiMode::Local` (`127.0.0.1`), and
//! `Presenting.Manual` as the default presentation sub-mode.

pub mod pipeline;
pub mod token;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use adapters_windows::input::{
    get_foreground_hwnd_raw, list_target_windows as list_windows_win32, preflight_os_input_ready,
    InterruptibleAbortSignal, PanicHotkeyListener, TargetWindowInfo, WindowsInputAdapter,
};
use adapters_windows::overlay::InteractiveRect;
use adapters_windows::WindowsCredentialProvider;
use ai_router::{AiRouter, AiRouterConfig};
use core_domain::clock::MonotonicClock;
use core_domain::fsm::{FsmEvent, FsmState, PresentingMode, SessionFsm};
use core_domain::policy::{BatchStepOutcome, StatefulBatchDispatcher};
use core_domain::ports::{
    ActionType, AiMode, AssistantSuggestion, InferenceRequest, InputPort, ProposedAction,
};
use core_domain::router::{Modality, Persona, PromptRouter};
use core_domain::{AbortReason, DomainError};
use serde::{Deserialize, Serialize};
use tauri::{Emitter, Manager};
use tokio::sync::RwLock;

use crate::pipeline::{
    ingest_media_step, run_vad_inference_cycle_with_turn, AvSyncStatusEvent, MediaPipelineState,
    StdMonotonicClock, VadInferenceContext, VadInferenceOutcome,
};
use crate::token::{HmacCapabilityAuthority, DEFAULT_CAPABILITY_TTL_MS};

/// Tauri event names (Backend -> UI).
pub const EVENT_FSM_STATE_CHANGED: &str = "fsm://state-changed";
pub const EVENT_AI_SUGGESTION_READY: &str = "ai://suggestion-ready";
pub const EVENT_MEDIA_AV_SYNC_STATUS: &str = "media://av-sync-status";

/// Snapshot returned by `get_session_state` and state-mutating IPC commands.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionStateSnapshot {
    pub session_id: String,
    pub state: String,
    pub ai_mode: AiMode,
    pub capture_consent_granted: bool,
    pub cloud_consent_granted: bool,
    pub os_input_permission_ready: bool,
    pub abort_reason: Option<String>,
    #[serde(default)]
    pub revision: u64,
    #[serde(default)]
    pub capture_paused: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub buffers_purged: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleanup_error: Option<String>,
}

/// Payload emitted on `fsm://state-changed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FsmStateChangedEvent {
    pub snapshot: SessionStateSnapshot,
}

/// Result returned by `panic_abort`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanicAbortResult {
    pub snapshot: SessionStateSnapshot,
    pub panic_abort_latency_ms: u64,
    pub buffers_purged: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cleanup_error: Option<String>,
}

/// Result returned by `issue_capability_token`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct IssuedCapabilityToken {
    pub capability_token: String,
    pub expires_at_ms: u64,
    pub hwnd_allowlist: Vec<u64>,
}

#[derive(Debug, Default)]
struct SessionExtras {
    authorized_hwnd_allowlist: Option<Vec<u64>>,
    last_abort_reason: Option<AbortReason>,
    revision: u64,
}

/// Shared backend state managed by Tauri v2.
pub struct AppState {
    pub session_id: String,
    pub fsm: Mutex<SessionFsm>,
    extras: Mutex<SessionExtras>,
    pub media: Mutex<MediaPipelineState>,
    pub ai_router: Arc<RwLock<AiRouter>>,
    pub ai_mode_lock: tokio::sync::Mutex<()>,
    pub token_authority: Arc<HmacCapabilityAuthority>,
    pub clock: Arc<StdMonotonicClock>,
    pub input_abort_signal: InterruptibleAbortSignal,
    pub input_adapter: Mutex<WindowsInputAdapter>,
    os_input_ready_override: Option<bool>,
    panic_hotkey_registered: AtomicBool,
    capture_pause_state: AtomicU64,
    capability_ttl_ms: u64,
    pub inference_turn_id: AtomicU64,
    pub capture_generation: AtomicU64,
    trace_counter: AtomicU64,
}

impl AppState {
    /// Initializes `AppState` with fail-closed defaults (`Idle`, `Local`, zero consent)
    /// and environment-configured router/credential settings.
    pub fn new(session_id: impl Into<String>) -> Result<Self, DomainError> {
        let session_id = session_id.into();
        let cred_prefix =
            ai_router::env::env_string("BULABA_CREDENTIAL_PREFIX").unwrap_or_else(|| {
                adapters_windows::credentials::DEFAULT_CREDENTIAL_PREFIX.to_string()
            });
        let credentials = Arc::new(WindowsCredentialProvider::new(cred_prefix));
        let token_authority = Arc::new(HmacCapabilityAuthority::from_credentials_or_ephemeral(
            credentials.as_ref(),
        )?);
        let router = AiRouter::new(AiRouterConfig::from_env(), credentials)?;
        let abort_signal = InterruptibleAbortSignal::new();
        let adapter = WindowsInputAdapter::new(abort_signal.clone());
        Self::with_components_and_input(
            session_id,
            router,
            token_authority,
            abort_signal,
            adapter,
            None,
        )
    }

    /// Initializes `AppState` with explicit router and token authority (used in tests;
    /// defaults `os_input_permission_ready` to `false` for deterministic CI).
    pub fn with_components(
        session_id: impl Into<String>,
        router: AiRouter,
        token_authority: Arc<HmacCapabilityAuthority>,
    ) -> Result<Self, DomainError> {
        let abort_signal = InterruptibleAbortSignal::new();
        let adapter = WindowsInputAdapter::new(abort_signal.clone());
        Self::with_components_and_input(
            session_id,
            router,
            token_authority,
            abort_signal,
            adapter,
            Some(false),
        )
    }

    /// Initializes `AppState` with explicit input adapter and optional OS-readiness override
    /// for deterministic headless testing of `Presenting.Auto` and containment.
    pub fn with_components_and_input(
        session_id: impl Into<String>,
        router: AiRouter,
        token_authority: Arc<HmacCapabilityAuthority>,
        input_abort_signal: InterruptibleAbortSignal,
        input_adapter: WindowsInputAdapter,
        os_input_ready_override: Option<bool>,
    ) -> Result<Self, DomainError> {
        let session_id = session_id.into();
        let capability_ttl_ms = ai_router::env::env_positive_u64("BULABA_CAPABILITY_TTL_MS")
            .unwrap_or(DEFAULT_CAPABILITY_TTL_MS);
        Ok(Self {
            fsm: Mutex::new(SessionFsm::new(session_id.clone())),
            extras: Mutex::new(SessionExtras::default()),
            media: Mutex::new(MediaPipelineState::default()),
            ai_router: Arc::new(RwLock::new(router)),
            ai_mode_lock: tokio::sync::Mutex::new(()),
            token_authority,
            clock: Arc::new(StdMonotonicClock::new()),
            input_abort_signal,
            input_adapter: Mutex::new(input_adapter),
            os_input_ready_override,
            panic_hotkey_registered: AtomicBool::new(os_input_ready_override.is_some()),
            capture_pause_state: AtomicU64::new(0),
            capability_ttl_ms,
            session_id,
            inference_turn_id: AtomicU64::new(0),
            capture_generation: AtomicU64::new(0),
            trace_counter: AtomicU64::new(1),
        })
    }

    /// Generates a monotonic trace identifier for inference/capture turns.
    #[must_use]
    pub fn next_trace_id(&self) -> String {
        let seq = self.trace_counter.fetch_add(1, Ordering::Relaxed);
        format!("{}-trace-{seq}", self.session_id)
    }

    /// Records whether the global `Ctrl+Shift+Escape` panic hotkey is active.
    pub fn set_panic_hotkey_registered(&self, registered: bool) {
        self.panic_hotkey_registered
            .store(registered, Ordering::Release);
    }

    /// Returns `true` when capture is currently paused due to panic abort.
    #[must_use]
    pub fn is_capture_paused(&self) -> bool {
        (self.capture_pause_state.load(Ordering::Acquire) & 1) != 0
    }

    /// Returns the monotonic pause epoch incremented on every panic abort.
    #[must_use]
    pub fn capture_pause_epoch(&self) -> u64 {
        self.capture_pause_state.load(Ordering::Acquire) >> 1
    }

    /// Atomically pauses capture and advances the pause epoch.
    pub fn pause_capture_on_panic(&self) {
        let mut cur = self.capture_pause_state.load(Ordering::Acquire);
        loop {
            let next_epoch = (cur >> 1).wrapping_add(1);
            let next = (next_epoch << 1) | 1;
            match self.capture_pause_state.compare_exchange_weak(
                cur,
                next,
                Ordering::SeqCst,
                Ordering::Acquire,
            ) {
                Ok(_) => break,
                Err(actual) => cur = actual,
            }
        }
    }

    /// Clears the panic capture pause only if `capture_pause_state` is still at `expected_epoch`.
    #[must_use]
    pub fn rearm_capture_if_epoch(&self, expected_epoch: u64) -> bool {
        let mut cur = self.capture_pause_state.load(Ordering::Acquire);
        loop {
            if (cur >> 1) != expected_epoch {
                return false;
            }
            if (cur & 1) == 0 {
                return true;
            }
            match self.capture_pause_state.compare_exchange_weak(
                cur,
                expected_epoch << 1,
                Ordering::SeqCst,
                Ordering::Acquire,
            ) {
                Ok(_) => return true,
                Err(actual) => cur = actual,
            }
        }
    }

    /// Returns `true` when capture consent is active and capture is not paused by panic or containment.
    #[must_use]
    pub fn is_capture_active(&self) -> bool {
        if self.is_capture_paused() {
            return false;
        }
        self.fsm
            .lock()
            .map(|fsm| {
                fsm.capture_consent_granted()
                    && !matches!(fsm.state(), FsmState::ContainmentAborting { .. })
            })
            .unwrap_or(false)
    }

    /// Verifies Windows OS input / UIA COM / desktop readiness (fail-closed `false` on
    /// non-Windows, missing panic hotkey registration, or initialization failure;
    /// deterministic override in tests).
    #[must_use]
    pub fn os_input_permission_ready(&self) -> bool {
        if let Some(override_val) = self.os_input_ready_override {
            return override_val;
        }
        self.panic_hotkey_registered.load(Ordering::Acquire) && preflight_os_input_ready()
    }

    /// Returns a sanitized snapshot of the current FSM state.
    pub fn snapshot(&self) -> Result<SessionStateSnapshot, DomainError> {
        let fsm = self
            .fsm
            .lock()
            .map_err(|_| DomainError::PortError("SessionFsm lock poisoned".to_string()))?;
        let extras = self
            .extras
            .lock()
            .map_err(|_| DomainError::PortError("SessionExtras lock poisoned".to_string()))?;
        Ok(snapshot_from_fsm(
            &self.session_id,
            &fsm,
            self.os_input_permission_ready(),
            &extras,
            self.is_capture_paused(),
        ))
    }

    /// Purges all ephemeral media buffers and cancels any in-flight AI request.
    pub fn purge_ephemeral_media(&self) -> Result<(), String> {
        self.inference_turn_id.fetch_add(1, Ordering::SeqCst);
        if let Ok(router) = self.ai_router.try_read() {
            router.cancel_in_flight();
        }
        match self.media.lock() {
            Ok(mut media) => {
                media.purge_ephemeral();
                Ok(())
            }
            Err(_) => Err("media pipeline mutex poisoned".to_string()),
        }
    }

    /// Executes `panic_abort` synchronously in `< 50 ms`, flushing input, purging buffers,
    /// and reverting to `Presenting.Manual`.
    pub fn execute_panic_abort(&self) -> Result<PanicAbortResult, DomainError> {
        let start_ms = self.clock.now_ms();
        self.pause_capture_on_panic();
        self.capture_generation.fetch_add(1, Ordering::SeqCst);
        self.input_abort_signal.trigger_abort();
        let input_flush_res = match self.input_adapter.lock() {
            Ok(mut input) => input.abort_and_flush().map_err(|e| e.to_string()),
            Err(_) => Err("input adapter mutex poisoned".to_string()),
        };
        let media_cleanup_res = self.purge_ephemeral_media();

        let snapshot = {
            let mut fsm = self
                .fsm
                .lock()
                .map_err(|_| DomainError::PortError("SessionFsm lock poisoned".to_string()))?;
            fsm.policy_gate_mut().trigger_panic();
            let _ = fsm.apply(FsmEvent::PanicAbort, None)?;
            let entered_containment = matches!(fsm.state(), FsmState::ContainmentAborting { .. });
            if entered_containment {
                let _ = fsm.apply(
                    FsmEvent::ContainmentCompleted {
                        revert_to_idle: false,
                    },
                    None,
                )?;
            }
            let mut extras = self
                .extras
                .lock()
                .map_err(|_| DomainError::PortError("SessionExtras lock poisoned".to_string()))?;
            extras.authorized_hwnd_allowlist = None;
            if entered_containment {
                extras.last_abort_reason = Some(AbortReason::PanicHotkey);
            }
            extras.revision = extras.revision.saturating_add(1);
            snapshot_from_fsm(
                &self.session_id,
                &fsm,
                self.os_input_permission_ready(),
                &extras,
                self.is_capture_paused(),
            )
        };

        let latency_ms = self.clock.now_ms().saturating_sub(start_ms);
        let buffers_purged = media_cleanup_res.is_ok();
        let cleanup_error = match (media_cleanup_res.err(), input_flush_res.err()) {
            (Some(m), Some(i)) => Some(format!("{m}; {i}")),
            (Some(m), None) => Some(m),
            (None, Some(i)) => Some(i),
            (None, None) => None,
        };
        tracing::warn!(
            session_id = %self.session_id,
            bulaba_panic_abort_latency_ms = latency_ms,
            bulaba_containment_aborts_total = 1u64,
            abort_reason = AbortReason::PanicHotkey.as_str(),
            buffers_purged = buffers_purged,
            state = %snapshot.state,
            "panic_abort executed"
        );

        Ok(PanicAbortResult {
            snapshot,
            panic_abort_latency_ms: latency_ms,
            buffers_purged,
            cleanup_error,
        })
    }

    /// Validates `target_hwnd_allowlist` against the verified capability token claims and
    /// transitions `SessionFsm` into `Presenting.Auto` fail-closed.
    pub fn enable_auto_mode_with_token(
        &self,
        capability_token: String,
        target_hwnd_allowlist: Vec<u64>,
    ) -> Result<SessionStateSnapshot, DomainError> {
        if target_hwnd_allowlist.is_empty() {
            return Err(DomainError::TokenVerification(
                "target_hwnd_allowlist must not be empty".to_string(),
            ));
        }

        let pre_rearm_epoch = self.input_abort_signal.epoch();
        let now_ms = self.clock.now_ms();
        let mut fsm = self
            .fsm
            .lock()
            .map_err(|_| DomainError::PortError("SessionFsm lock poisoned".to_string()))?;
        fsm.apply(
            FsmEvent::RequestAutoMode {
                ui_toggle: true,
                os_permission_ok: self.os_input_permission_ready(),
                raw_token: capability_token,
                now_ms,
            },
            Some(self.token_authority.as_ref()),
        )?;

        let claims_allowlist_ok = fsm.policy_gate().active_claims().is_some_and(|claims| {
            target_hwnd_allowlist
                .iter()
                .all(|hwnd| claims.hwnd_allowlist.contains(hwnd))
        });

        let mut extras = self
            .extras
            .lock()
            .map_err(|_| DomainError::PortError("SessionExtras lock poisoned".to_string()))?;

        if !claims_allowlist_ok {
            apply_containment_revert(&mut fsm, AbortReason::InvalidToken);
            extras.authorized_hwnd_allowlist = None;
            extras.last_abort_reason = Some(AbortReason::InvalidToken);
            extras.revision = extras.revision.saturating_add(1);
            tracing::warn!(
                session_id = %self.session_id,
                bulaba_containment_aborts_total = 1u64,
                abort_reason = AbortReason::InvalidToken.as_str(),
                "enable_auto_mode allowlist mismatch against token claims"
            );
            return Err(DomainError::ContainmentAbort(AbortReason::InvalidToken));
        }

        if !self.input_abort_signal.reset_if_epoch(pre_rearm_epoch) {
            fsm.policy_gate_mut().trigger_panic();
            apply_containment_revert(&mut fsm, AbortReason::PanicHotkey);
            extras.authorized_hwnd_allowlist = None;
            extras.last_abort_reason = Some(AbortReason::PanicHotkey);
            extras.revision = extras.revision.saturating_add(1);
            return Err(DomainError::ContainmentAbort(AbortReason::PanicHotkey));
        }

        extras.authorized_hwnd_allowlist = Some(target_hwnd_allowlist);
        extras.last_abort_reason = None;
        extras.revision = extras.revision.saturating_add(1);

        Ok(snapshot_from_fsm(
            &self.session_id,
            &fsm,
            self.os_input_permission_ready(),
            &extras,
            self.is_capture_paused(),
        ))
    }

    /// Executes a validated [`ProposedAction`] (`Click` or `TypeText`) in `Presenting.Auto`,
    /// bound strictly to `SessionFsm::policy_gate_mut()`, reverting to `Presenting.Manual`
    /// on any containment failure.
    pub fn execute_auto_action(
        &self,
        action: &ProposedAction,
    ) -> Result<SessionStateSnapshot, DomainError> {
        if !self.os_input_permission_ready() {
            return Err(DomainError::AutoCapabilityDisabled);
        }
        action.validate()?;

        let mut fsm = self
            .fsm
            .lock()
            .map_err(|_| DomainError::PortError("SessionFsm lock poisoned".to_string()))?;

        if fsm.state() != FsmState::Presenting(PresentingMode::Auto) {
            return Err(DomainError::InvalidTransition {
                from: fsm.state().label().to_string(),
                event: "ExecuteAutoAction".to_string(),
            });
        }

        let mut extras = self
            .extras
            .lock()
            .map_err(|_| DomainError::PortError("SessionExtras lock poisoned".to_string()))?;

        if self.input_abort_signal.is_aborted() || fsm.policy_gate().is_panic_flagged() {
            apply_containment_revert(&mut fsm, AbortReason::PanicHotkey);
            extras.authorized_hwnd_allowlist = None;
            extras.last_abort_reason = Some(AbortReason::PanicHotkey);
            extras.revision = extras.revision.saturating_add(1);
            return Err(DomainError::ContainmentAbort(AbortReason::PanicHotkey));
        }

        let now_ms = self.clock.now_ms();
        let Some(claims_allowlist) = fsm
            .policy_gate()
            .active_claims()
            .filter(|c| c.expires_at_ms > now_ms)
            .map(|c| c.hwnd_allowlist.clone())
        else {
            apply_containment_revert(&mut fsm, AbortReason::InvalidToken);
            extras.authorized_hwnd_allowlist = None;
            extras.last_abort_reason = Some(AbortReason::InvalidToken);
            extras.revision = extras.revision.saturating_add(1);
            return Err(DomainError::ContainmentAbort(AbortReason::InvalidToken));
        };

        let allowlist = extras
            .authorized_hwnd_allowlist
            .clone()
            .unwrap_or(claims_allowlist);

        let mut input = self
            .input_adapter
            .lock()
            .map_err(|_| DomainError::PortError("input adapter mutex poisoned".to_string()))?;

        let target_hwnd = match input.preflight_hit_test(action, &allowlist) {
            Ok(hwnd) => hwnd,
            Err(err) => {
                let _ = input.abort_and_flush();
                let reason = abort_reason_from_domain_error(&err);
                apply_containment_revert(&mut fsm, reason);
                extras.authorized_hwnd_allowlist = None;
                extras.last_abort_reason = Some(reason);
                extras.revision = extras.revision.saturating_add(1);
                tracing::warn!(
                    session_id = %self.session_id,
                    bulaba_containment_aborts_total = 1u64,
                    abort_reason = reason.as_str(),
                    error = %err,
                    "preflight_hit_test failed closed"
                );
                return Err(err);
            }
        };

        match action.action_type {
            ActionType::Click => {
                let coords = action.normalized_coords.ok_or_else(|| {
                    DomainError::SchemaValidation(
                        "click action requires normalized_coords".to_string(),
                    )
                })?;
                let token_still_valid = fsm
                    .policy_gate()
                    .active_claims()
                    .is_some_and(|c| c.expires_at_ms > self.clock.now_ms());
                if !token_still_valid {
                    let _ = input.abort_and_flush();
                    apply_containment_revert(&mut fsm, AbortReason::InvalidToken);
                    extras.authorized_hwnd_allowlist = None;
                    extras.last_abort_reason = Some(AbortReason::InvalidToken);
                    extras.revision = extras.revision.saturating_add(1);
                    return Err(DomainError::ContainmentAbort(AbortReason::InvalidToken));
                }
                if let Err(err) = input.send_click(target_hwnd, coords) {
                    let _ = input.abort_and_flush();
                    let reason = abort_reason_from_domain_error(&err);
                    apply_containment_revert(&mut fsm, reason);
                    extras.authorized_hwnd_allowlist = None;
                    extras.last_abort_reason = Some(reason);
                    extras.revision = extras.revision.saturating_add(1);
                    tracing::warn!(
                        session_id = %self.session_id,
                        bulaba_containment_aborts_total = 1u64,
                        abort_reason = reason.as_str(),
                        error = %err,
                        "send_click failed closed"
                    );
                    return Err(err);
                }
            }
            ActionType::TypeText => {
                let text = action.text_payload.as_deref().ok_or_else(|| {
                    DomainError::SchemaValidation(
                        "type_text action requires text_payload".to_string(),
                    )
                })?;
                let mut dispatcher =
                    StatefulBatchDispatcher::new_for_gate(text, fsm.policy_gate())?;
                loop {
                    let fg_hwnd = input.foreground_hwnd()?;
                    if !allowlist.contains(&fg_hwnd) {
                        let _ = input.abort_and_flush();
                        apply_containment_revert(&mut fsm, AbortReason::HwndMismatch);
                        extras.authorized_hwnd_allowlist = None;
                        extras.last_abort_reason = Some(AbortReason::HwndMismatch);
                        extras.revision = extras.revision.saturating_add(1);
                        return Err(DomainError::HwndMismatch { actual: fg_hwnd });
                    }
                    match dispatcher.dispatch_next(
                        fsm.policy_gate_mut(),
                        &mut *input,
                        self.clock.as_ref(),
                    ) {
                        Ok(BatchStepOutcome::Dispatched { .. }) => continue,
                        Ok(BatchStepOutcome::Completed) => break,
                        Err(err) => {
                            let reason = err.abort_reason().unwrap_or(AbortReason::HwndMismatch);
                            apply_containment_revert(&mut fsm, reason);
                            extras.authorized_hwnd_allowlist = None;
                            extras.last_abort_reason = Some(reason);
                            extras.revision = extras.revision.saturating_add(1);
                            tracing::warn!(
                                session_id = %self.session_id,
                                bulaba_containment_aborts_total = 1u64,
                                abort_reason = reason.as_str(),
                                error = %err,
                                "batch text dispatch aborted fail-closed"
                            );
                            return Err(err.into());
                        }
                    }
                }
            }
        }

        extras.revision = extras.revision.saturating_add(1);
        Ok(snapshot_from_fsm(
            &self.session_id,
            &fsm,
            self.os_input_permission_ready(),
            &extras,
            self.is_capture_paused(),
        ))
    }
}

fn abort_reason_from_domain_error(err: &DomainError) -> AbortReason {
    match err {
        DomainError::ContainmentAbort(reason)
        | DomainError::ContainmentAbortWithFlushError { reason, .. } => *reason,
        DomainError::TokenVerification(_) => AbortReason::InvalidToken,
        DomainError::SchemaValidation(_) => AbortReason::SchemaFail,
        _ => AbortReason::HwndMismatch,
    }
}

fn apply_containment_revert(fsm: &mut SessionFsm, reason: AbortReason) {
    let event = match reason {
        AbortReason::PanicHotkey => FsmEvent::PanicAbort,
        AbortReason::HwndMismatch => FsmEvent::HwndMismatch,
        AbortReason::InvalidToken => FsmEvent::InvalidToken,
        AbortReason::SchemaFail => FsmEvent::InferenceFailedSchema,
    };
    let _ = fsm.apply(event, None);
    if matches!(fsm.state(), FsmState::ContainmentAborting { .. }) {
        let _ = fsm.apply(
            FsmEvent::ContainmentCompleted {
                revert_to_idle: false,
            },
            None,
        );
    }
}

fn snapshot_from_fsm(
    session_id: &str,
    fsm: &SessionFsm,
    os_input_permission_ready: bool,
    extras: &SessionExtras,
    capture_paused: bool,
) -> SessionStateSnapshot {
    let abort_reason = match fsm.state() {
        FsmState::ContainmentAborting { reason } => Some(reason.as_str().to_string()),
        _ => extras.last_abort_reason.map(|r| r.as_str().to_string()),
    };
    SessionStateSnapshot {
        session_id: session_id.to_string(),
        state: fsm.state().label().to_string(),
        ai_mode: fsm.ai_mode(),
        capture_consent_granted: fsm.capture_consent_granted(),
        cloud_consent_granted: fsm.cloud_consent_granted(),
        os_input_permission_ready,
        abort_reason,
        revision: extras.revision,
        capture_paused,
        buffers_purged: None,
        cleanup_error: None,
    }
}

/// Initializes structured JSON logging via `tracing_subscriber`.
pub fn init_structured_logging() {
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let _ = tracing_subscriber::fmt()
        .json()
        .with_env_filter(filter)
        .with_current_span(false)
        .try_init();
}

#[tauri::command]
fn get_session_state(
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<SessionStateSnapshot, String> {
    state.snapshot().map_err(|e| e.to_string())
}

#[tauri::command]
fn grant_capture_consent(
    accepted: bool,
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<SessionStateSnapshot, String> {
    execute_grant_capture_consent(&state, accepted, Some(&app))
}

/// Updates capture consent, revoking authority before purging buffers on withdrawal and
/// reporting cleanup outcome on the returned snapshot.
pub fn execute_grant_capture_consent(
    state: &Arc<AppState>,
    accepted: bool,
    app: Option<&tauri::AppHandle>,
) -> Result<SessionStateSnapshot, String> {
    let pre_rearm_epoch = state.capture_pause_epoch();

    let snapshot = {
        let mut fsm = state
            .fsm
            .lock()
            .map_err(|_| "SessionFsm lock poisoned".to_string())?;
        fsm.apply(FsmEvent::GrantCaptureConsent { accepted }, None)
            .map_err(|e| e.to_string())?;
        if accepted {
            let _ = state.rearm_capture_if_epoch(pre_rearm_epoch);
        } else {
            state.capture_generation.fetch_add(1, Ordering::SeqCst);
        }
        let mut extras = state
            .extras
            .lock()
            .map_err(|_| "SessionExtras lock poisoned".to_string())?;
        if !accepted {
            extras.authorized_hwnd_allowlist = None;
        }
        extras.last_abort_reason = None;
        extras.revision = extras.revision.saturating_add(1);
        let mut snap = snapshot_from_fsm(
            &state.session_id,
            &fsm,
            state.os_input_permission_ready(),
            &extras,
            state.is_capture_paused(),
        );
        if !accepted {
            let purge_res = state.purge_ephemeral_media();
            snap.buffers_purged = Some(purge_res.is_ok());
            snap.cleanup_error = purge_res.err();
        }
        snap
    };

    if let Some(handle) = app {
        let _ = handle.emit(
            EVENT_FSM_STATE_CHANGED,
            FsmStateChangedEvent {
                snapshot: snapshot.clone(),
            },
        );
    }
    Ok(snapshot)
}

#[tauri::command]
fn resume_capture(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<SessionStateSnapshot, String> {
    execute_resume_capture(&state, Some(&app))
}

/// Clears the panic capture pause when capture consent is active and not in containment,
/// using an epoch check so a newer panic cannot be cleared while waiting for the FSM mutex.
pub fn execute_resume_capture(
    state: &Arc<AppState>,
    app: Option<&tauri::AppHandle>,
) -> Result<SessionStateSnapshot, String> {
    let pre_rearm_epoch = state.capture_pause_epoch();
    let snapshot = {
        let fsm = state
            .fsm
            .lock()
            .map_err(|_| "SessionFsm lock poisoned".to_string())?;
        if !fsm.capture_consent_granted() {
            return Err("capture consent is required before resuming capture".to_string());
        }
        if matches!(fsm.state(), FsmState::ContainmentAborting { .. }) {
            return Err("cannot resume capture while containment is active".to_string());
        }
        if !state.rearm_capture_if_epoch(pre_rearm_epoch) {
            return Err("capture pause superseded by newer panic".to_string());
        }
        let mut extras = state
            .extras
            .lock()
            .map_err(|_| "SessionExtras lock poisoned".to_string())?;
        extras.revision = extras.revision.saturating_add(1);
        snapshot_from_fsm(
            &state.session_id,
            &fsm,
            state.os_input_permission_ready(),
            &extras,
            state.is_capture_paused(),
        )
    };
    if let Some(handle) = app {
        let _ = handle.emit(
            EVENT_FSM_STATE_CHANGED,
            FsmStateChangedEvent {
                snapshot: snapshot.clone(),
            },
        );
    }
    Ok(snapshot)
}

#[tauri::command]
async fn set_ai_mode(
    mode: AiMode,
    consent_confirmed: bool,
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<SessionStateSnapshot, String> {
    let _mode_guard = state.ai_mode_lock.lock().await;

    {
        let mut fsm = state
            .fsm
            .lock()
            .map_err(|_| "SessionFsm lock poisoned".to_string())?;
        fsm.apply(
            FsmEvent::SetAiMode {
                mode,
                consent_confirmed,
            },
            None,
        )
        .map_err(|e| e.to_string())?;
    }

    {
        let mut router = state.ai_router.write().await;
        router.set_cloud_consent(mode == AiMode::Cloud && consent_confirmed);
    }

    let snapshot = {
        let fsm = state
            .fsm
            .lock()
            .map_err(|_| "SessionFsm lock poisoned".to_string())?;
        let mut extras = state
            .extras
            .lock()
            .map_err(|_| "SessionExtras lock poisoned".to_string())?;
        extras.last_abort_reason = None;
        extras.revision = extras.revision.saturating_add(1);
        snapshot_from_fsm(
            &state.session_id,
            &fsm,
            state.os_input_permission_ready(),
            &extras,
            state.is_capture_paused(),
        )
    };

    let _ = app.emit(
        EVENT_FSM_STATE_CHANGED,
        FsmStateChangedEvent {
            snapshot: snapshot.clone(),
        },
    );
    Ok(snapshot)
}

#[tauri::command]
async fn trigger_capture(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<SessionStateSnapshot, String> {
    execute_trigger_capture(&state, Some(&app)).await
}

/// Captures available context from `MediaPipelineState`, transcribes any buffered PCM audio,
/// and invokes `AiRouter::infer_async`, returning an explicit no-context error if neither
/// transcript nor OCR context is available.
pub async fn execute_trigger_capture(
    state: &Arc<AppState>,
    app: Option<&tauri::AppHandle>,
) -> Result<SessionStateSnapshot, String> {
    let trace_id = state.next_trace_id();
    let start_ms = state.clock.now_ms();

    let (ai_mode, pcm_samples, turn_id) = {
        let mut fsm = state
            .fsm
            .lock()
            .map_err(|_| "SessionFsm lock poisoned".to_string())?;
        fsm.apply(FsmEvent::TriggerCapture, None)
            .map_err(|e| e.to_string())?;
        fsm.apply(FsmEvent::CaptureCompleted, None)
            .map_err(|e| e.to_string())?;
        let turn_id = state.inference_turn_id.fetch_add(1, Ordering::SeqCst) + 1;
        let pcm_samples = state
            .media
            .lock()
            .map(|mut m| {
                let mut samples = m.vad.take_active_utterance();
                let fifo_len = m.audio_fifo.len();
                if fifo_len > 0 {
                    samples.extend(m.audio_fifo.drain_samples(fifo_len));
                }
                samples
            })
            .unwrap_or_default();
        (fsm.ai_mode(), pcm_samples, turn_id)
    };

    let cancel = {
        let router = state.ai_router.read().await;
        router.begin_turn_cancellation()
    };

    let transcript_segment = if !pcm_samples.is_empty()
        && state.inference_turn_id.load(Ordering::SeqCst) == turn_id
        && !cancel.is_cancelled()
    {
        let pcm_bytes = crate::pipeline::pcm_i16_to_le_bytes(&pcm_samples);
        let idempotency_key = format!("{}:{trace_id}", state.session_id);
        let router = state.ai_router.read().await;
        match router
            .transcribe_audio_cancellable(
                ai_mode,
                &pcm_bytes,
                None,
                &idempotency_key,
                &trace_id,
                cancel.clone(),
            )
            .await
        {
            Ok(stt) => {
                let trimmed = stt.text.trim();
                if trimmed.is_empty() {
                    None
                } else {
                    Some(trimmed.to_string())
                }
            }
            Err(err) => {
                tracing::warn!(
                    session_id = %state.session_id,
                    trace_id = %trace_id,
                    error = %err,
                    "trigger_capture STT failed"
                );
                None
            }
        }
    } else {
        None
    };

    if state.inference_turn_id.load(Ordering::SeqCst) != turn_id || cancel.is_cancelled() {
        tracing::info!(
            session_id = %state.session_id,
            trace_id = %trace_id,
            turn_id = turn_id,
            "ignoring superseded or cancelled trigger_capture before inference"
        );
        return state.snapshot().map_err(|e| e.to_string());
    }

    let ocr_context: Option<String> = None;

    if transcript_segment.is_none() && ocr_context.is_none() {
        let snapshot = {
            let mut fsm = state
                .fsm
                .lock()
                .map_err(|_| "SessionFsm lock poisoned".to_string())?;
            if state.inference_turn_id.load(Ordering::SeqCst) != turn_id {
                let extras = state
                    .extras
                    .lock()
                    .map_err(|_| "SessionExtras lock poisoned".to_string())?;
                return Ok(snapshot_from_fsm(
                    &state.session_id,
                    &fsm,
                    state.os_input_permission_ready(),
                    &extras,
                    state.is_capture_paused(),
                ));
            }
            let _ = fsm.apply(FsmEvent::InferenceFailedSchema, None);
            let _ = fsm.apply(
                FsmEvent::ContainmentCompleted {
                    revert_to_idle: false,
                },
                None,
            );
            let mut extras = state
                .extras
                .lock()
                .map_err(|_| "SessionExtras lock poisoned".to_string())?;
            extras.authorized_hwnd_allowlist = None;
            extras.revision = extras.revision.saturating_add(1);
            snapshot_from_fsm(
                &state.session_id,
                &fsm,
                state.os_input_permission_ready(),
                &extras,
                state.is_capture_paused(),
            )
        };
        if let Some(handle) = app {
            let _ = handle.emit(EVENT_FSM_STATE_CHANGED, FsmStateChangedEvent { snapshot });
        }
        return Err(
            "no capture context available (no audio transcript or OCR context)".to_string(),
        );
    }

    let has_video = ocr_context.is_some();
    let has_audio = transcript_segment.is_some();
    let prompt_router = PromptRouter::new(Persona::DecisionSupport, 4);
    let route = prompt_router
        .build_route(has_video, has_audio, ai_mode)
        .unwrap_or(core_domain::router::PromptRouteConfig {
            modality: Modality::AudioOnly,
            persona: Persona::DecisionSupport,
            ai_mode,
            max_talking_points: 4,
        });

    let req = InferenceRequest {
        session_id: state.session_id.clone(),
        trace_id: trace_id.clone(),
        route,
        transcript_segment,
        ocr_context,
    };

    let infer_res: Result<AssistantSuggestion, DomainError> = {
        let router = state.ai_router.read().await;
        router.infer_async_cancellable(&req, cancel).await
    };

    let (snapshot, maybe_suggestion) = {
        let mut fsm = state
            .fsm
            .lock()
            .map_err(|_| "SessionFsm lock poisoned".to_string())?;
        if state.inference_turn_id.load(Ordering::SeqCst) != turn_id {
            tracing::info!(
                session_id = %state.session_id,
                trace_id = %trace_id,
                turn_id = turn_id,
                "ignoring superseded Target A trigger_capture result"
            );
            let extras = state
                .extras
                .lock()
                .map_err(|_| "SessionExtras lock poisoned".to_string())?;
            return Ok(snapshot_from_fsm(
                &state.session_id,
                &fsm,
                state.os_input_permission_ready(),
                &extras,
                state.is_capture_paused(),
            ));
        }
        let mut extras = state
            .extras
            .lock()
            .map_err(|_| "SessionExtras lock poisoned".to_string())?;
        match infer_res {
            Ok(suggestion) => {
                fsm.apply(
                    FsmEvent::InferenceCompleted {
                        suggestion: suggestion.clone(),
                    },
                    None,
                )
                .map_err(|e| e.to_string())?;
                extras.last_abort_reason = None;
                extras.revision = extras.revision.saturating_add(1);
                (
                    snapshot_from_fsm(
                        &state.session_id,
                        &fsm,
                        state.os_input_permission_ready(),
                        &extras,
                        state.is_capture_paused(),
                    ),
                    Some(suggestion),
                )
            }
            Err(_) => {
                let _ = fsm.apply(FsmEvent::InferenceFailedSchema, None);
                let _ = fsm.apply(
                    FsmEvent::ContainmentCompleted {
                        revert_to_idle: false,
                    },
                    None,
                );
                let _ = state.purge_ephemeral_media();
                extras.authorized_hwnd_allowlist = None;
                extras.last_abort_reason = Some(AbortReason::SchemaFail);
                extras.revision = extras.revision.saturating_add(1);
                (
                    snapshot_from_fsm(
                        &state.session_id,
                        &fsm,
                        state.os_input_permission_ready(),
                        &extras,
                        state.is_capture_paused(),
                    ),
                    None,
                )
            }
        }
    };

    let latency_ms = state.clock.now_ms().saturating_sub(start_ms);
    tracing::info!(
        session_id = %state.session_id,
        trace_id = %trace_id,
        trigger = "hotkey",
        bulaba_capture_to_present_ms = latency_ms,
        state = %snapshot.state,
        "trigger_capture completed"
    );

    if let Some(handle) = app {
        if let Some(suggestion) = maybe_suggestion {
            let _ = handle.emit(EVENT_AI_SUGGESTION_READY, suggestion);
        }
        let _ = handle.emit(
            EVENT_FSM_STATE_CHANGED,
            FsmStateChangedEvent {
                snapshot: snapshot.clone(),
            },
        );
    }
    Ok(snapshot)
}

#[tauri::command]
fn panic_abort(
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<PanicAbortResult, String> {
    let result = state.execute_panic_abort().map_err(|e| e.to_string())?;
    let _ = app.emit(
        EVENT_FSM_STATE_CHANGED,
        FsmStateChangedEvent {
            snapshot: result.snapshot.clone(),
        },
    );
    Ok(result)
}

#[tauri::command]
fn issue_capability_token(
    target_hwnd_allowlist: Vec<u64>,
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<IssuedCapabilityToken, String> {
    if !state.os_input_permission_ready() {
        return Err("Presenting.Auto OS input permissions/preflight check failed".to_string());
    }
    let now_ms = state.clock.now_ms();
    let ttl_ms = state.capability_ttl_ms;
    let token = state
        .token_authority
        .mint_token(
            &state.session_id,
            now_ms,
            ttl_ms,
            target_hwnd_allowlist.clone(),
        )
        .map_err(|e| e.to_string())?;

    Ok(IssuedCapabilityToken {
        capability_token: token,
        expires_at_ms: now_ms.saturating_add(ttl_ms),
        hwnd_allowlist: target_hwnd_allowlist,
    })
}

#[tauri::command]
fn enable_auto_mode(
    capability_token: String,
    target_hwnd_allowlist: Vec<u64>,
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<SessionStateSnapshot, String> {
    let res = state.enable_auto_mode_with_token(capability_token, target_hwnd_allowlist);
    if let Ok(snap) = state.snapshot() {
        let _ = app.emit(
            EVENT_FSM_STATE_CHANGED,
            FsmStateChangedEvent { snapshot: snap },
        );
    }
    res.map_err(|e| e.to_string())
}

#[tauri::command]
fn list_target_windows() -> Vec<TargetWindowInfo> {
    list_windows_win32()
}

#[tauri::command]
fn get_foreground_hwnd() -> u64 {
    get_foreground_hwnd_raw()
}

#[tauri::command]
fn execute_auto_action(
    action: ProposedAction,
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<SessionStateSnapshot, String> {
    let res = state.execute_auto_action(&action);
    if let Ok(snap) = state.snapshot() {
        let _ = app.emit(
            EVENT_FSM_STATE_CHANGED,
            FsmStateChangedEvent { snapshot: snap },
        );
    }
    res.map_err(|e| e.to_string())
}

#[tauri::command]
fn update_overlay_interactive_rects(rects: Vec<InteractiveRect>) -> Result<(), String> {
    #[cfg(windows)]
    adapters_windows::overlay::win32::set_overlay_interactive_rects(rects);
    #[cfg(not(windows))]
    let _ = rects;
    Ok(())
}

/// Ingests one media tick synchronously, acquiring `fsm` before `media` (matching manual
/// capture and VAD failure cleanup), discarding stale-generation or inactive-capture ticks
/// before they can refill purged buffers, and emits A/V status.
pub fn ingest_media_tick_sync(
    state: &Arc<AppState>,
    frame: Option<core_domain::buffers::VideoFrame>,
    pcm_samples: &[i16],
    expected_gen: Option<u64>,
    app: Option<&tauri::AppHandle>,
) -> Result<Option<crate::pipeline::MediaIngestOutcome>, DomainError> {
    let now_ms = state.clock.now_ms();
    let outcome =
        if let Some(gen_expected) = expected_gen {
            let fsm = state
                .fsm
                .lock()
                .map_err(|_| DomainError::PortError("SessionFsm lock poisoned".to_string()))?;
            if !fsm.capture_consent_granted()
                || matches!(fsm.state(), FsmState::ContainmentAborting { .. })
                || state.is_capture_paused()
                || state.capture_generation.load(Ordering::SeqCst) != gen_expected
            {
                return Ok(None);
            }
            let mut media = state.media.lock().map_err(|_| {
                DomainError::PortError("MediaPipelineState lock poisoned".to_string())
            })?;
            if state.is_capture_paused()
                || state.capture_generation.load(Ordering::SeqCst) != gen_expected
            {
                return Ok(None);
            }
            ingest_media_step(&mut media, frame, pcm_samples, now_ms)
        } else {
            let mut media = state.media.lock().map_err(|_| {
                DomainError::PortError("MediaPipelineState lock poisoned".to_string())
            })?;
            ingest_media_step(&mut media, frame, pcm_samples, now_ms)
        };

    if let Some(handle) = app {
        let _ = handle.emit(EVENT_MEDIA_AV_SYNC_STATUS, &outcome.sync_event);
    }

    Ok(Some(outcome))
}

/// Processes one synthetic or live media tick through `MediaPipelineState` and emits events.
pub async fn process_media_tick(
    state: &Arc<AppState>,
    frame: Option<core_domain::buffers::VideoFrame>,
    pcm_samples: &[i16],
    app: Option<&tauri::AppHandle>,
) -> Result<AvSyncStatusEvent, DomainError> {
    let Some(outcome) = ingest_media_tick_sync(state, frame, pcm_samples, None, app)? else {
        return Err(DomainError::PortError(
            "media tick discarded because capture is inactive".to_string(),
        ));
    };

    for utterance in outcome.completed_utterances {
        let trace_id = state.next_trace_id();
        match run_vad_inference_cycle_with_turn(
            VadInferenceContext {
                fsm_lock: &state.fsm,
                media_lock: &state.media,
                ai_router: &state.ai_router,
                clock: &state.clock,
                turn_counter: &state.inference_turn_id,
                session_id: &state.session_id,
                capture_generation: Some(&state.capture_generation),
                expected_capture_generation: None,
                capture_pause_state: Some(&state.capture_pause_state),
            },
            &trace_id,
            &utterance,
        )
        .await?
        {
            VadInferenceOutcome::Skipped(_) => {}
            VadInferenceOutcome::SuggestionReady { suggestion, .. } => {
                if let Some(handle) = app {
                    let _ = handle.emit(EVENT_AI_SUGGESTION_READY, suggestion);
                    if let Ok(snap) = state.snapshot() {
                        let _ = handle.emit(
                            EVENT_FSM_STATE_CHANGED,
                            FsmStateChangedEvent { snapshot: snap },
                        );
                    }
                }
            }
            VadInferenceOutcome::FailedClosed { .. } => {
                if let Some(handle) = app {
                    if let Ok(snap) = state.snapshot() {
                        let _ = handle.emit(
                            EVENT_FSM_STATE_CHANGED,
                            FsmStateChangedEvent { snapshot: snap },
                        );
                    }
                }
            }
        }
    }

    Ok(outcome.sync_event)
}

/// Spawns the Target A screen + audio capture loop and a separate bounded VAD inference worker.
///
/// Device polling and A/V status emission never await STT or LLM inference.
/// Adapters are initialized only after capture consent is granted, retried independently with
/// backoff on failure, and dropped (with ephemeral buffers purged) on revocation, panic, or shutdown.
fn spawn_media_capture_producer(
    app_handle: tauri::AppHandle,
    state: Arc<AppState>,
    mut shutdown_rx: tokio::sync::watch::Receiver<bool>,
) {
    let (vad_tx, mut vad_rx) = tokio::sync::mpsc::channel::<(Vec<i16>, u64)>(4);

    let worker_state = Arc::clone(&state);
    let worker_app = app_handle.clone();
    let mut worker_shutdown = shutdown_rx.clone();
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::select! {
                _ = worker_shutdown.changed() => {
                    if *worker_shutdown.borrow() {
                        break;
                    }
                }
                maybe_item = vad_rx.recv() => {
                    let Some((pcm_samples, item_gen)) = maybe_item else {
                        break;
                    };
                    if !worker_state.is_capture_active()
                        || worker_state.capture_generation.load(Ordering::SeqCst) != item_gen
                    {
                        continue;
                    }
                    let trace_id = worker_state.next_trace_id();
                    match run_vad_inference_cycle_with_turn(
                        VadInferenceContext {
                            fsm_lock: &worker_state.fsm,
                            media_lock: &worker_state.media,
                            ai_router: &worker_state.ai_router,
                            clock: &worker_state.clock,
                            turn_counter: &worker_state.inference_turn_id,
                            session_id: &worker_state.session_id,
                            capture_generation: Some(&worker_state.capture_generation),
                            expected_capture_generation: Some(item_gen),
                            capture_pause_state: Some(&worker_state.capture_pause_state),
                        },
                        &trace_id,
                        &pcm_samples,
                    )
                    .await
                    {
                        Ok(VadInferenceOutcome::Skipped(_)) => {}
                        Ok(VadInferenceOutcome::SuggestionReady { suggestion, .. }) => {
                            let _ = worker_app.emit(EVENT_AI_SUGGESTION_READY, suggestion);
                            if let Ok(snap) = worker_state.snapshot() {
                                let _ = worker_app.emit(
                                    EVENT_FSM_STATE_CHANGED,
                                    FsmStateChangedEvent { snapshot: snap },
                                );
                            }
                        }
                        Ok(VadInferenceOutcome::FailedClosed { .. }) => {
                            if let Ok(snap) = worker_state.snapshot() {
                                let _ = worker_app.emit(
                                    EVENT_FSM_STATE_CHANGED,
                                    FsmStateChangedEvent { snapshot: snap },
                                );
                            }
                        }
                        Err(err) => {
                            tracing::warn!(
                                session_id = %worker_state.session_id,
                                error = %err,
                                "VAD inference worker error"
                            );
                        }
                    }
                }
            }
        }
    });

    tauri::async_runtime::spawn(async move {
        #[cfg(windows)]
        use adapters_windows::capture::win32::{DxgiScreenAdapter, WasapiLoopbackAdapter};
        #[cfg(windows)]
        use core_domain::ports::{AudioPort, ScreenPort};

        #[cfg(windows)]
        const INITIAL_RETRY_BACKOFF_MS: u64 = 500;
        #[cfg(windows)]
        const MAX_RETRY_BACKOFF_MS: u64 = 10_000;

        #[cfg(windows)]
        let mut screen: Option<DxgiScreenAdapter> = None;
        #[cfg(windows)]
        let mut audio: Option<WasapiLoopbackAdapter> = None;
        #[cfg(windows)]
        let mut screen_next_retry_ms: u64 = 0;
        #[cfg(windows)]
        let mut screen_backoff_ms: u64 = INITIAL_RETRY_BACKOFF_MS;
        #[cfg(windows)]
        let mut audio_next_retry_ms: u64 = 0;
        #[cfg(windows)]
        let mut audio_backoff_ms: u64 = INITIAL_RETRY_BACKOFF_MS;

        let mut was_active = false;
        let mut ticker = tokio::time::interval(std::time::Duration::from_millis(33));

        loop {
            tokio::select! {
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        #[cfg(windows)]
                        {
                            drop(screen.take());
                            drop(audio.take());
                        }
                        let _ = state.purge_ephemeral_media();
                        break;
                    }
                }
                _ = ticker.tick() => {
                    if !state.is_capture_active() {
                        if was_active {
                            #[cfg(windows)]
                            {
                                drop(screen.take());
                                drop(audio.take());
                                screen_next_retry_ms = 0;
                                screen_backoff_ms = INITIAL_RETRY_BACKOFF_MS;
                                audio_next_retry_ms = 0;
                                audio_backoff_ms = INITIAL_RETRY_BACKOFF_MS;
                            }
                            let _ = state.purge_ephemeral_media();
                            was_active = false;
                        }
                        continue;
                    }
                    was_active = true;
                    let tick_gen = state.capture_generation.load(Ordering::SeqCst);

                    let now_ms = state.clock.now_ms();
                    #[cfg(windows)]
                    let (frame, pcm_samples) = {
                        if screen.is_none() && now_ms >= screen_next_retry_ms {
                            match DxgiScreenAdapter::new(0) {
                                Ok(adapter) => {
                                    screen = Some(adapter);
                                    screen_backoff_ms = INITIAL_RETRY_BACKOFF_MS;
                                    screen_next_retry_ms = 0;
                                }
                                Err(err) => {
                                    tracing::warn!(
                                        session_id = %state.session_id,
                                        backoff_ms = screen_backoff_ms,
                                        error = %err,
                                        "DXGI screen capture unavailable"
                                    );
                                    screen_next_retry_ms = now_ms.saturating_add(screen_backoff_ms);
                                    screen_backoff_ms = (screen_backoff_ms * 2).min(MAX_RETRY_BACKOFF_MS);
                                }
                            }
                        }
                        if audio.is_none() && now_ms >= audio_next_retry_ms {
                            match WasapiLoopbackAdapter::new() {
                                Ok(adapter) => {
                                    audio = Some(adapter);
                                    audio_backoff_ms = INITIAL_RETRY_BACKOFF_MS;
                                    audio_next_retry_ms = 0;
                                }
                                Err(err) => {
                                    tracing::warn!(
                                        session_id = %state.session_id,
                                        backoff_ms = audio_backoff_ms,
                                        error = %err,
                                        "WASAPI loopback audio capture unavailable"
                                    );
                                    audio_next_retry_ms = now_ms.saturating_add(audio_backoff_ms);
                                    audio_backoff_ms = (audio_backoff_ms * 2).min(MAX_RETRY_BACKOFF_MS);
                                }
                            }
                        }

                        let frame = screen.as_mut().and_then(|s| match s.capture_frame(now_ms) {
                            Ok(f) if f.width > 0 && f.height > 0 && !f.data.is_empty() => Some(f),
                            Ok(_) => None,
                            Err(err) => {
                                tracing::warn!(
                                    session_id = %state.session_id,
                                    error = %err,
                                    "DXGI capture_frame error"
                                );
                                None
                            }
                        });
                        let pcm_samples = audio
                            .as_mut()
                            .and_then(|a| match a.read_pcm_samples(now_ms) {
                                Ok(samples) => Some(samples),
                                Err(err) => {
                                    tracing::warn!(
                                        session_id = %state.session_id,
                                        error = %err,
                                        "WASAPI read_pcm_samples error"
                                    );
                                    None
                                }
                            })
                            .unwrap_or_default();
                        (frame, pcm_samples)
                    };

                    #[cfg(not(windows))]
                    let (frame, pcm_samples): (
                        Option<core_domain::buffers::VideoFrame>,
                        Vec<i16>,
                    ) = (None, Vec::new());

                    if frame.is_some() || !pcm_samples.is_empty() {
                        match ingest_media_tick_sync(
                            &state,
                            frame,
                            &pcm_samples,
                            Some(tick_gen),
                            Some(&app_handle),
                        ) {
                            Ok(Some(outcome)) => {
                                for utterance in outcome.completed_utterances {
                                    if vad_tx.try_send((utterance, tick_gen)).is_err() {
                                        tracing::debug!(
                                            session_id = %state.session_id,
                                            "VAD inference worker queue full; coalescing utterance"
                                        );
                                    }
                                }
                            }
                            Ok(None) => {}
                            Err(err) => {
                                tracing::warn!(
                                    session_id = %state.session_id,
                                    error = %err,
                                    "media capture tick failed"
                                );
                            }
                        }
                    }
                }
            }
        }
    });
}

/// Boots the Build Target A Tauri v2 application.
pub fn run() {
    let _ = ai_router::env::load_dotenv();
    init_structured_logging();

    let session_id = ai_router::env::env_string("BULABA_SESSION_ID")
        .unwrap_or_else(|| "bulaba-target-a-session".to_string());
    let app_state = match AppState::new(session_id) {
        Ok(state) => Arc::new(state),
        Err(err) => {
            tracing::error!(error = %err, "failed to initialize Build Target A state");
            return;
        }
    };

    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let capture_state = Arc::clone(&app_state);
    let shutdown_state = Arc::clone(&app_state);
    let panic_state = Arc::clone(&app_state);
    let builder = tauri::Builder::default()
        .manage(app_state)
        .setup(move |app| {
            let app_handle = app.handle().clone();
            spawn_media_capture_producer(
                app_handle.clone(),
                Arc::clone(&capture_state),
                shutdown_rx.clone(),
            );

            let callback_state = Arc::clone(&panic_state);
            if let Ok(listener) = PanicHotkeyListener::start(
                panic_state.input_abort_signal.clone(),
                move || {
                    if let Ok(res) = callback_state.execute_panic_abort() {
                        let _ = app_handle.emit(
                            EVENT_FSM_STATE_CHANGED,
                            FsmStateChangedEvent {
                                snapshot: res.snapshot,
                            },
                        );
                    }
                },
            ) {
                panic_state.set_panic_hotkey_registered(true);
                app.manage(listener);
            } else {
                panic_state.set_panic_hotkey_registered(false);
                tracing::warn!(
                    "global Ctrl+Shift+Escape panic listener unavailable; Presenting.Auto disabled"
                );
            }

            #[cfg(windows)]
            if let Some(window) = app.get_webview_window("overlay") {
                if let Ok(hwnd) = window.hwnd() {
                    let hwnd_raw = hwnd.0 as isize;
                    if let Err(err) =
                        adapters_windows::overlay::win32::attach_overlay_styles_raw(hwnd_raw)
                    {
                        tracing::warn!(error = %err, "failed to attach Win32 overlay styles");
                    } else {
                        tauri::async_runtime::spawn(async move {
                            let mut interval =
                                tokio::time::interval(std::time::Duration::from_millis(16));
                            loop {
                                interval.tick().await;
                                if adapters_windows::overlay::win32::poll_cursor_and_sync_click_through_raw(
                                    hwnd_raw,
                                )
                                .is_err()
                                {
                                    break;
                                }
                            }
                        });
                    }
                }
            }
            let _ = app;
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            get_session_state,
            grant_capture_consent,
            resume_capture,
            set_ai_mode,
            trigger_capture,
            panic_abort,
            issue_capability_token,
            enable_auto_mode,
            list_target_windows,
            get_foreground_hwnd,
            execute_auto_action,
            update_overlay_interactive_rects,
        ]);

    match builder.build(tauri::generate_context!()) {
        Ok(app) => {
            app.run(move |_app_handle, event| {
                if matches!(
                    event,
                    tauri::RunEvent::Exit | tauri::RunEvent::ExitRequested { .. }
                ) {
                    let _ = shutdown_tx.send(true);
                    let _ = shutdown_state.purge_ephemeral_media();
                }
            });
        }
        Err(err) => {
            let _ = shutdown_tx.send(true);
            let _ = shutdown_state.purge_ephemeral_media();
            tracing::error!(error = %err, "Tauri runtime exited with error");
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::pipeline::run_vad_inference_cycle;
    use ai_router::{AiRouterConfig, InMemoryCredentialProvider};
    use axum::{routing::post, Json, Router};
    use core_domain::buffers::VideoFrame;
    use core_domain::ports::{ActionType, PresentationMode, ProposedAction};
    use serde_json::json;

    use super::*;

    fn test_app_state(base_url: &str) -> Arc<AppState> {
        let mut cfg = AiRouterConfig::default();
        cfg.local.base_url = base_url.to_string();
        let router = AiRouter::new(cfg, Arc::new(InMemoryCredentialProvider::new()))
            .expect("test ai-router");
        let auth = Arc::new(HmacCapabilityAuthority::from_test_key([0x55; 32]));
        Arc::new(AppState::with_components("test-sess", router, auth).expect("test app state"))
    }

    #[test]
    fn boots_fail_closed_in_idle_local_and_purges_on_panic_abort() {
        let state = test_app_state("http://127.0.0.1:11435");
        let snap = state.snapshot().expect("snapshot");
        assert_eq!(snap.state, "Idle");
        assert_eq!(snap.ai_mode, AiMode::Local);
        assert!(!snap.capture_consent_granted);
        assert!(!snap.os_input_permission_ready);

        {
            let mut media = state.media.lock().expect("media lock");
            let _ = media.video_ring.push(VideoFrame {
                sequence_id: 1,
                timestamp_ms: 100,
                width: 4,
                height: 4,
                data: vec![1; 64],
            });
            let _ = media.audio_fifo.push_samples(100, &[500i16; 320]);
            assert_eq!(media.video_ring.len(), 1);
            assert_eq!(media.audio_fifo.len(), 320);
        }

        let panic_res = state.execute_panic_abort().expect("panic abort");
        assert!(panic_res.buffers_purged);
        assert!(panic_res.panic_abort_latency_ms < 50);
        assert_eq!(panic_res.snapshot.state, "Idle");

        let media = state.media.lock().expect("media lock");
        assert!(media.video_ring.is_empty());
        assert!(media.audio_fifo.is_empty());
    }

    #[tokio::test]
    async fn vad_pipeline_gates_on_consent_and_routes_utterance_to_presenting_manual() {
        let app = Router::new()
            .route(
                "/v1/audio/transcriptions",
                post(|| async { Json(json!({ "text": "Summarize quarterly latency metrics." })) }),
            )
            .route(
                "/v1/chat/completions",
                post(|| async {
                    let suggestion = AssistantSuggestion {
                        suggestion_id: "sug-vad-1".to_string(),
                        mode: PresentationMode::ManualCard,
                        talking_points: vec!["p95 latency is under 1.8s".to_string()],
                        proposed_action: Some(ProposedAction {
                            action_type: ActionType::Click,
                            target_hint: "Submit".to_string(),
                            normalized_coords: Some(core_domain::ports::NormalizedCoords {
                                x: 0.5,
                                y: 0.5,
                            }),
                            text_payload: None,
                        }),
                        confidence: 0.92,
                        trace_id: "test-sess-trace-1".to_string(),
                    };
                    let content = serde_json::to_string(&suggestion).expect("serialize");
                    Json(json!({
                        "id": "chatcmpl-1",
                        "model": "llama3.2-vision",
                        "choices": [{
                            "index": 0,
                            "message": { "role": "assistant", "content": content }
                        }]
                    }))
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock server");
        let addr = listener.local_addr().expect("local addr");
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let state = test_app_state(&format!("http://{addr}"));
        let speech_pcm: Vec<i16> = (0..640)
            .map(|i| if (i / 16) % 2 == 0 { 4_000 } else { -4_000 })
            .collect();

        // Without consent, VAD cycle must skip.
        let skipped = run_vad_inference_cycle(
            &state.fsm,
            &state.media,
            &state.ai_router,
            &state.clock,
            &state.session_id,
            "trace-no-consent",
            &speech_pcm,
        )
        .await
        .expect("vad cycle");
        assert!(matches!(
            skipped,
            VadInferenceOutcome::Skipped("consent_required")
        ));

        // Grant consent and run VAD cycle.
        {
            let mut fsm = state.fsm.lock().expect("fsm lock");
            fsm.apply(FsmEvent::GrantCaptureConsent { accepted: true }, None)
                .expect("grant consent");
        }

        let outcome = run_vad_inference_cycle(
            &state.fsm,
            &state.media,
            &state.ai_router,
            &state.clock,
            &state.session_id,
            "trace-with-consent",
            &speech_pcm,
        )
        .await
        .expect("vad cycle");

        match outcome {
            VadInferenceOutcome::SuggestionReady {
                suggestion, state, ..
            } => {
                assert_eq!(suggestion.suggestion_id, "sug-vad-1");
                assert_eq!(state.label(), "Presenting.Manual");
            }
            other => panic!("expected SuggestionReady, got {other:?}"),
        }

        server_task.abort();
    }

    struct TestInputBackend {
        fg_hwnd: std::sync::atomic::AtomicU64,
        switch_fg_after_chars: Option<(usize, u64)>,
        typed: Mutex<Vec<(u64, char)>>,
        clicks: Mutex<Vec<adapters_windows::input::PixelPoint>>,
    }

    impl TestInputBackend {
        fn new(fg: u64, switch_fg_after_chars: Option<(usize, u64)>) -> Self {
            Self {
                fg_hwnd: std::sync::atomic::AtomicU64::new(fg),
                switch_fg_after_chars,
                typed: Mutex::new(Vec::new()),
                clicks: Mutex::new(Vec::new()),
            }
        }
    }

    impl adapters_windows::input::InputBackend for TestInputBackend {
        fn foreground_hwnd(&self) -> Result<u64, DomainError> {
            Ok(self.fg_hwnd.load(Ordering::SeqCst))
        }

        fn window_snapshot(
            &self,
            hwnd: u64,
        ) -> Result<adapters_windows::input::BackendWindowSnapshot, DomainError> {
            Ok(adapters_windows::input::BackendWindowSnapshot {
                hwnd,
                is_visible: true,
                is_minimized: false,
                mapping: adapters_windows::input::CoordinateMappingContext {
                    monitor_dpi: 96,
                    window_rect: adapters_windows::input::PixelRect {
                        left: 0,
                        top: 0,
                        right: 1280,
                        bottom: 720,
                    },
                    uia_rect: None,
                },
            })
        }

        fn hit_test_root_hwnd(
            &self,
            _point: adapters_windows::input::PixelPoint,
        ) -> Result<u64, DomainError> {
            Ok(self.fg_hwnd.load(Ordering::SeqCst))
        }

        fn send_unicode_char(&self, ch: char) -> Result<(), DomainError> {
            let fg = self.fg_hwnd.load(Ordering::SeqCst);
            let mut guard = self.typed.lock().expect("typed");
            guard.push((fg, ch));
            if let Some((threshold, next_hwnd)) = self.switch_fg_after_chars {
                if guard.len() == threshold {
                    self.fg_hwnd.store(next_hwnd, Ordering::SeqCst);
                }
            }
            Ok(())
        }

        fn send_mouse_click(
            &self,
            point: adapters_windows::input::PixelPoint,
        ) -> Result<(), DomainError> {
            self.clicks.lock().expect("clicks").push(point);
            Ok(())
        }

        fn release_modifiers(&self) -> Result<(), DomainError> {
            Ok(())
        }
    }

    fn ready_auto_state(backend: Arc<TestInputBackend>) -> Arc<AppState> {
        let router = AiRouter::new(
            AiRouterConfig::default(),
            Arc::new(InMemoryCredentialProvider::new()),
        )
        .expect("router");
        let auth = Arc::new(HmacCapabilityAuthority::from_test_key([0x77; 32]));
        let signal = InterruptibleAbortSignal::new();
        let adapter = WindowsInputAdapter::with_backend(backend, signal.clone(), (0, 0));
        let state = Arc::new(
            AppState::with_components_and_input(
                "auto-sess",
                router,
                auth,
                signal,
                adapter,
                Some(true),
            )
            .expect("state"),
        );

        let suggestion = AssistantSuggestion {
            suggestion_id: "sug-auto-1".to_string(),
            mode: PresentationMode::AutoAction,
            talking_points: vec!["Proceed".to_string()],
            proposed_action: Some(ProposedAction {
                action_type: ActionType::Click,
                target_hint: "Send".to_string(),
                normalized_coords: Some(core_domain::ports::NormalizedCoords { x: 0.5, y: 0.5 }),
                text_payload: None,
            }),
            confidence: 0.95,
            trace_id: "trace-1".to_string(),
        };

        {
            let mut fsm = state.fsm.lock().expect("fsm");
            fsm.apply(FsmEvent::GrantCaptureConsent { accepted: true }, None)
                .expect("consent");
            fsm.apply(FsmEvent::TriggerCapture, None).expect("capture");
            fsm.apply(FsmEvent::CaptureCompleted, None).expect("infer");
            fsm.apply(FsmEvent::InferenceCompleted { suggestion }, None)
                .expect("present manual");
        }
        state
    }

    #[test]
    fn enable_auto_mode_cross_checks_allowlist_and_executes_click_and_type_text() {
        let backend = Arc::new(TestInputBackend::new(5050, None));
        let state = ready_auto_state(backend.clone());

        let now_ms = state.clock.now_ms();
        let bad_tok = state
            .token_authority
            .mint_token(&state.session_id, now_ms, 60_000, vec![5050])
            .expect("mint");
        // Mismatched allowlist (9999 not in [5050]) must fail closed and revert to Presenting.Manual.
        let err = state.enable_auto_mode_with_token(bad_tok, vec![9999]);
        assert!(err.is_err());
        assert_eq!(state.snapshot().expect("snap").state, "Presenting.Manual");

        // Valid allowlist enters Presenting.Auto and executes Click + TypeText via policy_gate_mut().
        let good_tok = state
            .token_authority
            .mint_token(&state.session_id, now_ms, 60_000, vec![5050])
            .expect("mint");
        let snap = state
            .enable_auto_mode_with_token(good_tok, vec![5050])
            .expect("enable auto");
        assert_eq!(snap.state, "Presenting.Auto");

        let click_action = ProposedAction {
            action_type: ActionType::Click,
            target_hint: "Input".to_string(),
            normalized_coords: Some(core_domain::ports::NormalizedCoords { x: 0.5, y: 0.5 }),
            text_payload: None,
        };
        let snap_after_click = state.execute_auto_action(&click_action).expect("click");
        assert_eq!(snap_after_click.state, "Presenting.Auto");
        assert_eq!(backend.clicks.lock().expect("clicks").len(), 1);

        let text_action = ProposedAction {
            action_type: ActionType::TypeText,
            target_hint: "Input".to_string(),
            normalized_coords: None,
            text_payload: Some("Hello Target A! Chunked safely.".to_string()),
        };
        let snap_after_text = state.execute_auto_action(&text_action).expect("type text");
        assert_eq!(snap_after_text.state, "Presenting.Auto");
        assert_eq!(backend.typed.lock().expect("typed").len(), 31);

        // Panic abort triggers input abort signal and reverts to Presenting.Manual.
        let panic_res = state.execute_panic_abort().expect("panic");
        assert_eq!(panic_res.snapshot.state, "Presenting.Manual");
        assert!(state.input_abort_signal.is_aborted());
    }

    #[test]
    fn mid_stream_hwnd_switch_in_target_a_reverts_to_manual_with_zero_leaked_chars() {
        let backend = Arc::new(TestInputBackend::new(7001, Some((15, 8888))));
        let state = ready_auto_state(backend.clone());
        let now_ms = state.clock.now_ms();
        let tok = state
            .token_authority
            .mint_token(&state.session_id, now_ms, 60_000, vec![7001])
            .expect("mint");
        state
            .enable_auto_mode_with_token(tok, vec![7001])
            .expect("enable auto");

        let text_action = ProposedAction {
            action_type: ActionType::TypeText,
            target_hint: "Editor".to_string(),
            normalized_coords: None,
            text_payload: Some("123456789012345ABCDEFGHIJKLMNO".to_string()),
        };
        let err = state.execute_auto_action(&text_action);
        assert!(err.is_err());
        assert_eq!(state.snapshot().expect("snap").state, "Presenting.Manual");
        let typed = backend.typed.lock().expect("typed");
        assert_eq!(typed.len(), 15);
        assert!(typed.iter().all(|(hwnd, _)| *hwnd == 7001));
    }

    #[test]
    fn multithreaded_panic_abort_mid_jitter_dispatch_completes_under_50ms_with_zero_leaked_chars() {
        for iter in 0..3 {
            let backend = Arc::new(TestInputBackend::new(8080 + iter, None));
            let router = AiRouter::new(
                AiRouterConfig::default(),
                Arc::new(InMemoryCredentialProvider::new()),
            )
            .expect("router");
            let auth = Arc::new(HmacCapabilityAuthority::from_test_key([0x88; 32]));
            let signal = InterruptibleAbortSignal::new();
            let adapter =
                WindowsInputAdapter::with_backend(backend.clone(), signal.clone(), (25, 65));
            let state = Arc::new(
                AppState::with_components_and_input(
                    format!("auto-panic-sess-{iter}"),
                    router,
                    auth,
                    signal,
                    adapter,
                    Some(true),
                )
                .expect("state"),
            );

            // Seed ephemeral media buffers to verify purge on panic abort.
            {
                let mut media = state.media.lock().expect("media lock");
                let _ = media.video_ring.push(VideoFrame {
                    sequence_id: 1,
                    timestamp_ms: 100,
                    width: 4,
                    height: 4,
                    data: vec![7; 64],
                });
                let _ = media.audio_fifo.push_samples(100, &[300i16; 320]);
            }

            let suggestion = AssistantSuggestion {
                suggestion_id: format!("sug-panic-{iter}"),
                mode: PresentationMode::AutoAction,
                talking_points: vec!["Type long response".to_string()],
                proposed_action: Some(ProposedAction {
                    action_type: ActionType::TypeText,
                    target_hint: "Editor".to_string(),
                    normalized_coords: None,
                    text_payload: Some("A".repeat(120)),
                }),
                confidence: 0.96,
                trace_id: format!("trace-panic-{iter}"),
            };

            {
                let mut fsm = state.fsm.lock().expect("fsm");
                fsm.apply(FsmEvent::GrantCaptureConsent { accepted: true }, None)
                    .expect("consent");
                fsm.apply(FsmEvent::TriggerCapture, None).expect("capture");
                fsm.apply(FsmEvent::CaptureCompleted, None).expect("infer");
                fsm.apply(FsmEvent::InferenceCompleted { suggestion }, None)
                    .expect("present manual");
            }

            let now_ms = state.clock.now_ms();
            let tok = state
                .token_authority
                .mint_token(&state.session_id, now_ms, 60_000, vec![8080 + iter])
                .expect("mint");
            state
                .enable_auto_mode_with_token(tok, vec![8080 + iter])
                .expect("enable auto");

            let text_action = ProposedAction {
                action_type: ActionType::TypeText,
                target_hint: "Editor".to_string(),
                normalized_coords: None,
                text_payload: Some("A".repeat(120)),
            };

            let state_bg = Arc::clone(&state);
            let handle = std::thread::spawn(move || state_bg.execute_auto_action(&text_action));

            // Wait until background dispatch has started typing under 25-65 ms jitter.
            let wait_start = std::time::Instant::now();
            while backend.typed.lock().expect("typed").is_empty()
                && wait_start.elapsed() < std::time::Duration::from_millis(500)
            {
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            assert!(
                !backend.typed.lock().expect("typed").is_empty(),
                "background dispatch did not start typing in time"
            );

            // Invoke panic_abort mid-dispatch and measure end-to-end containment latency.
            let abort_wall_start = std::time::Instant::now();
            let panic_res = state.execute_panic_abort().expect("panic abort");
            let abort_wall_ms = abort_wall_start.elapsed().as_millis();

            assert!(
                panic_res.panic_abort_latency_ms < 50 && abort_wall_ms < 50,
                "panic abort exceeded 50 ms budget (reported={} ms, wall={} ms)",
                panic_res.panic_abort_latency_ms,
                abort_wall_ms
            );
            assert!(panic_res.buffers_purged);
            assert!(state.input_abort_signal.is_aborted());
            assert_eq!(panic_res.snapshot.state, "Presenting.Manual");

            let chars_at_abort = backend.typed.lock().expect("typed").len();
            let bg_res = handle.join().expect("join background dispatch");
            assert!(bg_res.is_err(), "aborted dispatch must return Err");

            let chars_after_join = backend.typed.lock().expect("typed").len();
            assert_eq!(
                chars_after_join, chars_at_abort,
                "zero post-abort characters may leak after execute_panic_abort()"
            );
            assert!(
                chars_after_join < 120,
                "batch should have aborted before completing all 120 chars"
            );

            let media = state.media.lock().expect("media lock");
            assert!(media.video_ring.is_empty());
            assert!(media.audio_fifo.is_empty());
        }
    }

    #[test]
    fn capture_active_gates_on_consent_and_pauses_on_panic() {
        let state = test_app_state("http://127.0.0.1:11435");
        assert!(!state.is_capture_active());

        {
            let mut fsm = state.fsm.lock().expect("fsm lock");
            fsm.apply(FsmEvent::GrantCaptureConsent { accepted: true }, None)
                .expect("grant consent");
        }
        assert!(state.is_capture_active());

        let _ = state.execute_panic_abort().expect("panic abort");
        assert!(!state.is_capture_active());

        {
            let mut fsm = state.fsm.lock().expect("fsm lock");
            fsm.apply(FsmEvent::GrantCaptureConsent { accepted: false }, None)
                .expect("revoke consent");
        }
        assert!(!state.is_capture_active());
    }

    #[tokio::test]
    async fn trigger_capture_returns_explicit_no_context_error_without_calling_llm() {
        let chat_calls = Arc::new(AtomicU64::new(0));
        let chat_calls_handler = Arc::clone(&chat_calls);

        let app = Router::new().route(
            "/v1/chat/completions",
            post(move || {
                let calls = Arc::clone(&chat_calls_handler);
                async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    Json(json!({ "id": "unexpected", "choices": [] }))
                }
            }),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock server");
        let addr = listener.local_addr().expect("local addr");
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let state = test_app_state(&format!("http://{addr}"));
        {
            let mut fsm = state.fsm.lock().expect("fsm lock");
            fsm.apply(FsmEvent::GrantCaptureConsent { accepted: true }, None)
                .expect("grant consent");
        }

        let err = execute_trigger_capture(&state, None)
            .await
            .expect_err("expected explicit no-context error");
        assert!(err.contains("no capture context available"));
        assert_eq!(chat_calls.load(Ordering::SeqCst), 0);
        assert_eq!(
            state.snapshot().expect("snapshot").state,
            "Presenting.Manual"
        );

        server_task.abort();
    }

    #[tokio::test]
    async fn trigger_capture_transcribes_buffered_audio_into_chat_request() {
        let captured_user_prompt = Arc::new(Mutex::new(String::new()));
        let captured_prompt_handler = Arc::clone(&captured_user_prompt);

        let app = Router::new()
            .route(
                "/v1/audio/transcriptions",
                post(|| async { Json(json!({ "text": "Summarize quarterly latency metrics." })) }),
            )
            .route(
                "/v1/chat/completions",
                post(move |Json(body): Json<serde_json::Value>| {
                    let prompt_out = Arc::clone(&captured_prompt_handler);
                    async move {
                        if let Some(content) = body["messages"][1]["content"].as_str() {
                            *prompt_out.lock().expect("prompt lock") = content.to_string();
                        }
                        let suggestion = AssistantSuggestion {
                            suggestion_id: "sug-trigger-1".to_string(),
                            mode: PresentationMode::ManualCard,
                            talking_points: vec!["Latency is within budget.".to_string()],
                            proposed_action: None,
                            confidence: 0.9,
                            trace_id: "test-sess-trace-1".to_string(),
                        };
                        let content = serde_json::to_string(&suggestion).expect("serialize");
                        Json(json!({
                            "id": "chatcmpl-trigger-1",
                            "model": "llama3.2-vision",
                            "choices": [{
                                "index": 0,
                                "message": { "role": "assistant", "content": content }
                            }]
                        }))
                    }
                }),
            );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock server");
        let addr = listener.local_addr().expect("local addr");
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });

        let state = test_app_state(&format!("http://{addr}"));
        {
            let mut fsm = state.fsm.lock().expect("fsm lock");
            fsm.apply(FsmEvent::GrantCaptureConsent { accepted: true }, None)
                .expect("grant consent");
        }
        // Ingest live audio frames (voiced speech) through process_media_tick so VAD buffers
        // the active utterance rather than inserting samples directly into audio_fifo.
        let speech_pcm: Vec<i16> = (0..960)
            .map(|i| if (i / 16) % 2 == 0 { 4_000 } else { -4_000 })
            .collect();
        let _ = process_media_tick(&state, None, &speech_pcm, None)
            .await
            .expect("live audio ingest");

        let snap = execute_trigger_capture(&state, None)
            .await
            .expect("trigger_capture with audio context");
        assert_eq!(snap.state, "Presenting.Manual");
        let prompt = captured_user_prompt.lock().expect("prompt lock").clone();
        assert!(prompt.contains("Summarize quarterly latency metrics."));

        server_task.abort();
    }

    #[test]
    fn consent_withdrawal_revokes_authority_even_when_media_lock_poisoned_and_resume_works() {
        let state = test_app_state("http://127.0.0.1:11434");
        execute_grant_capture_consent(&state, true, None).expect("grant consent");
        assert!(state.is_capture_active());

        let abort_res = state.execute_panic_abort().expect("panic abort");
        assert!(abort_res.snapshot.capture_paused);
        assert!(!state.is_capture_active());

        let resumed = execute_resume_capture(&state, None).expect("resume capture");
        assert!(!resumed.capture_paused);
        assert!(state.is_capture_active());

        // Poison media mutex on a separate thread and verify consent withdrawal still revokes authority.
        let state_for_poison = Arc::clone(&state);
        let _ = std::thread::spawn(move || {
            let _guard = state_for_poison.media.lock().expect("media lock");
            panic!("intentional poison for test");
        })
        .join();

        let revoked = execute_grant_capture_consent(&state, false, None)
            .expect("consent withdrawal must succeed even if media cleanup fails");
        assert!(!revoked.capture_consent_granted);
        assert_eq!(revoked.state, "Idle");
        assert_eq!(revoked.buffers_purged, Some(false));
        assert!(revoked.cleanup_error.is_some());
    }

    #[test]
    fn resume_capture_cannot_clear_pause_from_newer_panic() {
        let state = test_app_state("http://127.0.0.1:11434");
        execute_grant_capture_consent(&state, true, None).expect("grant consent");

        // First panic pauses capture at epoch 1.
        let abort1 = state.execute_panic_abort().expect("first panic");
        assert!(abort1.snapshot.capture_paused);
        let stale_epoch = state.capture_pause_epoch();

        // Simulate a newer panic occurring before resume completes its re-arm.
        state.pause_capture_on_panic();
        assert!(!state.rearm_capture_if_epoch(stale_epoch));
        assert!(state.is_capture_paused());
        assert!(!state.is_capture_active());
    }

    #[test]
    fn ingest_media_tick_sync_drops_stale_generation_and_paused_ticks() {
        let state = test_app_state("http://127.0.0.1:11434");
        execute_grant_capture_consent(&state, true, None).expect("grant consent");
        let active_gen = state.capture_generation.load(Ordering::SeqCst);

        // Stale generation is discarded without inserting samples.
        let res_stale =
            ingest_media_tick_sync(&state, None, &[100, -100], Some(active_gen + 1), None)
                .expect("ingest stale");
        assert!(res_stale.is_none());

        // Valid generation succeeds while active.
        let res_ok = ingest_media_tick_sync(&state, None, &[100, -100], Some(active_gen), None)
            .expect("ingest valid");
        assert!(res_ok.is_some());

        // After panic abort, old generation is rejected.
        state.execute_panic_abort().expect("panic");
        let res_after_panic =
            ingest_media_tick_sync(&state, None, &[100, -100], Some(active_gen), None)
                .expect("ingest after panic");
        assert!(res_after_panic.is_none());
    }

    #[tokio::test]
    async fn vad_inference_cycle_rejects_stale_capture_generation_and_paused_capture() {
        let state = test_app_state("http://127.0.0.1:11434");
        execute_grant_capture_consent(&state, true, None).expect("grant consent");
        let stale_gen = state.capture_generation.load(Ordering::SeqCst);
        let turn_before = state.inference_turn_id.load(Ordering::SeqCst);

        // Withdraw and re-grant consent, advancing capture_generation.
        execute_grant_capture_consent(&state, false, None).expect("withdraw");
        execute_grant_capture_consent(&state, true, None).expect("re-grant");

        let outcome = run_vad_inference_cycle_with_turn(
            VadInferenceContext {
                fsm_lock: &state.fsm,
                media_lock: &state.media,
                ai_router: &state.ai_router,
                clock: &state.clock,
                turn_counter: &state.inference_turn_id,
                session_id: &state.session_id,
                capture_generation: Some(&state.capture_generation),
                expected_capture_generation: Some(stale_gen),
                capture_pause_state: Some(&state.capture_pause_state),
            },
            "trace-stale-gen",
            &[1_000; 320],
        )
        .await
        .expect("vad cycle");

        assert!(matches!(
            outcome,
            crate::pipeline::VadInferenceOutcome::Skipped("capture_invalidated")
        ));
        assert_eq!(
            state.inference_turn_id.load(Ordering::SeqCst),
            turn_before,
            "stale audio must not allocate a fresh turn_id"
        );

        // Also verify paused capture is rejected even with current generation.
        let current_gen = state.capture_generation.load(Ordering::SeqCst);
        state.pause_capture_on_panic();
        let outcome_paused = run_vad_inference_cycle_with_turn(
            VadInferenceContext {
                fsm_lock: &state.fsm,
                media_lock: &state.media,
                ai_router: &state.ai_router,
                clock: &state.clock,
                turn_counter: &state.inference_turn_id,
                session_id: &state.session_id,
                capture_generation: Some(&state.capture_generation),
                expected_capture_generation: Some(current_gen),
                capture_pause_state: Some(&state.capture_pause_state),
            },
            "trace-paused",
            &[1_000; 320],
        )
        .await
        .expect("vad cycle paused");

        assert!(matches!(
            outcome_paused,
            crate::pipeline::VadInferenceOutcome::Skipped("capture_invalidated")
        ));
        assert_eq!(state.inference_turn_id.load(Ordering::SeqCst), turn_before);
    }
}
