//! Ephemeral media pipeline: 4-frame video ring, 10s 16 kHz audio FIFO,
//! deterministic VAD trigger, `±250 ms` A/V aligner, and async AI inference bridge.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use ai_router::AiRouter;
use core_domain::buffers::{
    drain_fifo_into_vad, AudioFifoBuffer, VadDetector, VadEvent, VideoFrame, VideoRingBuffer,
};
use core_domain::clock::{AvAligner, AvSyncStatus, MonotonicClock};
use core_domain::fsm::{FsmEvent, FsmState, SessionFsm};
use core_domain::ports::{AssistantSuggestion, InferenceRequest};
use core_domain::router::{Modality, Persona, PromptRouter};
use core_domain::DomainError;
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;

/// Default VAD frame step in samples (`20 ms` at `16 kHz` = `320` samples).
pub const VAD_FRAME_SAMPLES: usize = 320;

/// Monotonic clock backed by [`std::time::Instant`].
#[derive(Debug)]
pub struct StdMonotonicClock {
    origin: Instant,
}

impl Default for StdMonotonicClock {
    fn default() -> Self {
        Self::new()
    }
}

impl StdMonotonicClock {
    #[must_use]
    pub fn new() -> Self {
        Self {
            origin: Instant::now(),
        }
    }
}

impl MonotonicClock for StdMonotonicClock {
    fn now_ms(&self) -> u64 {
        self.origin.elapsed().as_millis().min(u128::from(u64::MAX)) as u64
    }
}

/// Ephemeral RAM-only media buffers, VAD state machine, and A/V aligner.
#[derive(Debug, Default)]
pub struct MediaPipelineState {
    pub video_ring: VideoRingBuffer,
    pub audio_fifo: AudioFifoBuffer,
    pub vad: VadDetector,
    pub av_aligner: AvAligner,
}

impl MediaPipelineState {
    /// Purges all volatile video frames, audio samples, VAD pre-buffers, and A/V timestamps.
    pub fn purge_ephemeral(&mut self) {
        self.video_ring.clear();
        self.audio_fifo.clear();
        self.vad.reset();
        self.av_aligner.reset();
    }
}

/// Telemetry payload emitted on `media://av-sync-status`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AvSyncStatusEvent {
    pub status: String,
    pub drift_ms: i64,
    pub abs_drift_ms: u64,
    pub gap_marker_detected: bool,
    pub video_ring_len: usize,
    pub audio_fifo_len: usize,
    pub video_overflows: u64,
    pub audio_overflows: u64,
}

/// Result of ingesting one capture tick into [`MediaPipelineState`].
#[derive(Debug)]
pub struct MediaIngestOutcome {
    pub sync_event: AvSyncStatusEvent,
    pub completed_utterances: Vec<Vec<i16>>,
}

/// Ingests an optional video frame and PCM audio samples into the ephemeral buffers,
/// updates `AvAligner`, and runs deterministic VAD (resetting cleanly on `AudioGapMarker`).
pub fn ingest_media_step(
    media: &mut MediaPipelineState,
    frame: Option<VideoFrame>,
    pcm_samples: &[i16],
    now_ms: u64,
) -> MediaIngestOutcome {
    if let Some(video_frame) = frame {
        media.av_aligner.record_video(video_frame.timestamp_ms);
        let _ = media.video_ring.push(video_frame);
    }

    if !pcm_samples.is_empty() {
        media.av_aligner.record_audio(now_ms);
        let _ = media.audio_fifo.push_samples(now_ms, pcm_samples);
    }

    let vad_events = drain_fifo_into_vad(
        &mut media.audio_fifo,
        &mut media.vad,
        now_ms,
        VAD_FRAME_SAMPLES,
    );

    let mut gap_marker_detected = false;
    let mut completed_utterances = Vec::new();
    for ev in vad_events {
        match ev {
            VadEvent::ResetByGap { .. } => {
                gap_marker_detected = true;
            }
            VadEvent::SpeechEnded { pcm_samples, .. } => {
                completed_utterances.push(pcm_samples);
            }
            VadEvent::SpeechStarted { .. } | VadEvent::None => {}
        }
    }

    let (status_str, drift_ms, abs_drift_ms) = match media.av_aligner.status() {
        AvSyncStatus::Empty => ("empty", 0, 0),
        AvSyncStatus::InSync {
            drift_ms,
            abs_drift_ms,
        } => ("in_sync", drift_ms, abs_drift_ms),
        AvSyncStatus::OutOfSync {
            drift_ms,
            abs_drift_ms,
        } => ("out_of_sync", drift_ms, abs_drift_ms),
    };

    let sync_event = AvSyncStatusEvent {
        status: status_str.to_string(),
        drift_ms,
        abs_drift_ms,
        gap_marker_detected,
        video_ring_len: media.video_ring.len(),
        audio_fifo_len: media.audio_fifo.len(),
        video_overflows: media.video_ring.overflow_count(),
        audio_overflows: media.audio_fifo.overflow_count(),
    };

    MediaIngestOutcome {
        sync_event,
        completed_utterances,
    }
}

