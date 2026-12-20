//! Read-only USB 3.0 UVC video & UAC audio ingestion adapters for Build Target B.
//!
//! Provides non-blocking frame/audio ingestion into [`VideoRingBuffer`] and
//! [`AudioFifoBuffer`], EDID-splitter / HDCP-black-frame diagnostics
//! ([`HardwareTapStatus`]), and deterministic synthetic fakes for CI testing.
//! Physical USB UVC/UAC capture tests are gated behind `#[ignore]`.

use std::collections::VecDeque;

use core_domain::buffers::{AudioFifoBuffer, VideoFrame, VideoRingBuffer, AUDIO_SAMPLE_RATE_HZ};
use core_domain::ports::{AudioPort, ScreenPort};
use core_domain::DomainError;
use serde::{Deserialize, Serialize};

/// Threshold below which pixel channels are treated as HDCP / blank black-frame output.
const BLACK_FRAME_LUMA_THRESHOLD: u8 = 4;

/// Readiness and signal-health state for the HDMI EDID splitter + USB 3.0 UVC/UAC tap.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HardwareTapStatus {
    Ready,
    #[default]
    NoSignal,
    HdcpBlackFrame,
    SignalDegraded,
    AudioMissing,
}

/// Companion-UI diagnostic snapshot for the hardware tap and EDID splitter.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareTapReport {
    pub status: HardwareTapStatus,
    pub edid_splitter_locked: bool,
    pub uvc_device_present: bool,
    pub uac_device_present: bool,
    pub consecutive_degraded_frames: u32,
    pub last_updated_ms: u64,
}

impl Default for HardwareTapReport {
    fn default() -> Self {
        Self {
            status: HardwareTapStatus::NoSignal,
            edid_splitter_locked: false,
            uvc_device_present: false,
            uac_device_present: false,
            consecutive_degraded_frames: 0,
            last_updated_ms: 0,
        }
    }
}

/// Raw frame delivered by a UVC capture backend.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawUvcFrame {
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
    pub signal_present: bool,
    pub degraded: bool,
}

/// OS-agnostic UVC video backend trait for non-blocking frame polling.
pub trait UvcFrameBackend: Send {
    fn device_present(&self) -> bool;
    fn poll_uvc_frame(&mut self, now_ms: u64) -> Result<Option<RawUvcFrame>, DomainError>;
}

/// OS-agnostic UAC audio backend trait for non-blocking 16 kHz mono PCM polling.
pub trait UacAudioBackend: Send {
    fn device_present(&self) -> bool;
    fn poll_uac_pcm(&mut self, now_ms: u64) -> Result<Vec<i16>, DomainError>;
}

/// Returns `true` when `bytes` is non-empty and every sampled byte is at or below
/// [`BLACK_FRAME_LUMA_THRESHOLD`] (typical of HDCP-protected blank HDMI frames).
#[must_use]
pub fn is_black_frame(bytes: &[u8]) -> bool {
    !bytes.is_empty() && bytes.iter().all(|&b| b <= BLACK_FRAME_LUMA_THRESHOLD)
}

