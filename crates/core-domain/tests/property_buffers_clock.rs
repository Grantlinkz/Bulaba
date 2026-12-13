//! Property-based tests (`proptest`) for bounded buffers, `AudioGapMarker`,
//! monotonic `±250 ms` A/V aligner, and UTF-8 `15–25` char chunking.

use proptest::prelude::*;

use core_domain::buffers::{AudioFifoBuffer, VideoFrame, VideoRingBuffer, VIDEO_RING_CAPACITY};
use core_domain::clock::{AvAligner, AvSyncStatus, AV_SYNC_WINDOW_MS};
use core_domain::policy::{chunk_text_utf8, CHUNK_MAX_CHARS, CHUNK_MIN_CHARS};

proptest! {
    #[test]
    fn video_ring_never_exceeds_capacity_and_tracks_evictions(
        timestamps in prop::collection::vec(0u64..1_000_000, 1..100)
    ) {
        let mut ring = VideoRingBuffer::default();
        let mut expected_overflows = 0u64;

        for (idx, ts) in timestamps.iter().enumerate() {
            if ring.len() == VIDEO_RING_CAPACITY {
                expected_overflows += 1;
            }
            ring.push(VideoFrame {
                sequence_id: idx as u64,
                timestamp_ms: *ts,
                width: 640,
                height: 480,
                data: vec![1, 2, 3, 4],
            });
            prop_assert!(ring.len() <= VIDEO_RING_CAPACITY);
        }

        prop_assert_eq!(ring.overflow_count(), expected_overflows);
        if let Some(latest) = ring.latest() {
            prop_assert_eq!(latest.sequence_id, (timestamps.len() - 1) as u64);
        }

        ring.clear();
        prop_assert!(ring.is_empty());
    }

    #[test]
    fn audio_fifo_emits_gap_marker_on_every_overflow_and_never_exceeds_capacity(
        capacity in 16usize..512,
        chunks in prop::collection::vec(prop::collection::vec(any::<i16>(), 0..300), 1..30)
    ) {
        let mut fifo = AudioFifoBuffer::new(capacity);
        let mut total_overflows = 0u64;

        for (i, chunk) in chunks.iter().enumerate() {
            let pre_len = fifo.len();
            let outcome = fifo.push_samples(i as u64 * 20, chunk);
            prop_assert!(fifo.len() <= capacity);

            if !chunk.is_empty() && (chunk.len() >= capacity || pre_len + chunk.len() > capacity) {
                total_overflows += 1;
                prop_assert!(outcome.gap_marker.is_some());
            } else {
                prop_assert!(outcome.gap_marker.is_none());
            }
        }

        prop_assert_eq!(fifo.overflow_count(), total_overflows);
        let mut popped_markers = 0u64;
        while fifo.pop_gap_marker().is_some() {
            popped_markers += 1;
        }
        prop_assert_eq!(popped_markers, total_overflows);
    }

    #[test]
    fn av_aligner_is_underflow_safe_and_symmetric(
        video_ts in any::<u64>(),
        audio_ts in any::<u64>()
    ) {
        let mut aligner = AvAligner::default();
        prop_assert_eq!(aligner.status(), AvSyncStatus::Empty);

        aligner.record_video(video_ts);
        prop_assert_eq!(aligner.status(), AvSyncStatus::Empty);

        aligner.record_audio(audio_ts);
        let expected_abs = video_ts.abs_diff(audio_ts);
        match aligner.status() {
            AvSyncStatus::InSync { abs_drift_ms, .. } => {
                prop_assert!(expected_abs <= AV_SYNC_WINDOW_MS);
                prop_assert_eq!(abs_drift_ms, expected_abs);
            }
            AvSyncStatus::OutOfSync { abs_drift_ms, .. } => {
                prop_assert!(expected_abs > AV_SYNC_WINDOW_MS);
                prop_assert_eq!(abs_drift_ms, expected_abs);
            }
            AvSyncStatus::Empty => prop_assert!(false, "status must not be Empty when both set"),
        }
    }

    #[test]
    fn utf8_chunker_preserves_exact_text_and_respects_max_chars(
        text in ".{1,200}"
    ) {
        let chunks = chunk_text_utf8(&text, CHUNK_MIN_CHARS, CHUNK_MAX_CHARS).unwrap();
        prop_assert!(!chunks.is_empty());

        for (idx, chunk) in chunks.iter().enumerate() {
            let count = chunk.chars().count();
            prop_assert!(count >= 1);
            prop_assert!(count <= CHUNK_MAX_CHARS);
            if idx + 1 < chunks.len() {
                prop_assert_eq!(count, CHUNK_MAX_CHARS);
            }
        }

        let reassembled: String = chunks.concat();
        prop_assert_eq!(reassembled, text);
    }
}