/// Outcome of a VAD-triggered capture-to-inference cycle.
#[derive(Debug)]
pub enum VadInferenceOutcome {
    /// Skipped because capture consent was not granted or FSM is already busy (`Capturing`/`Inferring`).
    Skipped(&'static str),
    /// Inference succeeded and FSM transitioned to `Presenting.Manual`.
    SuggestionReady {
        suggestion: AssistantSuggestion,
        state: FsmState,
        latency_ms: u64,
    },
    /// Inference or schema validation failed; FSM reverted fail-closed to `Presenting.Manual`.
    FailedClosed { state: FsmState, reason: String },
}

/// Encodes `16 kHz` mono `i16` PCM samples as little-endian bytes for `AiRouter::transcribe_audio`.
#[must_use]
pub fn pcm_i16_to_le_bytes(samples: &[i16]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(samples.len() * 2);
    for &s in samples {
        bytes.extend_from_slice(&s.to_le_bytes());
    }
    bytes
}

/// Shared host dependencies for a turn-scoped VAD inference cycle.
pub struct VadInferenceContext<'a> {
    pub fsm_lock: &'a Mutex<SessionFsm>,
    pub media_lock: &'a Mutex<MediaPipelineState>,
    pub ai_router: &'a Arc<RwLock<AiRouter>>,
    pub clock: &'a StdMonotonicClock,
    pub turn_counter: &'a AtomicU64,
    pub session_id: &'a str,
    pub capture_generation: Option<&'a AtomicU64>,
    pub expected_capture_generation: Option<u64>,
    pub capture_pause_state: Option<&'a AtomicU64>,
}

fn is_capture_valid_for_vad(ctx: &VadInferenceContext<'_>) -> bool {
    if let Some(pause_state) = ctx.capture_pause_state {
        if (pause_state.load(Ordering::Acquire) & 1) != 0 {
            return false;
        }
    }
    if let (Some(gen_counter), Some(expected)) =
        (ctx.capture_generation, ctx.expected_capture_generation)
    {
        if gen_counter.load(Ordering::SeqCst) != expected {
            return false;
        }
    }
    true
}

/// Executes a gated VAD-to-FSM-to-AI inference cycle without holding `SessionFsm` locks across `.await`.
pub async fn run_vad_inference_cycle(
    fsm_lock: &Mutex<SessionFsm>,
    media_lock: &Mutex<MediaPipelineState>,
    ai_router: &Arc<RwLock<AiRouter>>,
    clock: &StdMonotonicClock,
    session_id: &str,
    trace_id: &str,
    pcm_samples: &[i16],
) -> Result<VadInferenceOutcome, DomainError> {
    let local_turn = AtomicU64::new(0);
    run_vad_inference_cycle_with_turn(
        VadInferenceContext {
            fsm_lock,
            media_lock,
            ai_router,
            clock,
            turn_counter: &local_turn,
            session_id,
            capture_generation: None,
            expected_capture_generation: None,
            capture_pause_state: None,
        },
        trace_id,
        pcm_samples,
    )
    .await
}