/// Downmixes interleaved `i16` PCM (`channels >= 1`, `src_rate > 0`) to `16 kHz` mono `i16`.
#[must_use]
pub fn resample_i16_to_16khz_mono_i16(
    interleaved: &[i16],
    channels: usize,
    src_rate: u32,
) -> Vec<i16> {
    if interleaved.is_empty() || channels == 0 || src_rate == 0 {
        return Vec::new();
    }

    let frame_count = interleaved.len() / channels;
    if frame_count == 0 {
        return Vec::new();
    }

    let mut mono = Vec::with_capacity(frame_count);
    for frame in interleaved.chunks_exact(channels) {
        let sum: f32 = frame.iter().map(|&s| f32::from(s) / 32_768.0).sum();
        mono.push((sum / (channels as f32)).clamp(-1.0, 1.0));
    }

    if src_rate == AUDIO_SAMPLE_RATE_HZ {
        return mono
            .iter()
            .map(|&s| (s.clamp(-1.0, 1.0) * 32_767.0).round() as i16)
            .collect();
    }

    let out_len = ((mono.len() as u64 * u64::from(AUDIO_SAMPLE_RATE_HZ)) / u64::from(src_rate))
        .max(1) as usize;
    let ratio = f64::from(src_rate) / f64::from(AUDIO_SAMPLE_RATE_HZ);
    let mut out = Vec::with_capacity(out_len);

    for i in 0..out_len {
        let src_pos = (i as f64) * ratio;
        let idx0 = (src_pos.floor() as usize).min(mono.len() - 1);
        let idx1 = (idx0 + 1).min(mono.len() - 1);
        let frac = (src_pos - (idx0 as f64)) as f32;
        let sample = mono[idx0] + (mono[idx1] - mono[idx0]) * frac;
        out.push((sample.clamp(-1.0, 1.0) * 32_767.0).round() as i16);
    }

    out
}

/// Combines video tap status and UAC audio presence into an overall [`HardwareTapStatus`].
#[must_use]
pub const fn compute_tap_status(
    video_status: HardwareTapStatus,
    uac_present: bool,
) -> HardwareTapStatus {
    match video_status {
        HardwareTapStatus::NoSignal => HardwareTapStatus::NoSignal,
        HardwareTapStatus::HdcpBlackFrame => HardwareTapStatus::HdcpBlackFrame,
        HardwareTapStatus::SignalDegraded => HardwareTapStatus::SignalDegraded,
        HardwareTapStatus::AudioMissing => HardwareTapStatus::AudioMissing,
        HardwareTapStatus::Ready => {
            if uac_present {
                HardwareTapStatus::Ready
            } else {
                HardwareTapStatus::AudioMissing
            }
        }
    }
}

/// Non-blocking UVC [`ScreenPort`] adapter that tracks EDID/HDCP status and recovers cleanly.
#[derive(Debug)]
pub struct HardwareTapScreenAdapter<B: UvcFrameBackend> {
    backend: B,
    sequence_id: u64,
    status: HardwareTapStatus,
    consecutive_degraded_frames: u32,
    last_updated_ms: u64,
}

impl<B: UvcFrameBackend> HardwareTapScreenAdapter<B> {
    /// Wraps a UVC backend in a fail-closed (`NoSignal`) screen adapter.
    #[must_use]
    pub fn new(backend: B) -> Self {
        Self {
            backend,
            sequence_id: 0,
            status: HardwareTapStatus::NoSignal,
            consecutive_degraded_frames: 0,
            last_updated_ms: 0,
        }
    }

    /// Returns the most recently observed video tap status.
    #[must_use]
    pub const fn status(&self) -> HardwareTapStatus {
        self.status
    }

    /// Returns whether the UVC capture device is currently enumerated.
    #[must_use]
    pub fn device_present(&self) -> bool {
        self.backend.device_present()
    }

    /// Returns the count of consecutive black/degraded frames since the last clean frame.
    #[must_use]
    pub const fn consecutive_degraded_frames(&self) -> u32 {
        self.consecutive_degraded_frames
    }

    /// Returns the monotonic timestamp of the last poll.
    #[must_use]
    pub const fn last_updated_ms(&self) -> u64 {
        self.last_updated_ms
    }

    /// Captures a frame and pushes it into the 4-frame drop-oldest [`VideoRingBuffer`].
    pub fn ingest_into_ring(
        &mut self,
        ring: &mut VideoRingBuffer,
        now_ms: u64,
    ) -> Result<bool, DomainError> {
        let frame = self.capture_frame(now_ms)?;
        let evicted = ring.push(frame);
        Ok(evicted)
    }
}

