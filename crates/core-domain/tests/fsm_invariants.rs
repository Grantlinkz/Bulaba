//! In-memory fake-port FSM & containment invariant tests.

use core_domain::buffers::{AudioFifoBuffer, VideoFrame, VideoRingBuffer};
use core_domain::clock::{AvAligner, AvSyncStatus, MonotonicClock};
use core_domain::fsm::{FsmEvent, FsmState, PresentingMode, SessionFsm};
use core_domain::policy::{CapabilityTokenClaims, ExecutionPolicyGate};
use core_domain::ports::{
    ActionType, AiMode, AssistantSuggestion, AudioPort, InferencePort, InferenceRequest,
    NormalizedCoords, PresentationMode, ProposedAction, ScreenPort, TokenVerifier,
};
use core_domain::router::{Persona, PromptRouter};
use core_domain::{AbortReason, DomainError};

#[cfg(feature = "profile-a-auto-capable")]
use core_domain::policy::{BatchDispatchError, BatchStepOutcome, StatefulBatchDispatcher};
#[cfg(feature = "profile-a-auto-capable")]
use core_domain::ports::InputPort;

struct FakeClock {
    now_ms: u64,
}

impl MonotonicClock for FakeClock {
    fn now_ms(&self) -> u64 {
        self.now_ms
    }
}

struct FakeTokenVerifier {
    valid_token: String,
    claims: CapabilityTokenClaims,
}

impl TokenVerifier for FakeTokenVerifier {
    fn verify(&self, raw_token: &str, now_ms: u64) -> Result<CapabilityTokenClaims, DomainError> {
        if raw_token != self.valid_token {
            return Err(DomainError::TokenVerification(
                "invalid signature".to_string(),
            ));
        }
        if self.claims.expires_at_ms <= now_ms {
            return Err(DomainError::TokenVerification("expired".to_string()));
        }
        Ok(self.claims.clone())
    }
}

struct FakeScreenPort {
    seq: u64,
}

impl ScreenPort for FakeScreenPort {
    fn capture_frame(&mut self, now_ms: u64) -> Result<VideoFrame, DomainError> {
        self.seq += 1;
        Ok(VideoFrame {
            sequence_id: self.seq,
            timestamp_ms: now_ms,
            width: 1920,
            height: 1080,
            data: vec![0xAA; 16],
        })
    }
}

struct FakeAudioPort;

impl AudioPort for FakeAudioPort {
    fn read_pcm_samples(&mut self, _now_ms: u64) -> Result<Vec<i16>, DomainError> {
        Ok(vec![100, -100, 250, -250])
    }
}

struct FakeInferencePort {
    suggestion: AssistantSuggestion,
}

impl InferencePort for FakeInferencePort {
    fn infer(&mut self, _request: &InferenceRequest) -> Result<AssistantSuggestion, DomainError> {
        self.suggestion.validate()?;
        Ok(self.suggestion.clone())
    }
}

fn valid_manual_suggestion() -> AssistantSuggestion {
    AssistantSuggestion {
        suggestion_id: "sug-001".to_string(),
        mode: PresentationMode::ManualCard,
        talking_points: vec!["Confirm operator intent before proceeding.".to_string()],
        proposed_action: None,
        confidence: 0.92,
        trace_id: "trace-001".to_string(),
    }
}

#[test]
fn first_run_consent_gate_blocks_capture_until_granted() {
    let mut fsm = SessionFsm::new("sess-1");
    assert_eq!(fsm.state(), FsmState::Idle);
    assert_eq!(fsm.ai_mode(), AiMode::Local);
    assert!(!fsm.capture_consent_granted());

    let err = fsm.apply(FsmEvent::TriggerCapture, None).unwrap_err();
    assert_eq!(err, DomainError::ConsentRequired);
    assert_eq!(fsm.state(), FsmState::Idle);

    fsm.apply(FsmEvent::GrantCaptureConsent { accepted: true }, None)
        .unwrap();
    assert!(fsm.capture_consent_granted());

    let state = fsm.apply(FsmEvent::TriggerCapture, None).unwrap();
    assert_eq!(state, FsmState::Capturing);
}

