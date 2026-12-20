//! Ephemeral hardware-tap media pipeline for Build Target B:
//! 4-frame drop-oldest video ring, 10s 16 kHz audio FIFO, deterministic VAD trigger,
//! `±250 ms` A/V aligner, EDID/HDCP status tracking, and async AI inference bridge.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use adapters_hardware_tap::{
    compute_tap_status, HardwareTapAudioAdapter, HardwareTapReport, HardwareTapScreenAdapter,
    HardwareTapStatus, UacAudioBackend, UvcFrameBackend,
};
use ai_router::AiRouter;
use core_domain::buffers::{
    drain_fifo_into_vad, AudioFifoBuffer, VadDetector, VadEvent, VideoFrame, VideoRingBuffer,
};
use core_domain::clock::{AvAligner, AvSyncStatus, MonotonicClock};
use core_domain::fsm::{FsmEvent, FsmState, SessionFsm};
use core_domain::ports::{AssistantSuggestion, AudioPort, InferenceRequest, ScreenPort};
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

/// A completed speech utterance emitted by VAD with its end-of-speech timestamp.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletedUtterance {
    pub timestamp_ms: u64,
    pub pcm_samples: Vec<i16>,
}

/// Result of ingesting one capture tick into [`MediaPipelineState`].
#[derive(Debug)]
pub struct MediaIngestOutcome {
    pub sync_event: AvSyncStatusEvent,
    pub completed_utterances: Vec<CompletedUtterance>,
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
            VadEvent::SpeechEnded {
                timestamp_ms,
                pcm_samples,
            } => {
                completed_utterances.push(CompletedUtterance {
                    timestamp_ms,
                    pcm_samples,
                });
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

    tracing::debug!(
        bulaba_av_sync_drift_ms = drift_ms,
        status = %sync_event.status,
        gap_marker_detected = gap_marker_detected,
        "A/V sync status updated"
    );

    MediaIngestOutcome {
        sync_event,
        completed_utterances,
    }
}

/// Polls the UVC/UAC hardware tap adapters non-blockingly, updates [`HardwareTapReport`],
/// and ingests any available frame/audio into [`MediaPipelineState`].
pub fn ingest_hardware_tap_step<U: UvcFrameBackend, A: UacAudioBackend>(
    screen: &mut HardwareTapScreenAdapter<U>,
    audio: &mut HardwareTapAudioAdapter<A>,
    media: &mut MediaPipelineState,
    now_ms: u64,
) -> (MediaIngestOutcome, HardwareTapReport) {
    let frame = screen.capture_frame(now_ms).ok();
    let (pcm, audio_read_ok) = match audio.read_pcm_samples(now_ms) {
        Ok(samples) => (samples, true),
        Err(_) => (Vec::new(), false),
    };

    let outcome = ingest_media_step(media, frame, &pcm, now_ms);
    let uvc_present = screen.device_present();
    let uac_present = audio_read_ok && audio.device_present();
    let video_status = screen.status();
    let status = compute_tap_status(video_status, uac_present);

    let report = HardwareTapReport {
        status,
        edid_splitter_locked: status == HardwareTapStatus::Ready
            || status == HardwareTapStatus::AudioMissing,
        uvc_device_present: uvc_present,
        uac_device_present: uac_present,
        consecutive_degraded_frames: screen.consecutive_degraded_frames(),
        last_updated_ms: now_ms,
    };

    (outcome, report)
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

/// Shared host dependencies for a turn-scoped Target B VAD inference cycle.
pub struct VadInferenceContext<'a> {
    pub fsm_lock: &'a Mutex<SessionFsm>,
    pub media_lock: &'a Mutex<MediaPipelineState>,
    pub ai_router: &'a Arc<RwLock<AiRouter>>,
    pub clock: &'a StdMonotonicClock,
    pub turn_counter: &'a AtomicU64,
    pub session_id: &'a str,
}

/// Executes a gated VAD-to-FSM-to-AI inference cycle without holding `SessionFsm` locks across `.await`.
pub async fn run_vad_inference_cycle(
    ctx: VadInferenceContext<'_>,
    trace_id: &str,
    utterance: &CompletedUtterance,
) -> Result<VadInferenceOutcome, DomainError> {
    if utterance.pcm_samples.is_empty() {
        return Ok(VadInferenceOutcome::Skipped("empty_pcm"));
    }

    // Phase 1: Synchronous FSM gate + transition (lock released before any `.await`).
    let (ai_mode, turn_id) = {
        let mut fsm = ctx
            .fsm_lock
            .lock()
            .map_err(|_| DomainError::PortError("SessionFsm lock poisoned".to_string()))?;

        if !fsm.capture_consent_granted() {
            return Ok(VadInferenceOutcome::Skipped("consent_required"));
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
    let pcm_bytes = pcm_i16_to_le_bytes(&utterance.pcm_samples);
    let idempotency_key = format!("{}:{trace_id}", ctx.session_id);

    let inference_res: Result<AssistantSuggestion, DomainError> = {
        let router = ctx.ai_router.read().await;
        let cancel = router.begin_turn_cancellation();
        if ctx.turn_counter.load(Ordering::SeqCst) != turn_id {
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
                    if ctx.turn_counter.load(Ordering::SeqCst) != turn_id || cancel.is_cancelled() {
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

    // Phase 3: Re-acquire FSM lock synchronously to apply outcome.
    let mut fsm = ctx
        .fsm_lock
        .lock()
        .map_err(|_| DomainError::PortError("SessionFsm lock poisoned".to_string()))?;

    if ctx.turn_counter.load(Ordering::SeqCst) != turn_id {
        tracing::info!(
            session_id = %ctx.session_id,
            trace_id = %trace_id,
            turn_id = turn_id,
            "discarding superseded VAD inference result"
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
            let latency_ms = ctx.clock.now_ms().saturating_sub(utterance.timestamp_ms);
            tracing::info!(
                session_id = %ctx.session_id,
                trace_id = %trace_id,
                mode = ?ai_mode,
                trigger = "vad",
                bulaba_capture_to_present_ms = latency_ms,
                "Hardware tap VAD inference pipeline completed"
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
                "Hardware tap VAD inference failed closed to Presenting.Manual"
            );
            Ok(VadInferenceOutcome::FailedClosed {
                state: final_state,
                reason: err.to_string(),
            })
        }
    }
}