impl<B: UvcFrameBackend> ScreenPort for HardwareTapScreenAdapter<B> {
    fn capture_frame(&mut self, now_ms: u64) -> Result<VideoFrame, DomainError> {
        self.last_updated_ms = now_ms;

        if !self.backend.device_present() {
            self.status = HardwareTapStatus::NoSignal;
            self.consecutive_degraded_frames = self.consecutive_degraded_frames.saturating_add(1);
            return Err(DomainError::PortError(
                "UVC hardware tap device not present".to_string(),
            ));
        }

        let raw = match self.backend.poll_uvc_frame(now_ms) {
            Ok(Some(raw)) => raw,
            Ok(None) => {
                self.status = HardwareTapStatus::NoSignal;
                self.consecutive_degraded_frames =
                    self.consecutive_degraded_frames.saturating_add(1);
                return Err(DomainError::PortError(
                    "UVC hardware tap returned no HDMI signal".to_string(),
                ));
            }
            Err(err) => {
                self.status = HardwareTapStatus::SignalDegraded;
                self.consecutive_degraded_frames =
                    self.consecutive_degraded_frames.saturating_add(1);
                return Err(err);
            }
        };

        if !raw.signal_present || raw.width == 0 || raw.height == 0 || raw.data.is_empty() {
            self.status = HardwareTapStatus::NoSignal;
            self.consecutive_degraded_frames = self.consecutive_degraded_frames.saturating_add(1);
            return Err(DomainError::PortError(
                "HDMI signal lost on EDID splitter".to_string(),
            ));
        }

        if is_black_frame(&raw.data) {
            self.status = HardwareTapStatus::HdcpBlackFrame;
            self.consecutive_degraded_frames = self.consecutive_degraded_frames.saturating_add(1);
            return Err(DomainError::PortError(
                "HDCP black frame detected on UVC tap".to_string(),
            ));
        }

        if raw.degraded {
            self.status = HardwareTapStatus::SignalDegraded;
            self.consecutive_degraded_frames = self.consecutive_degraded_frames.saturating_add(1);
            return Err(DomainError::PortError(
                "UVC frame marked signal_degraded".to_string(),
            ));
        }

        self.status = HardwareTapStatus::Ready;
        self.consecutive_degraded_frames = 0;
        self.sequence_id += 1;

        Ok(VideoFrame {
            sequence_id: self.sequence_id,
            timestamp_ms: now_ms,
            width: raw.width,
            height: raw.height,
            data: raw.data,
        })
    }
}

/// Non-blocking UAC [`AudioPort`] adapter that feeds the 10-second [`AudioFifoBuffer`].
#[derive(Debug)]
pub struct HardwareTapAudioAdapter<B: UacAudioBackend> {
    backend: B,
    audio_present: bool,
    last_updated_ms: u64,
}

impl<B: UacAudioBackend> HardwareTapAudioAdapter<B> {
    /// Wraps a UAC audio backend.
    #[must_use]
    pub fn new(backend: B) -> Self {
        Self {
            backend,
            audio_present: false,
            last_updated_ms: 0,
        }
    }

    /// Returns whether the UAC device is present and delivering audio.
    #[must_use]
    pub fn device_present(&self) -> bool {
        self.backend.device_present() && self.audio_present
    }

    /// Reads PCM samples and pushes them into [`AudioFifoBuffer`], returning `true`
    /// if an [`core_domain::buffers::AudioGapMarker`] was emitted due to overflow.
    pub fn ingest_into_fifo(
        &mut self,
        fifo: &mut AudioFifoBuffer,
        now_ms: u64,
    ) -> Result<bool, DomainError> {
        let samples = self.read_pcm_samples(now_ms)?;
        if samples.is_empty() {
            return Ok(false);
        }
        let gap = fifo.push_samples(now_ms, &samples);
        Ok(gap.gap_marker.is_some())
    }
}