#[test]
fn cloud_mode_requires_explicit_consent() {
    let mut fsm = SessionFsm::new("sess-2");
    let err = fsm
        .apply(
            FsmEvent::SetAiMode {
                mode: AiMode::Cloud,
                consent_confirmed: false,
            },
            None,
        )
        .unwrap_err();
    assert_eq!(err, DomainError::CloudConsentRequired);
    assert_eq!(fsm.ai_mode(), AiMode::Local);

    fsm.apply(
        FsmEvent::SetAiMode {
            mode: AiMode::Cloud,
            consent_confirmed: true,
        },
        None,
    )
    .unwrap();
    assert_eq!(fsm.ai_mode(), AiMode::Cloud);
}

#[test]
fn fake_ports_drive_capture_to_manual_presentation() {
    let clock = FakeClock { now_ms: 1_000 };
    let mut screen = FakeScreenPort { seq: 0 };
    let mut audio = FakeAudioPort;
    let mut video_ring = VideoRingBuffer::default();
    let mut audio_fifo = AudioFifoBuffer::default();
    let mut aligner = AvAligner::default();

    let frame = screen.capture_frame(clock.now_ms()).unwrap();
    aligner.record_video(frame.timestamp_ms);
    video_ring.push(frame);

    let samples = audio.read_pcm_samples(clock.now_ms() + 100).unwrap();
    aligner.record_audio(clock.now_ms() + 100);
    audio_fifo.push_samples(clock.now_ms() + 100, &samples);

    assert!(matches!(aligner.status(), AvSyncStatus::InSync { .. }));

    let router = PromptRouter::new(Persona::DecisionSupport, 3);
    let route = router.build_route(true, true, AiMode::Local).unwrap();
    let req = InferenceRequest {
        session_id: "sess-3".to_string(),
        trace_id: "trace-001".to_string(),
        route,
        transcript_segment: None,
        ocr_context: None,
    };

    let mut inference = FakeInferencePort {
        suggestion: valid_manual_suggestion(),
    };
    let suggestion = inference.infer(&req).unwrap();

    let mut fsm = SessionFsm::new("sess-3");
    fsm.apply(FsmEvent::GrantCaptureConsent { accepted: true }, None)
        .unwrap();
    fsm.apply(FsmEvent::TriggerCapture, None).unwrap();
    fsm.apply(FsmEvent::CaptureCompleted, None).unwrap();
    let state = fsm
        .apply(FsmEvent::InferenceCompleted { suggestion }, None)
        .unwrap();
    assert_eq!(state, FsmState::Presenting(PresentingMode::Manual));
}

#[test]
fn panic_abort_transitions_from_active_states_to_manual_or_idle() {
    let mut fsm = SessionFsm::new("sess-4");
    fsm.apply(FsmEvent::GrantCaptureConsent { accepted: true }, None)
        .unwrap();
    fsm.apply(FsmEvent::TriggerCapture, None).unwrap();

    let state = fsm.apply(FsmEvent::PanicAbort, None).unwrap();
    assert_eq!(
        state,
        FsmState::ContainmentAborting {
            reason: AbortReason::PanicHotkey
        }
    );
    assert_eq!(fsm.metrics().containment_aborts_panic_hotkey, 1);

    let reverted = fsm
        .apply(
            FsmEvent::ContainmentCompleted {
                revert_to_idle: false,
            },
            None,
        )
        .unwrap();
    assert_eq!(reverted, FsmState::Presenting(PresentingMode::Manual));
}

#[test]
fn invalid_suggestion_nan_and_out_of_bounds_fail_closed() {
    let mut nan_sug = valid_manual_suggestion();
    nan_sug.confidence = f64::NAN;
    assert!(nan_sug.validate().is_err());

    let mut oob_sug = valid_manual_suggestion();
    oob_sug.proposed_action = Some(ProposedAction {
        action_type: ActionType::Click,
        target_hint: "Submit button".to_string(),
        normalized_coords: Some(NormalizedCoords { x: 1.05, y: 0.5 }),
        text_payload: None,
    });
    assert!(oob_sug.validate().is_err());

    // Unknown JSON field rejected via deny_unknown_fields
    let raw_json = r#"{
        "suggestion_id": "s1",
        "mode": "manual_card",
        "talking_points": ["ok"],
        "proposed_action": null,
        "confidence": 0.8,
        "trace_id": "t1",
        "unexpected_field": true
    }"#;
    assert!(serde_json::from_str::<AssistantSuggestion>(raw_json).is_err());
}