/// Executes a turn-scoped VAD-to-FSM-to-AI inference cycle, tying completion to `turn_counter`
/// and preserving cancellation across STT and chat completion.
pub async fn run_vad_inference_cycle_with_turn(
    ctx: VadInferenceContext<'_>,
    trace_id: &str,
    pcm_samples: &[i16],
) -> Result<VadInferenceOutcome, DomainError> {
    if pcm_samples.is_empty() {
        return Ok(VadInferenceOutcome::Skipped("empty_pcm"));
    }

    let start_ms = ctx.clock.now_ms();

    // Phase 1: Synchronous FSM gate + transition (lock released before any `.await`).
    let (ai_mode, turn_id) = {
        let mut fsm = ctx
            .fsm_lock
            .lock()
            .map_err(|_| DomainError::PortError("SessionFsm lock poisoned".to_string()))?;

        if !fsm.capture_consent_granted() {
            return Ok(VadInferenceOutcome::Skipped("consent_required"));
        }

        if !is_capture_valid_for_vad(&ctx) {
            return Ok(VadInferenceOutcome::Skipped("capture_invalidated"));
        }

        match fsm.state() {
            FsmState::Capturing | FsmState::Inferring | FsmState::ContainmentAborting { .. } => {
                return Ok(VadInferenceOutcome::Skipped("fsm_busy_coalesced"));
            }
            FsmState::Idle | FsmState::Presenting(_) => {}
        }

        fsm.apply(FsmEvent::TriggerCapture, None)?;
        fsm.apply(FsmEvent::CaptureCompleted, None)?;
        let turn_id = ctx.turn_counter.fetch_add(1, Ordering::SeqCst) + 1;

        (fsm.ai_mode(), turn_id)
    };

    // Phase 2: Async STT + LLM inference (zero FSM lock held; single cancellation lifetime).
    let pcm_bytes = pcm_i16_to_le_bytes(pcm_samples);
    let idempotency_key = format!("{}:{trace_id}", ctx.session_id);

    let inference_res: Result<AssistantSuggestion, DomainError> = {
        let router = ctx.ai_router.read().await;
        let cancel = router.begin_turn_cancellation();
        if ctx.turn_counter.load(Ordering::SeqCst) != turn_id || !is_capture_valid_for_vad(&ctx) {
            Err(DomainError::PortError(
                "VAD turn superseded before STT".to_string(),
            ))
        } else {
            match router
                .transcribe_audio_cancellable(
                    ai_mode,
                    &pcm_bytes,
                    None,
                    &idempotency_key,
                    trace_id,
                    cancel.clone(),
                )
                .await
            {
                Ok(stt) => {
                    if ctx.turn_counter.load(Ordering::SeqCst) != turn_id
                        || cancel.is_cancelled()
                        || !is_capture_valid_for_vad(&ctx)
                    {
                        Err(DomainError::PortError(
                            "VAD turn cancelled before chat".to_string(),
                        ))
                    } else {
                        let prompt_router = PromptRouter::new(Persona::DecisionSupport, 4);
                        let ocr_context: Option<String> = None;
                        let has_screen_context = ocr_context.is_some();
                        let route = prompt_router
                            .build_route(has_screen_context, true, ai_mode)
                            .unwrap_or(core_domain::router::PromptRouteConfig {
                                modality: Modality::AudioOnly,
                                persona: Persona::DecisionSupport,
                                ai_mode,
                                max_talking_points: 4,
                            });
                        let req = InferenceRequest {
                            session_id: ctx.session_id.to_string(),
                            trace_id: trace_id.to_string(),
                            route,
                            transcript_segment: Some(stt.text),
                            ocr_context,
                        };
                        router.infer_async_cancellable(&req, cancel).await
                    }
                }
                Err(err) => Err(err),
            }
        }
    };

    // Phase 3: Re-acquire FSM lock synchronously to apply outcome only if turn is still active.
    let mut fsm = ctx
        .fsm_lock
        .lock()
        .map_err(|_| DomainError::PortError("SessionFsm lock poisoned".to_string()))?;

    if ctx.turn_counter.load(Ordering::SeqCst) != turn_id {
        tracing::info!(
            session_id = %ctx.session_id,
            trace_id = %trace_id,
            turn_id = turn_id,
            "ignoring superseded Target A VAD inference result"
        );
        return Ok(VadInferenceOutcome::Skipped("superseded_turn"));
    }

    match inference_res {
        Ok(suggestion) => {
            let state = fsm.apply(
                FsmEvent::InferenceCompleted {
                    suggestion: suggestion.clone(),
                },
                None,
            )?;
            let latency_ms = ctx.clock.now_ms().saturating_sub(start_ms);
            tracing::info!(
                session_id = %ctx.session_id,
                trace_id = %trace_id,
                mode = ?ai_mode,
                trigger = "vad",
                bulaba_capture_to_present_ms = latency_ms,
                "VAD inference pipeline completed"
            );
            Ok(VadInferenceOutcome::SuggestionReady {
                suggestion,
                state,
                latency_ms,
            })
        }
        Err(err) => {
            let _ = fsm.apply(FsmEvent::InferenceFailedSchema, None);
            let final_state = fsm.apply(
                FsmEvent::ContainmentCompleted {
                    revert_to_idle: false,
                },
                None,
            )?;
            if let Ok(mut media) = ctx.media_lock.lock() {
                media.purge_ephemeral();
            }
            tracing::warn!(
                session_id = %ctx.session_id,
                trace_id = %trace_id,
                error = %err,
                state = final_state.label(),
                "VAD inference failed closed to Presenting.Manual"
            );
            Ok(VadInferenceOutcome::FailedClosed {
                state: final_state,
                reason: err.to_string(),
            })
        }
    }
}
