//! Deterministic Voice Activity Detection (VAD) over pre-buffered 16 kHz mono `i16` PCM.
//!
//! Pure Rust, OS-agnostic, and resets cleanly whenever an [`AudioGapMarker`] is observed.

use crate::buffers::{AudioFifoBuffer, AudioGapMarker, AUDIO_FIFO_CAPACITY_SAMPLES};

/// Configuration thresholds for [`VadDetector`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct VadConfig {
    /// Minimum normalized RMS energy (`0.0..=1.0`) required to classify a frame as speech.
    pub energy_threshold: f64,
    /// Minimum zero-crossing rate (`0.0..=1.0`) for voiced/unvoiced speech.
    pub min_zcr: f64,
    /// Maximum zero-crossing rate (`0.0..=1.0`) to reject broadband static/hiss.
    pub max_zcr: f64,
    /// Consecutive speech frames required to transition from `Silence` to `Speech`.
    pub min_speech_frames: usize,
    /// Consecutive silent frames required to end an active utterance.
    pub hangover_silence_frames: usize,
    /// Maximum PCM samples retained per utterance before forced segment flush.
    pub max_utterance_samples: usize,
}

impl Default for VadConfig {
    fn default() -> Self {
        Self {
            energy_threshold: 0.015,
            min_zcr: 0.005,
            max_zcr: 0.45,
            min_speech_frames: 2,
            hangover_silence_frames: 8,
            max_utterance_samples: AUDIO_FIFO_CAPACITY_SAMPLES,
        }
    }
}

/// Current state of the deterministic VAD state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum VadState {
    #[default]
    Silence,
    Speech,
}

/// Events emitted by [`VadDetector`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VadEvent {
    /// No state transition occurred on this frame.
    None,
    /// Speech onset detected.
    SpeechStarted { timestamp_ms: u64 },
    /// End-of-speech detected; carries the pre-buffered 16 kHz mono `i16` PCM segment.
    SpeechEnded {
        timestamp_ms: u64,
        pcm_samples: Vec<i16>,
    },
    /// VAD state and pre-buffer were cleanly reset due to an [`AudioGapMarker`].
    ResetByGap { marker: AudioGapMarker },
}

/// Deterministic energy + zero-crossing-rate VAD state machine.
#[derive(Debug, Clone)]
pub struct VadDetector {
    config: VadConfig,
    state: VadState,
    consecutive_speech_frames: usize,
    consecutive_silence_frames: usize,
    utterance_samples: Vec<i16>,
    pre_roll_samples: Vec<i16>,
}

impl Default for VadDetector {
    fn default() -> Self {
        Self::new(VadConfig::default())
    }
}

impl VadDetector {
    /// Creates a new [`VadDetector`] with the given configuration.
    #[must_use]
    pub fn new(config: VadConfig) -> Self {
        Self {
            config,
            state: VadState::Silence,
            consecutive_speech_frames: 0,
            consecutive_silence_frames: 0,
            utterance_samples: Vec::new(),
            pre_roll_samples: Vec::new(),
        }
    }

    /// Returns the current [`VadState`].
    #[must_use]
    pub const fn state(&self) -> VadState {
        self.state
    }

    /// Returns the number of samples currently buffered in the active utterance.
    #[must_use]
    pub fn buffered_samples_len(&self) -> usize {
        self.utterance_samples.len()
    }

    /// Resets the VAD state machine and purges all buffered utterance samples.
    pub fn reset(&mut self) {
        self.state = VadState::Silence;
        self.consecutive_speech_frames = 0;
        self.consecutive_silence_frames = 0;
        self.utterance_samples.clear();
        self.pre_roll_samples.clear();
    }

    /// Extracts any currently buffered active-speech or pre-roll PCM samples and resets VAD.
    pub fn take_active_utterance(&mut self) -> Vec<i16> {
        let pcm = if !self.utterance_samples.is_empty() {
            std::mem::take(&mut self.utterance_samples)
        } else if !self.pre_roll_samples.is_empty() {
            std::mem::take(&mut self.pre_roll_samples)
        } else {
            Vec::new()
        };
        self.reset();
        pcm
    }

    /// Resets VAD cleanly when an [`AudioGapMarker`] is observed from [`AudioFifoBuffer`].
    pub fn handle_gap_marker(&mut self, marker: AudioGapMarker) -> VadEvent {
        self.reset();
        VadEvent::ResetByGap { marker }
    }