impl<B: UacAudioBackend> AudioPort for HardwareTapAudioAdapter<B> {
    fn read_pcm_samples(&mut self, now_ms: u64) -> Result<Vec<i16>, DomainError> {
        self.last_updated_ms = now_ms;
        if !self.backend.device_present() {
            self.audio_present = false;
            return Err(DomainError::PortError(
                "UAC audio tap device not present".to_string(),
            ));
        }

        let samples = self.backend.poll_uac_pcm(now_ms)?;
        self.audio_present = !samples.is_empty();
        Ok(samples)
    }
}

/// Deterministic synthetic UVC backend for CI unit/integration tests and benchmarks.
#[derive(Debug, Clone)]
pub struct SyntheticUvcBackend {
    device_present: bool,
    queued_frames: VecDeque<Option<RawUvcFrame>>,
    default_frame: Option<RawUvcFrame>,
}

impl SyntheticUvcBackend {
    /// Creates a healthy synthetic 1920x1080 UVC source with non-black pixel data.
    #[must_use]
    pub fn healthy(width: u32, height: u32, fill_byte: u8) -> Self {
        let fill = fill_byte.max(BLACK_FRAME_LUMA_THRESHOLD + 1);
        let byte_len = (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4)
            .min(1024);
        Self {
            device_present: true,
            queued_frames: VecDeque::new(),
            default_frame: Some(RawUvcFrame {
                width,
                height,
                data: vec![fill; byte_len],
                signal_present: true,
                degraded: false,
            }),
        }
    }

    /// Sets whether the synthetic USB UVC device is enumerated.
    pub fn set_device_present(&mut self, present: bool) {
        self.device_present = present;
    }

    /// Enqueues a specific frame outcome (or `None` for no HDMI signal) for the next poll.
    pub fn push_frame(&mut self, frame: Option<RawUvcFrame>) {
        self.queued_frames.push_back(frame);
    }
}

impl UvcFrameBackend for SyntheticUvcBackend {
    fn device_present(&self) -> bool {
        self.device_present
    }

    fn poll_uvc_frame(&mut self, _now_ms: u64) -> Result<Option<RawUvcFrame>, DomainError> {
        if let Some(next) = self.queued_frames.pop_front() {
            return Ok(next);
        }
        Ok(self.default_frame.clone())
    }
}

/// Deterministic synthetic UAC 16 kHz mono PCM backend for CI tests and benchmarks.
#[derive(Debug, Clone)]
pub struct SyntheticUacBackend {
    device_present: bool,
    queued_chunks: VecDeque<Vec<i16>>,
    default_chunk: Vec<i16>,
}

impl SyntheticUacBackend {
    /// Creates a synthetic UAC backend returning `default_chunk` when queue is empty.
    #[must_use]
    pub fn new(default_chunk: Vec<i16>) -> Self {
        Self {
            device_present: true,
            queued_chunks: VecDeque::new(),
            default_chunk,
        }
    }

    /// Sets whether the synthetic USB UAC audio device is enumerated.
    pub fn set_device_present(&mut self, present: bool) {
        self.device_present = present;
    }

    /// Enqueues a specific PCM chunk for the next poll.
    pub fn push_chunk(&mut self, chunk: Vec<i16>) {
        self.queued_chunks.push_back(chunk);
    }
}

impl UacAudioBackend for SyntheticUacBackend {
    fn device_present(&self) -> bool {
        self.device_present
    }

    fn poll_uac_pcm(&mut self, _now_ms: u64) -> Result<Vec<i16>, DomainError> {
        if let Some(next) = self.queued_chunks.pop_front() {
            return Ok(next);
        }
        Ok(self.default_chunk.clone())
    }
}

/// OS-specific physical UVC/UAC backend discovery (gated per target OS for portability).
#[cfg(target_os = "windows")]
pub mod os_backend {
    use super::{RawUvcFrame, UacAudioBackend, UvcFrameBackend};
    use core_domain::DomainError;

