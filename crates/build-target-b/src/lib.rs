//! `build-target-b` — Read-Only Companion host (Tauri v2).
//!
//! Compile-time isolated from `profile-a-auto-capable`, `adapters-windows`, and `InputPort`.
//! Boots fail-closed into `FsmState::Idle`, `AiMode::Local` (`127.0.0.1`),
//! `Presenting.Manual`, zero capture consent, and `HardwareTapStatus::NoSignal`.

pub mod pipeline;

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use adapters_hardware_tap::{HardwareCredentialProvider, HardwareTapReport};
use ai_router::{AiRouter, AiRouterConfig};
use core_domain::clock::MonotonicClock;
use core_domain::fsm::{FsmEvent, FsmState, SessionFsm};
use core_domain::ports::{AiMode, AssistantSuggestion, InferenceRequest};
use core_domain::router::{Modality, Persona, PromptRouter};
use core_domain::DomainError;
use serde::{Deserialize, Serialize};
use tauri::Emitter;
use tokio::sync::RwLock;

use crate::pipeline::{MediaPipelineState, StdMonotonicClock};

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
}

/// Shared backend state managed by Tauri v2 for Build Target B.
pub struct AppState {
    pub session_id: String,
    pub fsm: Mutex<SessionFsm>,
    pub media: Mutex<MediaPipelineState>,
    pub tap_report: Mutex<HardwareTapReport>,
    pub ai_router: Arc<RwLock<AiRouter>>,
    pub clock: Arc<StdMonotonicClock>,
    trace_counter: AtomicU64,
}

impl AppState {
    /// Initializes `AppState` with fail-closed defaults (`Idle`, `Local`, zero consent).
    pub fn new(session_id: impl Into<String>) -> Result<Self, DomainError> {
        let session_id = session_id.into();
        let credentials = Arc::new(HardwareCredentialProvider::default());
        let router = AiRouter::new(AiRouterConfig::default(), credentials)?;
        Self::with_router(session_id, router)
    }

    /// Initializes `AppState` with an explicit [`AiRouter`] (used in tests and benchmarks).
    pub fn with_router(
        session_id: impl Into<String>,
        router: AiRouter,
    ) -> Result<Self, DomainError> {
        let session_id = session_id.into();
        Ok(Self {
            fsm: Mutex::new(SessionFsm::new(session_id.clone())),
            media: Mutex::new(MediaPipelineState::default()),
            tap_report: Mutex::new(HardwareTapReport::default()),
            ai_router: Arc::new(RwLock::new(router)),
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

    /// Target B is compile-time read-only and never exposes OS input permissions.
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
        Ok(snapshot_from_fsm(&self.session_id, &fsm))
    }

    /// Returns the latest hardware-tap / EDID-splitter readiness report.
    pub fn hardware_tap_status(&self) -> Result<HardwareTapReport, DomainError> {
        let report = self
            .tap_report
            .lock()
            .map_err(|_| DomainError::PortError("HardwareTapReport lock poisoned".to_string()))?;
        Ok(report.clone())
    }

    /// Updates the cached [`HardwareTapReport`] non-blockingly.
    pub fn update_hardware_tap_status(&self, report: HardwareTapReport) -> Result<(), DomainError> {
        let mut guard = self
            .tap_report
            .lock()
            .map_err(|_| DomainError::PortError("HardwareTapReport lock poisoned".to_string()))?;
        *guard = report;
        Ok(())
    }

    /// Purges all ephemeral media buffers and cancels any in-flight AI request.
    pub fn purge_ephemeral_media(&self) {
        if let Ok(mut media) = self.media.lock() {
            media.purge_ephemeral();
        }
        if let Ok(router) = self.ai_router.try_read() {
            router.cancel_in_flight();
        }
    }

    /// Executes `panic_abort` synchronously in `< 50 ms`, purging buffers and reverting to `Presenting.Manual`.
    pub fn execute_panic_abort(&self) -> Result<PanicAbortResult, DomainError> {
        let start_ms = self.clock.now_ms();
        self.purge_ephemeral_media();

        let snapshot = {
            let mut fsm = self
                .fsm
                .lock()
                .map_err(|_| DomainError::PortError("SessionFsm lock poisoned".to_string()))?;
            let _ = fsm.apply(FsmEvent::PanicAbort, None)?;
            let _ = fsm.apply(
                FsmEvent::ContainmentCompleted {
                    revert_to_idle: false,
                },
                None,
            )?;
            snapshot_from_fsm(&self.session_id, &fsm)
        };

        let latency_ms = self.clock.now_ms().saturating_sub(start_ms);
        tracing::warn!(
            session_id = %self.session_id,
            bulaba_panic_abort_latency_ms = latency_ms,
            state = %snapshot.state,
            "Target B panic_abort executed and ephemeral buffers purged"
        );

        Ok(PanicAbortResult {
            snapshot,
            panic_abort_latency_ms: latency_ms,
            buffers_purged: true,
        })
    }
}

fn snapshot_from_fsm(session_id: &str, fsm: &SessionFsm) -> SessionStateSnapshot {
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
        os_input_permission_ready: false,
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
fn get_hardware_tap_status(
    state: tauri::State<'_, Arc<AppState>>,
) -> Result<HardwareTapReport, String> {
    state.hardware_tap_status().map_err(|e| e.to_string())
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
        snapshot_from_fsm(&state.session_id, &fsm)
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
        snapshot_from_fsm(&state.session_id, &fsm)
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
                (snapshot_from_fsm(&state.session_id, &fsm), Some(suggestion))
            }
            Err(_) => {
                let _ = fsm.apply(FsmEvent::InferenceFailedSchema, None);
                let _ = fsm.apply(
                    FsmEvent::ContainmentCompleted {
                        revert_to_idle: false,
                    },
                    None,
                );
                (snapshot_from_fsm(&state.session_id, &fsm), None)
            }
        }
    };

