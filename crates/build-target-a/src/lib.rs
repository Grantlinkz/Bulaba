//! `build-target-a` — Windows Same-OS Overlay host (Tauri v2, `profile-a-auto-capable`).
//!
//! Boots fail-closed into `FsmState::Idle`, `AiMode::Local` (`127.0.0.1`), and
//! `Presenting.Manual` as the default presentation sub-mode.

pub mod pipeline;
pub mod token;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use adapters_windows::overlay::InteractiveRect;
use adapters_windows::WindowsCredentialProvider;
use ai_router::{AiRouter, AiRouterConfig};
use core_domain::clock::MonotonicClock;
use core_domain::fsm::{FsmEvent, FsmState, SessionFsm};
use core_domain::ports::{AiMode, AssistantSuggestion, InferenceRequest};
use core_domain::router::{Modality, Persona, PromptRouter};
use core_domain::DomainError;
use serde::{Deserialize, Serialize};
use tauri::{Emitter, Manager};
use tokio::sync::RwLock;

use crate::pipeline::{
    ingest_media_step, run_vad_inference_cycle, AvSyncStatusEvent, MediaPipelineState,
    StdMonotonicClock, VadInferenceOutcome,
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

/// Shared backend state managed by Tauri v2.
pub struct AppState {
    pub session_id: String,
    pub fsm: Mutex<SessionFsm>,
    pub media: Mutex<MediaPipelineState>,
    pub ai_router: Arc<RwLock<AiRouter>>,
    pub ai_mode_lock: tokio::sync::Mutex<()>,
    pub token_authority: Arc<HmacCapabilityAuthority>,
    pub clock: Arc<StdMonotonicClock>,
    trace_counter: AtomicU64,
}

impl AppState {
    /// Initializes `AppState` with fail-closed defaults (`Idle`, `Local`, zero consent).
    pub fn new(session_id: impl Into<String>) -> Result<Self, DomainError> {
        let session_id = session_id.into();
        let credentials = Arc::new(WindowsCredentialProvider::default());
        let token_authority = Arc::new(HmacCapabilityAuthority::from_credentials_or_ephemeral(
            credentials.as_ref(),
        )?);
        let router = AiRouter::new(AiRouterConfig::default(), credentials)?;
        Self::with_components(session_id, router, token_authority)
    }

    /// Initializes `AppState` with explicit router and token authority (used in tests).
    pub fn with_components(
        session_id: impl Into<String>,
        router: AiRouter,
        token_authority: Arc<HmacCapabilityAuthority>,
    ) -> Result<Self, DomainError> {
        let session_id = session_id.into();
        Ok(Self {
            fsm: Mutex::new(SessionFsm::new(session_id.clone())),
            media: Mutex::new(MediaPipelineState::default()),
            ai_router: Arc::new(RwLock::new(router)),
            ai_mode_lock: tokio::sync::Mutex::new(()),
            token_authority,
            clock: Arc::new(StdMonotonicClock::new()),
            session_id,
            trace_counter: AtomicU64::new(1),
        })
    }

    /// Generates a monotonic trace identifier for inference/capture turns.
    #[must_use]
    pub fn next_trace_id(&self) -> String {
        let seq = self.trace_counter.fetch_add(1, Ordering::Relaxed);
        format!("{}-trace-{seq}", self.session_id)
    }

    /// Phase 3 invariant: OS input permission/preflight (`InputPort` + `GetDpiForMonitor` + UIA)
    /// remains fail-closed until Phase 5.
    #[must_use]
    pub const fn os_input_permission_ready(&self) -> bool {
        false
    }

    /// Returns a sanitized snapshot of the current FSM state.
    pub fn snapshot(&self) -> Result<SessionStateSnapshot, DomainError> {
        let fsm = self
            .fsm
            .lock()
            .map_err(|_| DomainError::PortError("SessionFsm lock poisoned".to_string()))?;
        Ok(snapshot_from_fsm(&self.session_id, &fsm, self.os_input_permission_ready()))
    }

    /// Purges all ephemeral media buffers and cancels any in-flight AI request.
    pub fn purge_ephemeral_media(&self) -> Result<(), String> {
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

    /// Executes `panic_abort` synchronously in `< 50 ms`, purging buffers and reverting to `Presenting.Manual`.
    pub fn execute_panic_abort(&self) -> Result<PanicAbortResult, DomainError> {
        let start_ms = self.clock.now_ms();
        let cleanup_res = self.purge_ephemeral_media();

        let snapshot = {
            let mut fsm = self
                .fsm
                .lock()
                .map_err(|_| DomainError::PortError("SessionFsm lock poisoned".to_string()))?;
            let _ = fsm.apply(FsmEvent::PanicAbort, None)?;
            if matches!(fsm.state(), FsmState::ContainmentAborting { .. }) {
                let _ = fsm.apply(
                    FsmEvent::ContainmentCompleted {
                        revert_to_idle: false,
                    },
                    None,
                )?;
            }
            snapshot_from_fsm(&self.session_id, &fsm, self.os_input_permission_ready())
        };

        let latency_ms = self.clock.now_ms().saturating_sub(start_ms);
        let buffers_purged = cleanup_res.is_ok();
        let cleanup_error = cleanup_res.err();
        tracing::warn!(
            session_id = %self.session_id,
            bulaba_panic_abort_latency_ms = latency_ms,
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
}

fn snapshot_from_fsm(
    session_id: &str,
    fsm: &SessionFsm,
    os_input_permission_ready: bool,
) -> SessionStateSnapshot {
    let abort_reason = match fsm.state() {
        FsmState::ContainmentAborting { reason } => Some(reason.as_str().to_string()),
        _ => None,
    };
    SessionStateSnapshot {
        session_id: session_id.to_string(),
        state: fsm.state().label().to_string(),
        ai_mode: fsm.ai_mode(),
        capture_consent_granted: fsm.capture_consent_granted(),
        cloud_consent_granted: fsm.cloud_consent_granted(),
        os_input_permission_ready,
        abort_reason,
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
fn get_session_state(state: tauri::State<'_, Arc<AppState>>) -> Result<SessionStateSnapshot, String> {
    state.snapshot().map_err(|e| e.to_string())
}

#[tauri::command]
fn grant_capture_consent(
    accepted: bool,
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<SessionStateSnapshot, String> {
    if !accepted {
        state.purge_ephemeral_media();
    }
    let snapshot = {
        let mut fsm = state
            .fsm
            .lock()
            .map_err(|_| "SessionFsm lock poisoned".to_string())?;
        fsm.apply(FsmEvent::GrantCaptureConsent { accepted }, None)
            .map_err(|e| e.to_string())?;
        snapshot_from_fsm(&state.session_id, &fsm, state.os_input_permission_ready())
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
async fn set_ai_mode(
    mode: AiMode,
    consent_confirmed: bool,
    app: tauri::AppHandle,
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<SessionStateSnapshot, String> {
    let _mode_guard = state.ai_mode_lock.lock().await;

    let snapshot = {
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
        snapshot_from_fsm(&state.session_id, &fsm, state.os_input_permission_ready())
    };

    {
        let mut router = state.ai_router.write().await;
        router.set_cloud_consent(mode == AiMode::Cloud && consent_confirmed);
    }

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
    let trace_id = state.next_trace_id();
    let start_ms = state.clock.now_ms();

    let (ai_mode, has_video) = {
        let mut fsm = state
            .fsm
            .lock()
            .map_err(|_| "SessionFsm lock poisoned".to_string())?;
        fsm.apply(FsmEvent::TriggerCapture, None)
            .map_err(|e| e.to_string())?;
        fsm.apply(FsmEvent::CaptureCompleted, None)
            .map_err(|e| e.to_string())?;
        let has_video = state
            .media
            .lock()
            .map(|m| !m.video_ring.is_empty())
            .unwrap_or(false);
        (fsm.ai_mode(), has_video)
    };

    let prompt_router = PromptRouter::new(Persona::DecisionSupport, 4);
    let route = prompt_router
        .build_route(has_video, true, ai_mode)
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
        transcript_segment: None,
        ocr_context: None,
    };

    let infer_res: Result<AssistantSuggestion, DomainError> = {
        let router = state.ai_router.read().await;
        router.infer_async(&req).await
    };

    let (snapshot, maybe_suggestion) = {
        let mut fsm = state
            .fsm
            .lock()
            .map_err(|_| "SessionFsm lock poisoned".to_string())?;
        match infer_res {
            Ok(suggestion) => {
                fsm.apply(
                    FsmEvent::InferenceCompleted {
                        suggestion: suggestion.clone(),
                    },
                    None,
                )
                .map_err(|e| e.to_string())?;
                (
                    snapshot_from_fsm(&state.session_id, &fsm, state.os_input_permission_ready()),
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
                state.purge_ephemeral_media();
                (
                    snapshot_from_fsm(&state.session_id, &fsm, state.os_input_permission_ready()),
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

    if let Some(suggestion) = maybe_suggestion {
        let _ = app.emit(EVENT_AI_SUGGESTION_READY, suggestion);
    }
    let _ = app.emit(
        EVENT_FSM_STATE_CHANGED,
        FsmStateChangedEvent {
            snapshot: snapshot.clone(),
        },
    );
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
        return Err(
            "Presenting.Auto OS input permissions/preflight are disabled until Phase 5"
                .to_string(),
        );
    }
    let now_ms = state.clock.now_ms();
    let token = state
        .token_authority
        .mint_token(
            &state.session_id,
            now_ms,
            DEFAULT_CAPABILITY_TTL_MS,
            target_hwnd_allowlist.clone(),
        )
        .map_err(|e| e.to_string())?;

    Ok(IssuedCapabilityToken {
        capability_token: token,
        expires_at_ms: now_ms.saturating_add(DEFAULT_CAPABILITY_TTL_MS),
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
    if target_hwnd_allowlist.is_empty() {
        return Err("target_hwnd_allowlist must not be empty".to_string());
    }

    let now_ms = state.clock.now_ms();
    let snapshot = {
        let mut fsm = state
            .fsm
            .lock()
            .map_err(|_| "SessionFsm lock poisoned".to_string())?;
        fsm.apply(
            FsmEvent::RequestAutoMode {
                ui_toggle: true,
                os_permission_ok: state.os_input_permission_ready(),
                raw_token: capability_token,
                now_ms,
            },
            Some(state.token_authority.as_ref()),
        )
        .map_err(|e| e.to_string())?;
        snapshot_from_fsm(&state.session_id, &fsm, state.os_input_permission_ready())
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
fn update_overlay_interactive_rects(rects: Vec<InteractiveRect>) -> Result<(), String> {
    #[cfg(windows)]
    adapters_windows::overlay::win32::set_overlay_interactive_rects(rects);
    #[cfg(not(windows))]
    let _ = rects;
    Ok(())
}

/// Processes one synthetic or live media tick through `MediaPipelineState` and emits events.
pub async fn process_media_tick(
    state: &Arc<AppState>,
    frame: Option<core_domain::buffers::VideoFrame>,
    pcm_samples: &[i16],
    app: Option<&tauri::AppHandle>,
) -> Result<AvSyncStatusEvent, DomainError> {
    let now_ms = state.clock.now_ms();
    let outcome = {
        let mut media = state
            .media
            .lock()
            .map_err(|_| DomainError::PortError("MediaPipelineState lock poisoned".to_string()))?;
        ingest_media_step(&mut media, frame, pcm_samples, now_ms)
    };

    if let Some(handle) = app {
        let _ = handle.emit(EVENT_MEDIA_AV_SYNC_STATUS, &outcome.sync_event);
    }

    for utterance in outcome.completed_utterances {
        let trace_id = state.next_trace_id();
        match run_vad_inference_cycle(
            &state.fsm,
            &state.media,
            &state.ai_router,
            &state.clock,
            &state.session_id,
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

/// Boots the Build Target A Tauri v2 application.
pub fn run() {
    init_structured_logging();

    let app_state = match AppState::new("bulaba-target-a-session") {
        Ok(state) => Arc::new(state),
        Err(err) => {
            tracing::error!(error = %err, "failed to initialize Build Target A state");
            return;
        }
    };

    let result = tauri::Builder::default()
        .manage(app_state)
        .setup(|app| {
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
            set_ai_mode,
            trigger_capture,
            panic_abort,
            issue_capability_token,
            enable_auto_mode,
            update_overlay_interactive_rects,
        ])
        .run(tauri::generate_context!());

    if let Err(err) = result {
        tracing::error!(error = %err, "Tauri runtime exited with error");
    }
}

#[cfg(test)]
mod tests {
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
        assert_eq!(panic_res.snapshot.state, "Presenting.Manual");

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
                        "choices": [{ "message": { "role": "assistant", "content": content } }]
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
}