    /// Placeholder for live Windows Media Foundation UVC + WASAPI UAC device capture.
    #[derive(Debug, Default)]
    pub struct PlatformUvcUacBackend;

    impl UvcFrameBackend for PlatformUvcUacBackend {
        fn device_present(&self) -> bool {
            false
        }

        fn poll_uvc_frame(&mut self, _now_ms: u64) -> Result<Option<RawUvcFrame>, DomainError> {
            Err(DomainError::PortError(
                "Live Windows UVC capture requires physical USB 3.0 capture hardware".to_string(),
            ))
        }
    }

    impl UacAudioBackend for PlatformUvcUacBackend {
        fn device_present(&self) -> bool {
            false
        }

        fn poll_uac_pcm(&mut self, _now_ms: u64) -> Result<Vec<i16>, DomainError> {
            Err(DomainError::PortError(
                "Live Windows UAC capture requires physical USB 3.0 capture hardware".to_string(),
            ))
        }
    }
}

#[cfg(target_os = "macos")]
pub mod os_backend {
    use super::{RawUvcFrame, UacAudioBackend, UvcFrameBackend};
    use core_domain::DomainError;

    /// Placeholder for macOS AVFoundation UVC + CoreAudio UAC companion capture.
    #[derive(Debug, Default)]
    pub struct PlatformUvcUacBackend;

    impl UvcFrameBackend for PlatformUvcUacBackend {
        fn device_present(&self) -> bool {
            false
        }

        fn poll_uvc_frame(&mut self, _now_ms: u64) -> Result<Option<RawUvcFrame>, DomainError> {
            Err(DomainError::PortError(
                "Live macOS UVC capture requires physical USB 3.0 capture hardware".to_string(),
            ))
        }
    }

    impl UacAudioBackend for PlatformUvcUacBackend {
        fn device_present(&self) -> bool {
            false
        }

        fn poll_uac_pcm(&mut self, _now_ms: u64) -> Result<Vec<i16>, DomainError> {
            Err(DomainError::PortError(
                "Live macOS UAC capture requires physical USB 3.0 capture hardware".to_string(),
            ))
        }
    }
}

#[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
pub mod os_backend {
    use super::{RawUvcFrame, UacAudioBackend, UvcFrameBackend};
    use core_domain::DomainError;

    /// Placeholder for Linux V4L2 UVC + ALSA UAC companion capture.
    #[derive(Debug, Default)]
    pub struct PlatformUvcUacBackend;

    impl UvcFrameBackend for PlatformUvcUacBackend {
        fn device_present(&self) -> bool {
            false
        }

        fn poll_uvc_frame(&mut self, _now_ms: u64) -> Result<Option<RawUvcFrame>, DomainError> {
            Err(DomainError::PortError(
                "Live V4L2 UVC capture requires physical USB 3.0 capture hardware".to_string(),
            ))
        }
    }

    impl UacAudioBackend for PlatformUvcUacBackend {
        fn device_present(&self) -> bool {
            false
        }