#[test]
fn nonce_replay_is_rejected_by_policy_gate() {
    let verifier = FakeTokenVerifier {
        valid_token: "signed-tok-1".to_string(),
        claims: CapabilityTokenClaims {
            session_id: "sess-5".to_string(),
            issued_at_ms: 100,
            expires_at_ms: 5_000,
            hwnd_allowlist: vec![0x1234],
            nonce: "nonce-abc".to_string(),
        },
    };
    let mut gate = ExecutionPolicyGate::new();
    assert!(gate
        .validate_and_activate_token(&verifier, "signed-tok-1", 1_000)
        .is_ok());
    let err = gate
        .validate_and_activate_token(&verifier, "signed-tok-1", 1_100)
        .unwrap_err();
    assert!(matches!(err, DomainError::TokenVerification(_)));
}

#[cfg(not(feature = "profile-a-auto-capable"))]
#[test]
fn target_b_rejects_auto_action_and_auto_mode_request() {
    let auto_sug = AssistantSuggestion {
        suggestion_id: "sug-auto".to_string(),
        mode: PresentationMode::AutoAction,
        talking_points: vec!["Auto".to_string()],
        proposed_action: Some(ProposedAction {
            action_type: ActionType::TypeText,
            target_hint: "Editor".to_string(),
            normalized_coords: None,
            text_payload: Some("hello".to_string()),
        }),
        confidence: 0.9,
        trace_id: "trace-auto".to_string(),
    };
    assert_eq!(
        auto_sug.validate().unwrap_err(),
        DomainError::AutoCapabilityDisabled
    );

    let mut fsm = SessionFsm::new("sess-b");
    let err = fsm
        .apply(
            FsmEvent::RequestAutoMode {
                ui_toggle: true,
                os_permission_ok: true,
                raw_token: "tok".to_string(),
                now_ms: 100,
            },
            None,
        )
        .unwrap_err();
    assert_eq!(err, DomainError::AutoCapabilityDisabled);
}

#[cfg(feature = "profile-a-auto-capable")]
mod target_a_auto_tests {
    use super::*;

    struct FakeInputPort {
        foreground_sequence: Vec<u64>,
        idx: usize,
        sent_chunks: Vec<(u64, String)>,
        flushed: bool,
    }

    impl InputPort for FakeInputPort {
        fn foreground_hwnd(&self) -> Result<u64, DomainError> {
            Ok(*self
                .foreground_sequence
                .get(self.idx)
                .unwrap_or(&0xDEAD_BEEF))
        }

        fn preflight_hit_test(
            &self,
            _action: &ProposedAction,
            allowlist: &[u64],
        ) -> Result<u64, DomainError> {
            let fg = self.foreground_hwnd()?;
            if allowlist.contains(&fg) {
                Ok(fg)
            } else {
                Err(DomainError::HwndMismatch { actual: fg })
            }
        }

        fn send_text_chunk(&mut self, hwnd: u64, chunk: &str) -> Result<(), DomainError> {
            self.sent_chunks.push((hwnd, chunk.to_string()));
            self.idx += 1;
            Ok(())
        }

        fn send_click(&mut self, _hwnd: u64, _coords: NormalizedCoords) -> Result<(), DomainError> {
            Ok(())
        }

        fn abort_and_flush(&mut self) -> Result<(), DomainError> {
            self.flushed = true;
            Ok(())
        }
    }