    /// Processes a single frame of 16 kHz mono `i16` PCM samples.
    pub fn process_frame(&mut self, timestamp_ms: u64, samples: &[i16]) -> VadEvent {
        if samples.is_empty() {
            return VadEvent::None;
        }

        let is_speech = self.classify_frame(samples);
        let cap = self.config.max_utterance_samples.max(1);

        match self.state {
            VadState::Silence => {
                if is_speech {
                    self.consecutive_speech_frames += 1;
                    let pre_roll_avail = cap.saturating_sub(self.pre_roll_samples.len());
                    let pre_roll_copy = pre_roll_avail.min(samples.len());
                    if pre_roll_copy > 0 {
                        self.pre_roll_samples
                            .extend_from_slice(&samples[..pre_roll_copy]);
                    }
                    if self.consecutive_speech_frames >= self.config.min_speech_frames.max(1) {
                        self.state = VadState::Speech;
                        self.consecutive_silence_frames = 0;
                        self.utterance_samples.clear();
                        self.utterance_samples.append(&mut self.pre_roll_samples);
                        if self.utterance_samples.len() >= cap {
                            let pcm_samples = std::mem::take(&mut self.utterance_samples);
                            self.continue_next_segment(&samples[pre_roll_copy..]);
                            return VadEvent::SpeechEnded {
                                timestamp_ms,
                                pcm_samples,
                            };
                        }
                        return VadEvent::SpeechStarted { timestamp_ms };
                    }
                } else {
                    self.consecutive_speech_frames = 0;
                    self.pre_roll_samples.clear();
                }
                VadEvent::None
            }
            VadState::Speech => {
                let copied = self.append_bounded(samples);
                if is_speech {
                    self.consecutive_silence_frames = 0;
                } else {
                    self.consecutive_silence_frames += 1;
                }

                let max_reached = self.utterance_samples.len() >= cap;
                let hangover_reached =
                    self.consecutive_silence_frames >= self.config.hangover_silence_frames.max(1);

                if hangover_reached {
                    let pcm_samples = std::mem::take(&mut self.utterance_samples);
                    self.reset();
                    return VadEvent::SpeechEnded {
                        timestamp_ms,
                        pcm_samples,
                    };
                }

                if max_reached {
                    let pcm_samples = std::mem::take(&mut self.utterance_samples);
                    self.continue_next_segment(&samples[copied..]);
                    return VadEvent::SpeechEnded {
                        timestamp_ms,
                        pcm_samples,
                    };
                }

                VadEvent::None
            }
        }
    }

    fn continue_next_segment(&mut self, remainder: &[i16]) {
        self.state = VadState::Speech;
        self.consecutive_speech_frames = self.config.min_speech_frames.max(1);
        self.pre_roll_samples.clear();
        self.utterance_samples.clear();
        let _ = self.append_bounded(remainder);
    }

    fn append_bounded(&mut self, samples: &[i16]) -> usize {
        let cap = self.config.max_utterance_samples.max(1);
        let available = cap.saturating_sub(self.utterance_samples.len());
        let to_copy = available.min(samples.len());
        if to_copy > 0 {
            self.utterance_samples
                .extend_from_slice(&samples[..to_copy]);
        }
        to_copy
    }

    fn classify_frame(&self, samples: &[i16]) -> bool {
        let rms = normalized_rms(samples);
        if rms < self.config.energy_threshold {
            return false;
        }
        let zcr = zero_crossing_rate(samples);
        zcr >= self.config.min_zcr && zcr <= self.config.max_zcr
    }
}

/// Drains any pending [`AudioGapMarker`]s (resetting VAD) and processes complete `frame_size`
/// chunks from `fifo` through `vad`.
pub fn drain_fifo_into_vad(
    fifo: &mut AudioFifoBuffer,
    vad: &mut VadDetector,
    timestamp_ms: u64,
    frame_size: usize,
) -> Vec<VadEvent> {
    let mut events = Vec::new();
    while let Some(marker) = fifo.pop_gap_marker() {
        events.push(vad.handle_gap_marker(marker));
    }

    let step = frame_size.max(1);
    while fifo.len() >= step {
        let frame = fifo.drain_samples(step);
        let event = vad.process_frame(timestamp_ms, &frame);
        if !matches!(event, VadEvent::None) {
            events.push(event);
        }
    }
    events
}

fn normalized_rms(samples: &[i16]) -> f64 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples
        .iter()
        .map(|&s| {
            let norm = f64::from(s) / 32_768.0;
            norm * norm
        })
        .sum();
    (sum_sq / (samples.len() as f64)).sqrt()
}