        fn poll_uac_pcm(&mut self, _now_ms: u64) -> Result<Vec<i16>, DomainError> {
            Err(DomainError::PortError(
                "Live ALSA UAC capture requires physical USB 3.0 capture hardware".to_string(),
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_domain::buffers::AUDIO_FIFO_CAPACITY_SAMPLES;

    #[test]
    fn uvc_adapter_detects_hdcp_black_frame_and_recovers_non_blockingly() {
        let mut backend = SyntheticUvcBackend::healthy(1920, 1080, 128);
        backend.push_frame(Some(RawUvcFrame {
            width: 1920,
            height: 1080,
            data: vec![0; 64],
            signal_present: true,
            degraded: false,
        }));
        backend.push_frame(None);

        let mut adapter = HardwareTapScreenAdapter::new(backend);

        // 1. HDCP black frame -> HdcpBlackFrame
        let err1 = adapter.capture_frame(100).unwrap_err();
        assert!(matches!(err1, DomainError::PortError(_)));
        assert_eq!(adapter.status(), HardwareTapStatus::HdcpBlackFrame);
        assert_eq!(adapter.consecutive_degraded_frames(), 1);

        // 2. No signal -> NoSignal
        let err2 = adapter.capture_frame(133).unwrap_err();
        assert!(matches!(err2, DomainError::PortError(_)));
        assert_eq!(adapter.status(), HardwareTapStatus::NoSignal);
        assert_eq!(adapter.consecutive_degraded_frames(), 2);

        // 3. Valid frame resumes -> Ready & counter resets
        let frame = adapter.capture_frame(166).unwrap();
        assert_eq!(frame.sequence_id, 1);
        assert_eq!(frame.timestamp_ms, 166);
        assert_eq!(adapter.status(), HardwareTapStatus::Ready);
        assert_eq!(adapter.consecutive_degraded_frames(), 0);
    }

    #[test]
    fn uvc_adapter_pushes_into_four_frame_drop_oldest_ring() {
        let backend = SyntheticUvcBackend::healthy(1280, 720, 64);
        let mut adapter = HardwareTapScreenAdapter::new(backend);
        let mut ring = VideoRingBuffer::default();

        for i in 0..6 {
            let evicted = adapter.ingest_into_ring(&mut ring, (i + 1) * 33).unwrap();
            assert_eq!(evicted, i >= 4);
        }
        assert_eq!(ring.len(), 4);
        assert_eq!(ring.overflow_count(), 2);
    }

    #[test]
    fn uac_adapter_feeds_audio_fifo_and_emits_gap_marker_on_overflow() {
        let mut backend = SyntheticUacBackend::new(vec![420; 320]);
        backend.push_chunk(vec![100; AUDIO_FIFO_CAPACITY_SAMPLES]);
        backend.push_chunk(vec![200; 640]);

        let mut adapter = HardwareTapAudioAdapter::new(backend);
        let mut fifo = AudioFifoBuffer::default();

        assert!(!adapter.ingest_into_fifo(&mut fifo, 100).unwrap());
        assert!(adapter.ingest_into_fifo(&mut fifo, 200).unwrap());
        assert_eq!(fifo.overflow_count(), 1);
    }

    #[test]
    fn compute_tap_status_reports_audio_missing_when_uac_absent() {
        assert_eq!(
            compute_tap_status(HardwareTapStatus::Ready, false),
            HardwareTapStatus::AudioMissing
        );
        assert_eq!(
            compute_tap_status(HardwareTapStatus::Ready, true),
            HardwareTapStatus::Ready
        );
        assert_eq!(
            compute_tap_status(HardwareTapStatus::HdcpBlackFrame, false),
            HardwareTapStatus::HdcpBlackFrame
        );
    }

    #[test]
    fn resample_48khz_stereo_to_16khz_mono_produces_expected_length() {
        let stereo_48k = vec![16_384i16; 960 * 2]; // 20 ms at 48 kHz stereo
        let mono_16k = resample_i16_to_16khz_mono_i16(&stereo_48k, 2, 48_000);
        assert_eq!(mono_16k.len(), 320); // 20 ms at 16 kHz mono
    }

    #[test]
    #[ignore = "Requires physical USB 3.0 UVC/UAC capture card and EDID-managing HDMI splitter"]
    fn physical_uvc_uac_device_probe() {
        let mut backend = os_backend::PlatformUvcUacBackend;
        assert!(
            UvcFrameBackend::device_present(&backend),
            "expected physical UVC capture device to be present"
        );
        let frame = backend
            .poll_uvc_frame(0)
            .expect("physical UVC capture poll should succeed");
        assert!(
            frame.is_some(),
            "expected physical UVC capture poll to return a frame"
        );
    }
}
