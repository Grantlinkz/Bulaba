//! Monotonic clock abstraction and `±250 ms` A/V aligner.

/// Maximum allowed audio-to-video drift in milliseconds (`±250 ms`).
pub const AV_SYNC_WINDOW_MS: u64 = 250;

/// Deterministic monotonic clock trait injected into core domain components.
pub trait MonotonicClock: Send + Sync {
    /// Returns the current monotonic timestamp in milliseconds.
    fn now_ms(&self) -> u64;
}

/// Alignment health status between the latest video frame and audio chunk.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AvSyncStatus {
    /// Either video or audio has not produced a timestamp yet.
    Empty,
    /// Video and audio timestamps are within the `±max_drift_ms` window.
    InSync { drift_ms: i64, abs_drift_ms: u64 },
    /// Video and audio timestamps exceed `max_drift_ms`.
    OutOfSync { drift_ms: i64, abs_drift_ms: u64 },
}

/// Tracks latest monotonic timestamps for video and audio to enforce `±250 ms` sync.
#[derive(Debug, Clone)]
pub struct AvAligner {
    max_drift_ms: u64,
    last_video_ts_ms: Option<u64>,
    last_audio_ts_ms: Option<u64>,
}

impl Default for AvAligner {
    fn default() -> Self {
        Self::new(AV_SYNC_WINDOW_MS)
    }
}

impl AvAligner {
    /// Creates an aligner with the specified maximum allowed drift in milliseconds.
    #[must_use]
    pub const fn new(max_drift_ms: u64) -> Self {
        Self {
            max_drift_ms,
            last_video_ts_ms: None,
            last_audio_ts_ms: None,
        }
    }

    /// Records the latest video frame monotonic timestamp.
    pub fn record_video(&mut self, ts_ms: u64) {
        self.last_video_ts_ms = Some(ts_ms);
    }

    /// Records the latest audio chunk monotonic timestamp.
    pub fn record_audio(&mut self, ts_ms: u64) {
        self.last_audio_ts_ms = Some(ts_ms);
    }

    /// Evaluates current A/V alignment using underflow-safe `u64::abs_diff`.
    #[must_use]
    pub fn status(&self) -> AvSyncStatus {
        let (Some(video_ts), Some(audio_ts)) = (self.last_video_ts_ms, self.last_audio_ts_ms)
        else {
            return AvSyncStatus::Empty;
        };

        let abs_drift_ms = video_ts.abs_diff(audio_ts);
        let bounded = abs_drift_ms.min(i64::MAX as u64) as i64;
        let drift_ms = if video_ts >= audio_ts {
            bounded
        } else {
            -bounded
        };

        if abs_drift_ms <= self.max_drift_ms {
            AvSyncStatus::InSync {
                drift_ms,
                abs_drift_ms,
            }
        } else {
            AvSyncStatus::OutOfSync {
                drift_ms,
                abs_drift_ms,
            }
        }
    }

    /// Clears recorded timestamps (e.g., on session abort or reset).
    pub fn reset(&mut self) {
        self.last_video_ts_ms = None;
        self.last_audio_ts_ms = None;
    }
}
