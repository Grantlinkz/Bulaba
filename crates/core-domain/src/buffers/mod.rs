//! Non-blocking bounded media buffers kept strictly in volatile RAM.

pub mod vad;

use std::collections::VecDeque;

pub use vad::{drain_fifo_into_vad, VadConfig, VadDetector, VadEvent, VadState};

/// Fixed capacity of the drop-oldest video ring buffer.
pub const VIDEO_RING_CAPACITY: usize = 4;

/// Audio sample rate (16 kHz mono PCM).
pub const AUDIO_SAMPLE_RATE_HZ: u32 = 16_000;

/// Audio FIFO duration in seconds.
pub const AUDIO_FIFO_SECONDS: usize = 10;

/// Fixed capacity of the 10-second 16 kHz audio FIFO in samples.
pub const AUDIO_FIFO_CAPACITY_SAMPLES: usize = AUDIO_SAMPLE_RATE_HZ as usize * AUDIO_FIFO_SECONDS;

/// Ephemeral video frame stored in volatile RAM.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VideoFrame {
    pub sequence_id: u64,
    pub timestamp_ms: u64,
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

/// 4-frame non-blocking drop-oldest video ring buffer.
#[derive(Debug, Clone)]
pub struct VideoRingBuffer {
    capacity: usize,
    frames: VecDeque<VideoFrame>,
    overflow_count: u64,
}

impl Default for VideoRingBuffer {
    fn default() -> Self {
        Self::new(VIDEO_RING_CAPACITY)
    }
}

impl VideoRingBuffer {
    /// Creates a new video ring buffer with the given capacity (at least 1).
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            capacity: cap,
            frames: VecDeque::with_capacity(cap),
            overflow_count: 0,
        }
    }

    /// Pushes a frame without blocking. Returns `true` if the oldest frame was evicted.
    pub fn push(&mut self, frame: VideoFrame) -> bool {
        let mut evicted = false;
        if self.frames.len() >= self.capacity {
            self.frames.pop_front();
            self.overflow_count += 1;
            evicted = true;
        }
        self.frames.push_back(frame);
        evicted
    }

    /// Pops the oldest buffered frame.
    pub fn pop_oldest(&mut self) -> Option<VideoFrame> {
        self.frames.pop_front()
    }

    /// Returns a reference to the most recent frame.
    #[must_use]
    pub fn latest(&self) -> Option<&VideoFrame> {
        self.frames.back()
    }

    /// Returns the number of currently buffered frames.
    #[must_use]
    pub fn len(&self) -> usize {
        self.frames.len()
    }

    /// Returns `true` when no frames are buffered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    /// Returns the total number of evicted frames (`bulaba_buffer_overflow_total{buffer="video_ring"}`).
    #[must_use]
    pub const fn overflow_count(&self) -> u64 {
        self.overflow_count
    }

    /// Purges all buffered frames from volatile memory.
    pub fn clear(&mut self) {
        self.frames.clear();
    }
}

/// Maximum number of retained [`AudioGapMarker`] entries before coalescing.
pub const MAX_PENDING_GAP_MARKERS: usize = 64;

/// Emitted when the 10-second audio FIFO overflows so VAD resets cleanly.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioGapMarker {
    pub timestamp_ms: u64,
    pub dropped_samples: usize,
}

/// Result of pushing PCM samples into [`AudioFifoBuffer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioPushOutcome {
    pub samples_written: usize,
    pub gap_marker: Option<AudioGapMarker>,
}

/// 10-second 16 kHz mono PCM FIFO buffer with `AudioGapMarker` overflow signaling.
#[derive(Debug, Clone)]
pub struct AudioFifoBuffer {
    capacity: usize,
    samples: VecDeque<i16>,
    gap_markers: VecDeque<AudioGapMarker>,
    overflow_count: u64,
}

impl Default for AudioFifoBuffer {
    fn default() -> Self {
        Self::new(AUDIO_FIFO_CAPACITY_SAMPLES)
    }
}

impl AudioFifoBuffer {
    /// Creates a new audio FIFO with the given sample capacity (at least 1).
    #[must_use]
    pub fn new(capacity: usize) -> Self {
        let cap = capacity.max(1);
        Self {
            capacity: cap,
            samples: VecDeque::with_capacity(cap),
            gap_markers: VecDeque::new(),
            overflow_count: 0,
        }
    }

    /// Appends 16 kHz PCM samples without blocking.
    ///
    /// On overflow, drops the oldest samples, increments `overflow_count`,
    /// and emits an [`AudioGapMarker`] for clean VAD reset.
    pub fn push_samples(&mut self, timestamp_ms: u64, incoming: &[i16]) -> AudioPushOutcome {
        if incoming.is_empty() {
            return AudioPushOutcome {
                samples_written: 0,
                gap_marker: None,
            };
        }

        let mut dropped_samples = 0usize;

        if incoming.len() >= self.capacity {
            let existing = self.samples.len();
            let incoming_dropped = incoming.len() - self.capacity;
            dropped_samples = existing + incoming_dropped;
            self.samples.clear();
            let tail = &incoming[incoming_dropped..];
            self.samples.extend(tail.iter().copied());
        } else {
            let total = self.samples.len() + incoming.len();
            if total > self.capacity {
                let excess = total - self.capacity;
                self.samples.drain(..excess);
                dropped_samples = excess;
            }
            self.samples.extend(incoming.iter().copied());
        }

        let gap_marker = if dropped_samples > 0 {
            self.overflow_count += 1;
            let marker = AudioGapMarker {
                timestamp_ms,
                dropped_samples,
            };
            if self.gap_markers.len() >= MAX_PENDING_GAP_MARKERS {
                if let Some(last) = self.gap_markers.back_mut() {
                    last.timestamp_ms = marker.timestamp_ms;
                    last.dropped_samples = last
                        .dropped_samples
                        .saturating_add(marker.dropped_samples);
                }
            } else {
                self.gap_markers.push_back(marker);
            }
            Some(marker)
        } else {
            None
        };

        AudioPushOutcome {
            samples_written: incoming.len().min(self.capacity),
            gap_marker,
        }
    }

    /// Drains up to `max_samples` oldest samples from the FIFO.
    pub fn drain_samples(&mut self, max_samples: usize) -> Vec<i16> {
        let count = max_samples.min(self.samples.len());
        self.samples.drain(..count).collect()
    }

    /// Pops the oldest pending [`AudioGapMarker`], if any.
    pub fn pop_gap_marker(&mut self) -> Option<AudioGapMarker> {
        self.gap_markers.pop_front()
    }

    /// Returns the number of currently buffered samples.
    #[must_use]
    pub fn len(&self) -> usize {
        self.samples.len()
    }

    /// Returns the maximum sample capacity.
    #[must_use]
    pub const fn capacity(&self) -> usize {
        self.capacity
    }

    /// Returns `true` when no samples are buffered.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.samples.is_empty()
    }

    /// Returns the total number of overflow events (`bulaba_buffer_overflow_total{buffer="audio_fifo"}`).
    #[must_use]
    pub const fn overflow_count(&self) -> u64 {
        self.overflow_count
    }

    /// Purges all buffered audio samples and gap markers from volatile memory.
    pub fn clear(&mut self) {
        self.samples.clear();
        self.gap_markers.clear();
    }
}
