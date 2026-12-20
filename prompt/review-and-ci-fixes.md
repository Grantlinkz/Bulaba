# Plan: Review Findings & CI Build/Test Fixes

## Goals
1. Fix all CI build, Clippy, and test failures (`build-target-a`, `build-target-b`, `core-domain`, `ai-router`).
2. Address all still-valid inline review comments and architecture findings with minimal, focused changes.
3. Keep `.ai/doc-api.md` in sync with all IPC and behavior changes.

## Files to Modify
- `crates/core-domain/src/policy/mod.rs`: Silence `dead_code` warning on `profile-a-auto-capable`-only fields in `StatefulBatchDispatcher` when built without the feature.
- `crates/core-domain/src/ports/mod.rs`: Expose `AUTO_CAPABILITY_ENABLED` constant reflecting `cfg!(feature = "profile-a-auto-capable")`.
- `crates/core-domain/src/buffers/vad.rs`: Add `VadDetector::take_active_utterance()` for manual `trigger_capture`.
- `crates/ai-router/src/lib.rs`, `local/mod.rs`, `cloud/mod.rs`: Add generation-scoped `CancelToken` covering `transcribe_audio` through `infer_async` so `panic_abort` / consent withdrawal cancels the entire turn.
- `crates/ai-router/tests/contract_mock_server.rs`: Check `core_domain::ports::AUTO_CAPABILITY_ENABLED` to handle workspace feature unification.
- `crates/adapters-hardware-tap/src/uvc_uac/mod.rs`: Require `device_present` and successful `poll_uvc_frame` in `physical_uvc_uac_device_probe`.
- `crates/build-target-a/src/pipeline.rs` & `lib.rs`: Remove unused `AiMode` import; add `inference_turn_id` and `capture_generation`; separate polling from bounded VAD inference worker; independent adapter retry backoff; extract active VAD utterance + FIFO remainder on `trigger_capture`; expose `capture_paused` + `resume_capture`; decouple consent revocation from cleanup and report `buffers_purged` / `cleanup_error`.
- `crates/build-target-b/src/pipeline.rs` & `lib.rs`: Fix `ScreenPort` import and `chat_model` field in tests; group `run_vad_inference_cycle` args into `VadInferenceContext`; enforce no-context refusal in `trigger_capture`; decouple consent revocation from cleanup and report `buffers_purged` / `cleanup_error`.
- `.ai/doc-api.md`: Document Target A and Target B `trigger_capture()` separately and sync `SessionStateSnapshot` / `resume_capture`.