    #[test]
    fn mid_batch_hwnd_mismatch_aborts_with_zero_leaked_chars_in_failed_chunk() {
        let verifier = FakeTokenVerifier {
            valid_token: "tok-valid".to_string(),
            claims: CapabilityTokenClaims {
                session_id: "sess-a".to_string(),
                issued_at_ms: 100,
                expires_at_ms: 10_000,
                hwnd_allowlist: vec![0x1111],
                nonce: "nonce-1".to_string(),
            },
        };
        let clock = FakeClock { now_ms: 500 };

        let mut fsm = SessionFsm::new("sess-a");
        fsm.apply(FsmEvent::GrantCaptureConsent { accepted: true }, None)
            .unwrap();
        fsm.apply(FsmEvent::TriggerCapture, None).unwrap();
        fsm.apply(FsmEvent::CaptureCompleted, None).unwrap();
        fsm.apply(
            FsmEvent::InferenceCompleted {
                suggestion: valid_manual_suggestion(),
            },
            None,
        )
        .unwrap();

        let state = fsm
            .apply(
                FsmEvent::RequestAutoMode {
                    ui_toggle: true,
                    os_permission_ok: true,
                    raw_token: "tok-valid".to_string(),
                    now_ms: 500,
                },
                Some(&verifier),
            )
            .unwrap();
        assert_eq!(state, FsmState::Presenting(PresentingMode::Auto));

        // 30 chars -> chunk 1 (25 chars), chunk 2 (5 chars)
        let payload = "abcdefghijklmnopqrstuvwxyz1234";
        let mut dispatcher =
            StatefulBatchDispatcher::new_for_gate(payload, fsm.policy_gate()).unwrap();
        let mut input = FakeInputPort {
            foreground_sequence: vec![0x1111, 0x9999],
            idx: 0,
            sent_chunks: Vec::new(),
            flushed: false,
        };

        // Chunk 1 succeeds
        let step1 = fsm
            .dispatch_next_batch_chunk(&mut dispatcher, &mut input, &clock)
            .unwrap();
        assert!(matches!(
            step1,
            BatchStepOutcome::Dispatched {
                chunk_chars: 25,
                remaining_chunks: 1
            }
        ));
        assert_eq!(input.sent_chunks.len(), 1);

        // Chunk 2 sees foreground HWND changed to 0x9999 -> aborts BEFORE sending chunk 2
        // and transitions FSM into Containment.Aborting(HwndMismatch)!
        let step2 = fsm
            .dispatch_next_batch_chunk(&mut dispatcher, &mut input, &clock)
            .unwrap_err();
        assert_eq!(step2.abort_reason(), Some(AbortReason::HwndMismatch));
        assert_eq!(
            fsm.state(),
            FsmState::ContainmentAborting {
                reason: AbortReason::HwndMismatch
            }
        );
        assert!(input.flushed);
        assert_eq!(input.sent_chunks.len(), 1);
        assert_eq!(dispatcher.remaining_chunks(), 0);
        assert_eq!(dispatcher.dispatched_chars(), 25);

        // Subsequent calls preserve terminal abort rather than returning Completed.
        let step3 = dispatcher
            .dispatch_next(fsm.policy_gate_mut(), &mut input, &clock)
            .unwrap_err();
        assert_eq!(step3.abort_reason(), Some(AbortReason::HwndMismatch));
    }

    #[test]
    fn trigger_capture_from_auto_revokes_claims_and_panic_invalidates_pending_batch() {
        let verifier = FakeTokenVerifier {
            valid_token: "tok-1".to_string(),
            claims: CapabilityTokenClaims {
                session_id: "sess-a".to_string(),
                issued_at_ms: 100,
                expires_at_ms: 10_000,
                hwnd_allowlist: vec![0x1111, 0x2222],
                nonce: "nonce-1".to_string(),
            },
        };
        let clock = FakeClock { now_ms: 500 };

        let mut fsm = SessionFsm::new("sess-a");
        fsm.apply(FsmEvent::GrantCaptureConsent { accepted: true }, None)
            .unwrap();
        fsm.apply(FsmEvent::TriggerCapture, None).unwrap();
        fsm.apply(FsmEvent::CaptureCompleted, None).unwrap();
        fsm.apply(
            FsmEvent::InferenceCompleted {
                suggestion: valid_manual_suggestion(),
            },
            None,
        )
        .unwrap();
        fsm.apply(
            FsmEvent::RequestAutoMode {
                ui_toggle: true,
                os_permission_ok: true,
                raw_token: "tok-1".to_string(),
                now_ms: 500,
            },
            Some(&verifier),
        )
        .unwrap();
        assert!(fsm.policy_gate().active_claims().is_some());

        // TriggerCapture from Auto must revoke active claims.
        fsm.apply(FsmEvent::TriggerCapture, None).unwrap();
        assert!(fsm.policy_gate().active_claims().is_none());

        // Re-promote with a fresh token, start a batch, then PanicAbort.
        let verifier2 = FakeTokenVerifier {
            valid_token: "tok-2".to_string(),
            claims: CapabilityTokenClaims {
                session_id: "sess-a".to_string(),
                issued_at_ms: 600,
                expires_at_ms: 10_000,
                hwnd_allowlist: vec![0x1111, 0x2222],
                nonce: "nonce-2".to_string(),
            },
        };
        fsm.apply(FsmEvent::CaptureCompleted, None).unwrap();
        fsm.apply(
            FsmEvent::InferenceCompleted {
                suggestion: valid_manual_suggestion(),
            },
            None,
        )
        .unwrap();
        fsm.apply(
            FsmEvent::RequestAutoMode {
                ui_toggle: true,
                os_permission_ok: true,
                raw_token: "tok-2".to_string(),
                now_ms: 700,
            },
            Some(&verifier2),
        )
        .unwrap();

        let mut old_batch = StatefulBatchDispatcher::new_for_gate(
            "abcdefghijklmnopqrstuvwxyz1234",
            fsm.policy_gate(),
        )
        .unwrap();
        let mut input = FakeInputPort {
            foreground_sequence: vec![0x1111, 0x1111],
            idx: 0,
            sent_chunks: Vec::new(),
            flushed: false,
        };
        assert!(fsm
            .dispatch_next_batch_chunk(&mut old_batch, &mut input, &clock)
            .is_ok());

        fsm.apply(FsmEvent::PanicAbort, None).unwrap();
        fsm.apply(
            FsmEvent::ContainmentCompleted {
                revert_to_idle: false,
            },
            None,
        )
        .unwrap();

        let verifier3 = FakeTokenVerifier {
            valid_token: "tok-3".to_string(),
            claims: CapabilityTokenClaims {
                session_id: "sess-a".to_string(),
                issued_at_ms: 800,
                expires_at_ms: 10_000,
                hwnd_allowlist: vec![0x1111, 0x2222],
                nonce: "nonce-3".to_string(),
            },
        };
        fsm.apply(
            FsmEvent::RequestAutoMode {
                ui_toggle: true,
                os_permission_ok: true,
                raw_token: "tok-3".to_string(),
                now_ms: 850,
            },
            Some(&verifier3),
        )
        .unwrap();

        // Old batch must NOT resume even after a fresh token is activated.
        let err = fsm
            .dispatch_next_batch_chunk(&mut old_batch, &mut input, &clock)
            .unwrap_err();
        assert_eq!(err.abort_reason(), Some(AbortReason::InvalidToken));
    }