fn zero_crossing_rate(samples: &[i16]) -> f64 {
    if samples.len() < 2 {
        return 0.0;
    }
    let mut crossings = 0usize;
    for pair in samples.windows(2) {
        let a = pair[0];
        let b = pair[1];
        if (a >= 0 && b < 0) || (a < 0 && b >= 0) {
            crossings += 1;
        }
    }
    (crossings as f64) / ((samples.len() - 1) as f64)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_speech_frame(len: usize, amplitude: i16) -> Vec<i16> {
        // ~500 Hz square-ish wave at 16 kHz -> period 32 samples -> ZCR = 2/32 = 0.0625
        (0..len)
            .map(|i| {
                if (i / 16) % 2 == 0 {
                    amplitude
                } else {
                    -amplitude
                }
            })
            .collect()
    }

    #[test]
    fn vad_detects_speech_onset_and_hangover_end() {
        let mut vad = VadDetector::new(VadConfig {
            min_speech_frames: 2,
            hangover_silence_frames: 3,
            ..VadConfig::default()
        });

        let silence = vec![0i16; 320];
        let speech = synthetic_speech_frame(320, 4_000);

        assert_eq!(vad.process_frame(10, &silence), VadEvent::None);
        assert_eq!(vad.process_frame(30, &speech), VadEvent::None);
        assert_eq!(
            vad.process_frame(50, &speech),
            VadEvent::SpeechStarted { timestamp_ms: 50 }
        );
        assert_eq!(vad.state(), VadState::Speech);

        assert_eq!(vad.process_frame(70, &silence), VadEvent::None);
        assert_eq!(vad.process_frame(90, &silence), VadEvent::None);
        match vad.process_frame(110, &silence) {
            VadEvent::SpeechEnded {
                timestamp_ms,
                pcm_samples,
            } => {
                assert_eq!(timestamp_ms, 110);
                // 2 speech frames + 3 silence hangover frames = 5 * 320 samples
                assert_eq!(pcm_samples.len(), 5 * 320);
            }
            other => panic!("expected SpeechEnded, got {other:?}"),
        }
        assert_eq!(vad.state(), VadState::Silence);
    }

    #[test]
    fn vad_resets_cleanly_on_audio_gap_marker() {
        let mut fifo = AudioFifoBuffer::new(320);
        let mut vad = VadDetector::new(VadConfig {
            min_speech_frames: 1,
            hangover_silence_frames: 4,
            ..VadConfig::default()
        });

        let speech = synthetic_speech_frame(320, 4_000);
        assert_eq!(
            vad.process_frame(10, &speech),
            VadEvent::SpeechStarted { timestamp_ms: 10 }
        );
        assert_eq!(vad.state(), VadState::Speech);
        assert_eq!(vad.buffered_samples_len(), 320);

        // Overflow the 320-sample FIFO so an AudioGapMarker is emitted.
        let _ = fifo.push_samples(20, &vec![100i16; 400]);
        let events = drain_fifo_into_vad(&mut fifo, &mut vad, 25, 320);
        assert!(matches!(
            events.first(),
            Some(VadEvent::ResetByGap {
                marker: AudioGapMarker {
                    timestamp_ms: 20,
                    dropped_samples: 80,
                }
            })
        ));
        assert_eq!(vad.state(), VadState::Silence);
        assert_eq!(vad.buffered_samples_len(), 0);
    }

    #[test]
    fn vad_enforces_max_utterance_during_onset_and_continues_active_segment() {
        let mut vad = VadDetector::new(VadConfig {
            min_speech_frames: 2,
            hangover_silence_frames: 2,
            max_utterance_samples: 500,
            ..VadConfig::default()
        });

        let speech = synthetic_speech_frame(320, 4_000);
        let silence = vec![0i16; 320];

        assert_eq!(vad.process_frame(10, &speech), VadEvent::None);
        match vad.process_frame(30, &speech) {
            VadEvent::SpeechEnded {
                timestamp_ms,
                pcm_samples,
            } => {
                assert_eq!(timestamp_ms, 30);
                assert_eq!(pcm_samples.len(), 500);
            }
            other => panic!("expected SpeechEnded at onset cap, got {other:?}"),
        }
        assert_eq!(vad.state(), VadState::Speech);
        assert_eq!(vad.buffered_samples_len(), 140);

        assert_eq!(vad.process_frame(50, &silence), VadEvent::None);
        match vad.process_frame(70, &silence) {
            VadEvent::SpeechEnded { pcm_samples, .. } => {
                assert_eq!(pcm_samples.len(), 500);
            }
            other => panic!("expected SpeechEnded for continuation segment, got {other:?}"),
        }
    }
}