    let latency_ms = state.clock.now_ms().saturating_sub(start_ms);
    tracing::info!(
        session_id = %state.session_id,
        trace_id = %trace_id,
        mode = ?ai_mode,
        trigger = "hotkey",
        bulaba_capture_to_present_ms = latency_ms,
        "Target B trigger_capture completed"
    );

    let _ = app.emit(
        EVENT_FSM_STATE_CHANGED,
        FsmStateChangedEvent {
            snapshot: snapshot.clone(),
        },
    );

    if let Some(suggestion) = maybe_suggestion {
        let _ = app.emit(EVENT_AI_SUGGESTION_READY, suggestion);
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

/// Boots the Tauri v2 read-only companion host (`build-target-b`).
pub fn run() {
    init_structured_logging();

    let app_state = match AppState::new("target-b-session") {
        Ok(state) => Arc::new(state),
        Err(err) => {
            tracing::error!(error = %err, "Failed to initialize build-target-b AppState");
            return;
        }
    };

    let builder = tauri::Builder::default()
        .manage(app_state)
        .invoke_handler(tauri::generate_handler![
            get_session_state,
            get_hardware_tap_status,
            grant_capture_consent,
            set_ai_mode,
            trigger_capture,
            panic_abort,
        ]);

    if let Err(err) = builder.run(tauri::generate_context!()) {
        tracing::error!(error = %err, "build-target-b Tauri runtime exited with error");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pipeline::{ingest_hardware_tap_step, run_vad_inference_cycle, VadInferenceOutcome};
    use adapters_hardware_tap::{
        HardwareTapAudioAdapter, HardwareTapScreenAdapter, HardwareTapStatus, RawUvcFrame,
        SyntheticUacBackend, SyntheticUvcBackend,
    };
    use ai_router::{AiRouterConfig, CredentialProvider};
    use axum::extract::Multipart;
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use core_domain::buffers::{
        AUDIO_FIFO_CAPACITY_SAMPLES, VAD_SILENCE_HANGOVER_MS, VAD_SPEECH_RMS_THRESHOLD,
    };
    use core_domain::fsm::PresentationSubMode;
    use serde_json::json;
    use tokio::net::TcpListener;

    #[derive(Debug, Default)]
    struct StaticTestCredentials {
        cloud_key: Option<String>,
    }

    impl CredentialProvider for StaticTestCredentials {
        fn get_secret(&self, _key: &str) -> Result<Option<String>, DomainError> {
            Ok(self.cloud_key.clone())
        }
    }

    async fn spawn_mock_openai_server() -> String {
        async fn healthz() -> Json<serde_json::Value> {
            Json(json!({ "status": "ok" }))
        }

        async fn transcriptions(mut multipart: Multipart) -> Json<serde_json::Value> {
            while let Ok(Some(_field)) = multipart.next_field().await {}
            Json(json!({
                "text": "Explain how Build Target B isolates hardware tap ingestion."
            }))
        }

        async fn chat_completions() -> Json<serde_json::Value> {
            let suggestion = json!({
                "suggestion_id": "sugg-target-b-1",
                "mode": "manual_card",
                "talking_points": [
                    "Target B ingests unencrypted HDMI via EDID splitter + UVC/UAC.",
                    "InputPort and auto-execution UI are compiled out."
                ],
                "proposed_action": null,
                "confidence": 0.94,
                "trace_id": "trace-target-b-1"
            });
            Json(json!({
                "id": "chatcmpl-target-b",
                "choices": [{
                    "index": 0,
                    "message": {
                        "role": "assistant",
                        "content": suggestion.to_string()
                    },
                    "finish_reason": "stop"
                }]
            }))
        }

        let app = Router::new()
            .route("/healthz", get(healthz))
            .route("/v1/audio/transcriptions", post(transcriptions))
            .route("/v1/chat/completions", post(chat_completions));

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        format!("http://{addr}")
    }

    #[test]
    fn boots_fail_closed_into_idle_local_manual_with_no_signal() {
        let state = AppState::new("boot-b-test").unwrap();
        let snap = state.snapshot().unwrap();
        assert_eq!(snap.state, "Idle");
        assert_eq!(snap.ai_mode, AiMode::Local);
        assert!(!snap.capture_consent_granted);
        assert!(!snap.cloud_consent_granted);
        assert!(!snap.os_input_permission_ready);

        let tap = state.hardware_tap_status().unwrap();
        assert_eq!(tap.status, HardwareTapStatus::NoSignal);
        assert!(!tap.edid_splitter_locked);
    }

    #[test]
    fn panic_abort_purges_buffers_and_reverts_to_manual_under_50ms() {
        let state = AppState::new("abort-b-test").unwrap();
        {
            let mut fsm = state.fsm.lock().unwrap();
            fsm.apply(FsmEvent::GrantCaptureConsent { accepted: true }, None)
                .unwrap();
        }
        {
            let mut media = state.media.lock().unwrap();
            let mut uvc = HardwareTapScreenAdapter::new(SyntheticUvcBackend::healthy(1280, 720, 90));
            let frame = uvc.capture_frame(100).unwrap();
            media.video_ring.push(frame);
            media.audio_fifo.push_samples(100, &[500; 320]);
        }

        let res = state.execute_panic_abort().unwrap();
        assert!(res.buffers_purged);
        assert!(res.panic_abort_latency_ms < 50);
        assert_eq!(
            res.snapshot.state,
            FsmState::Presenting(PresentationSubMode::Manual).label()
        );

        let media = state.media.lock().unwrap();
        assert!(media.video_ring.is_empty());
        assert!(media.audio_fifo.is_empty());
    }

    #[test]
    fn hardware_tap_pipeline_recovers_from_hdcp_black_frame_and_audio_gap_marker() {
        let mut uvc_backend = SyntheticUvcBackend::healthy(1920, 1080, 120);
        uvc_backend.push_frame(Some(RawUvcFrame {
            width: 1920,
            height: 1080,
            data: vec![0; 64],
            signal_present: true,
            degraded: false,
        }));

        let mut uac_backend = SyntheticUacBackend::new(vec![400; 320]);
        uac_backend.push_chunk(vec![400; AUDIO_FIFO_CAPACITY_SAMPLES]);
        uac_backend.push_chunk(vec![400; 640]);

        let mut screen = HardwareTapScreenAdapter::new(uvc_backend);
        let mut audio = HardwareTapAudioAdapter::new(uac_backend);
        let mut media = MediaPipelineState::default();

        // Tick 1: HDCP black frame + full audio buffer
        let (out1, rep1) = ingest_hardware_tap_step(&mut screen, &mut audio, &mut media, 100);
        assert_eq!(rep1.status, HardwareTapStatus::HdcpBlackFrame);
        assert!(!rep1.edid_splitter_locked);
        assert!(!out1.sync_event.gap_marker_detected);

        // Tick 2: UVC recovers to Ready + Audio overflow emits AudioGapMarker
        let (out2, rep2) = ingest_hardware_tap_step(&mut screen, &mut audio, &mut media, 133);
        assert_eq!(rep2.status, HardwareTapStatus::Ready);
        assert!(rep2.edid_splitter_locked);
        assert!(out2.sync_event.gap_marker_detected);
        assert_eq!(out2.sync_event.status, "in_sync");
        assert!(out2.sync_event.abs_drift_ms <= 250);
    }

    #[tokio::test]
    async fn synthetic_hdmi_uvc_uac_pipeline_meets_v1_latency_and_av_sync_budgets() {
        let base_url = spawn_mock_openai_server().await;
        let mut cfg = AiRouterConfig::default();
        cfg.local.base_url = base_url;
        cfg.local.stt_model = "whisper-local".to_string();
        cfg.local.llm_model = "qwen-local".to_string();

        let creds = Arc::new(StaticTestCredentials {
            cloud_key: Some("test-secret-key".to_string()),
        });
        let router = AiRouter::new(cfg, creds).unwrap();
        let state = AppState::with_router("bench-target-b", router).unwrap();

        {
            let mut fsm = state.fsm.lock().unwrap();
            fsm.apply(FsmEvent::GrantCaptureConsent { accepted: true }, None)
                .unwrap();
        }

        let mut screen =
            HardwareTapScreenAdapter::new(SyntheticUvcBackend::healthy(1920, 1080, 140));
        let mut audio =
            HardwareTapAudioAdapter::new(SyntheticUacBackend::new(vec![VAD_SPEECH_RMS_THRESHOLD + 500; 320]));

        // Simulate 4-frame drop-oldest video ring + speech + silence hangover VAD trigger
        let mut captured_utterances = Vec::new();
        let mut tap_report = HardwareTapReport::default();

        // 5 frames at 33 ms intervals -> tests 4-frame drop-oldest ring
        for i in 0..5u64 {
            let mut media = state.media.lock().unwrap();
            let (outcome, report) =
                ingest_hardware_tap_step(&mut screen, &mut audio, &mut media, 1_000 + i * 33);
            tap_report = report;
            assert!(outcome.sync_event.abs_drift_ms <= 250);
            captured_utterances.extend(outcome.completed_utterances);
        }
        assert_eq!(tap_report.status, HardwareTapStatus::Ready);
        assert_eq!(state.media.lock().unwrap().video_ring.overflow_count(), 1);

        // Feed silence hangover frames to trigger deterministic SpeechEnded
        let hangover_steps = (VAD_SILENCE_HANGOVER_MS / 20) + 2;
        for step in 0..hangover_steps {
            let now_ms = 1_200 + step * 20;
            let mut media = state.media.lock().unwrap();
            let outcome =
                crate::pipeline::ingest_media_step(&mut media, None, &[0i16; 320], now_ms);
            captured_utterances.extend(outcome.completed_utterances);
        }

        assert_eq!(captured_utterances.len(), 1);

        let outcome = run_vad_inference_cycle(
            &state.fsm,
            &state.media,
            &state.ai_router,
            &state.clock,
            &state.session_id,
            &state.next_trace_id(),
            &captured_utterances[0],
        )
        .await
        .unwrap();

        match outcome {
            VadInferenceOutcome::SuggestionReady {
                suggestion,
                state: final_state,
                latency_ms,
            } => {
                assert_eq!(
                    final_state,
                    FsmState::Presenting(PresentationSubMode::Manual)
                );
                assert!(suggestion.proposed_action.is_none());
                assert!(
                    latency_ms < 2_500,
                    "Local capture-to-present latency {latency_ms} ms exceeded 2500 ms budget"
                );
                assert!(
                    latency_ms < 1_800,
                    "VAD end-of-speech latency {latency_ms} ms exceeded 1800 ms budget"
                );
            }
            other => panic!("Expected SuggestionReady, got {other:?}"),
        }
    }

    #[tokio::test]
    #[ignore = "Requires physical HDMI EDID splitter + USB 3.0 UVC/UAC hardware"]
    async fn physical_hardware_tap_end_to_end_latency_benchmark() {
        let state = AppState::new("hw-bench-b").unwrap();
        let tap = state.hardware_tap_status().unwrap();
        assert_eq!(tap.status, HardwareTapStatus::NoSignal);
    }
}