    #[test]
    fn token_session_mismatch_rejected_before_recording_nonce() {
        let verifier = FakeTokenVerifier {
            valid_token: "tok-other-sess".to_string(),
            claims: CapabilityTokenClaims {
                session_id: "other-session".to_string(),
                issued_at_ms: 100,
                expires_at_ms: 10_000,
                hwnd_allowlist: vec![0x1111],
                nonce: "shared-nonce".to_string(),
            },
        };

        let mut fsm = SessionFsm::new("sess-a");
        fsm.apply(FsmEvent::GrantCaptureConsent { accepted: true }, None)
            .unwrap();
        fsm.apply(FsmEvent::TriggerCapture, None).unwrap();
        fsm.apply(FsmEvent::CaptureCompleted, None).unwrap();
        fsm.apply(
            FsmEvent::InferenceCompleted {
                suggestion: valid_manual_suggestion(),
            },
            None,
        )
        .unwrap();

        let state = fsm
            .apply(
                FsmEvent::RequestAutoMode {
                    ui_toggle: true,
                    os_permission_ok: true,
                    raw_token: "tok-other-sess".to_string(),
                    now_ms: 500,
                },
                Some(&verifier),
            )
            .unwrap();
        assert_eq!(
            state,
            FsmState::ContainmentAborting {
                reason: AbortReason::InvalidToken
            }
        );

        // Recover and verify that "shared-nonce" was NOT burned by the rejected session mismatch.
        fsm.apply(
            FsmEvent::ContainmentCompleted {
                revert_to_idle: false,
            },
            None,
        )
        .unwrap();
        let valid_verifier = FakeTokenVerifier {
            valid_token: "tok-valid-sess".to_string(),
            claims: CapabilityTokenClaims {
                session_id: "sess-a".to_string(),
                issued_at_ms: 100,
                expires_at_ms: 10_000,
                hwnd_allowlist: vec![0x1111],
                nonce: "shared-nonce".to_string(),
            },
        };
        let state2 = fsm
            .apply(
                FsmEvent::RequestAutoMode {
                    ui_toggle: true,
                    os_permission_ok: true,
                    raw_token: "tok-valid-sess".to_string(),
                    now_ms: 600,
                },
                Some(&valid_verifier),
            )
            .unwrap();
        assert_eq!(state2, FsmState::Presenting(PresentingMode::Auto));
    }

    #[test]
    fn batch_binds_to_first_target_hwnd_and_rejects_switch_within_allowlist() {
        let verifier = FakeTokenVerifier {
            valid_token: "tok-1".to_string(),
            claims: CapabilityTokenClaims {
                session_id: "sess-a".to_string(),
                issued_at_ms: 100,
                expires_at_ms: 10_000,
                hwnd_allowlist: vec![0x1111, 0x2222],
                nonce: "nonce-bind".to_string(),
            },
        };
        let clock = FakeClock { now_ms: 500 };

        let mut fsm = SessionFsm::new("sess-a");
        fsm.apply(FsmEvent::GrantCaptureConsent { accepted: true }, None)
            .unwrap();
        fsm.apply(FsmEvent::TriggerCapture, None).unwrap();
        fsm.apply(FsmEvent::CaptureCompleted, None).unwrap();
        fsm.apply(
            FsmEvent::InferenceCompleted {
                suggestion: valid_manual_suggestion(),
            },
            None,
        )
        .unwrap();
        fsm.apply(
            FsmEvent::RequestAutoMode {
                ui_toggle: true,
                os_permission_ok: true,
                raw_token: "tok-1".to_string(),
                now_ms: 500,
            },
            Some(&verifier),
        )
        .unwrap();

        let mut dispatcher = StatefulBatchDispatcher::new_for_gate(
            "abcdefghijklmnopqrstuvwxyz1234",
            fsm.policy_gate(),
        )
        .unwrap();
        let mut input = FakeInputPort {
            foreground_sequence: vec![0x1111, 0x2222],
            idx: 0,
            sent_chunks: Vec::new(),
            flushed: false,
        };

        assert!(fsm
            .dispatch_next_batch_chunk(&mut dispatcher, &mut input, &clock)
            .is_ok());
        let err = fsm
            .dispatch_next_batch_chunk(&mut dispatcher, &mut input, &clock)
            .unwrap_err();
        assert_eq!(err.abort_reason(), Some(AbortReason::HwndMismatch));
    }

    #[test]
    fn empty_batch_payload_is_rejected() {
        let gate = ExecutionPolicyGate::new();
        assert_eq!(
            StatefulBatchDispatcher::new_for_gate("", &gate).unwrap_err(),
            DomainError::EmptyBatchPayload
        );
    }

    #[test]
    fn adapter_failure_is_distinct_from_hwnd_mismatch() {
        struct FailingInputPort;
        impl InputPort for FailingInputPort {
            fn foreground_hwnd(&self) -> Result<u64, DomainError> {
                Err(DomainError::PortError("UIA bridge offline".to_string()))
            }
            fn preflight_hit_test(
                &self,
                _: &ProposedAction,
                _: &[u64],
            ) -> Result<u64, DomainError> {
                unreachable!()
            }
            fn send_text_chunk(&mut self, _: u64, _: &str) -> Result<(), DomainError> {
                unreachable!()
            }
            fn send_click(&mut self, _: u64, _: NormalizedCoords) -> Result<(), DomainError> {
                unreachable!()
            }
            fn abort_and_flush(&mut self) -> Result<(), DomainError> {
                Err(DomainError::PortError("flush failed".to_string()))
            }
        }

        let mut gate = ExecutionPolicyGate::new();
        let verifier = FakeTokenVerifier {
            valid_token: "tok-1".to_string(),
            claims: CapabilityTokenClaims {
                session_id: "sess-a".to_string(),
                issued_at_ms: 100,
                expires_at_ms: 10_000,
                hwnd_allowlist: vec![0x1111],
                nonce: "nonce-adapt".to_string(),
            },
        };
        gate.validate_and_activate_token(&verifier, "tok-1", 500)
            .unwrap();
        let mut dispatcher =
            StatefulBatchDispatcher::new_for_gate("hello world 12345", &gate).unwrap();
        let mut input = FailingInputPort;
        let clock = FakeClock { now_ms: 500 };

        let err = dispatcher
            .dispatch_next(&mut gate, &mut input, &clock)
            .unwrap_err();
        assert!(matches!(
            err,
            BatchDispatchError::AdapterFailure {
                operation: "foreground_hwnd",
                flush_error: Some(_),
                ..
            }
        ));
        assert_eq!(err.abort_reason(), None);
        assert!(gate.active_claims().is_none());
        assert_eq!(dispatcher.remaining_chunks(), 0);
    }
}
