//! Hexagonal port traits and fail-closed AI/domain schema contracts.

use serde::{Deserialize, Serialize};

use crate::buffers::VideoFrame;
use crate::policy::CapabilityTokenClaims;
use crate::router::PromptRouteConfig;
use crate::DomainError;

/// Active AI inference mode. Defaults to `Local` (`127.0.0.1`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AiMode {
    #[default]
    Local,
    Cloud,
}

/// Requested presentation mode in [`AssistantSuggestion`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresentationMode {
    ManualCard,
    AutoAction,
}

/// Domain-level automated action intent (zero OS mechanics).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionType {
    Click,
    TypeText,
}

/// Normalized `[0.0, 1.0]` screen coordinates mapped by Target A adapters.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NormalizedCoords {
    pub x: f64,
    pub y: f64,
}

impl NormalizedCoords {
    /// Validates that coordinates are finite and within `[0.0, 1.0]`.
    pub fn validate(&self) -> Result<(), DomainError> {
        if !self.x.is_finite() || !(0.0..=1.0).contains(&self.x) {
            return Err(DomainError::SchemaValidation(
                "normalized_coords.x must be finite and within [0.0, 1.0]".to_string(),
            ));
        }
        if !self.y.is_finite() || !(0.0..=1.0).contains(&self.y) {
            return Err(DomainError::SchemaValidation(
                "normalized_coords.y must be finite and within [0.0, 1.0]".to_string(),
            ));
        }
        Ok(())
    }
}

/// Optional automated action proposed by the AI Router.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProposedAction {
    pub action_type: ActionType,
    pub target_hint: String,
    pub normalized_coords: Option<NormalizedCoords>,
    pub text_payload: Option<String>,
}

impl ProposedAction {
    /// Validates action-type invariants and coordinate bounds.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.target_hint.trim().is_empty() {
            return Err(DomainError::SchemaValidation(
                "proposed_action.target_hint must not be empty".to_string(),
            ));
        }
        if let Some(coords) = &self.normalized_coords {
            coords.validate()?;
        }
        match self.action_type {
            ActionType::Click => {
                if self.normalized_coords.is_none() {
                    return Err(DomainError::SchemaValidation(
                        "click action requires normalized_coords".to_string(),
                    ));
                }
            }
            ActionType::TypeText => {
                let Some(text) = &self.text_payload else {
                    return Err(DomainError::SchemaValidation(
                        "type_text action requires text_payload".to_string(),
                    ));
                };
                if text.is_empty() {
                    return Err(DomainError::SchemaValidation(
                        "type_text action requires non-empty text_payload".to_string(),
                    ));
                }
            }
        }
        Ok(())
    }
}

/// Fail-closed AI suggestion payload owned by `core-domain`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssistantSuggestion {
    pub suggestion_id: String,
    pub mode: PresentationMode,
    pub talking_points: Vec<String>,
    pub proposed_action: Option<ProposedAction>,
    pub confidence: f64,
    pub trace_id: String,
}

impl AssistantSuggestion {
    /// Performs strict fail-closed validation on all fields and profile capabilities.
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.suggestion_id.trim().is_empty() {
            return Err(DomainError::SchemaValidation(
                "suggestion_id must not be empty".to_string(),
            ));
        }
        if self.trace_id.trim().is_empty() {
            return Err(DomainError::SchemaValidation(
                "trace_id must not be empty".to_string(),
            ));
        }
        if !self.confidence.is_finite() || !(0.0..=1.0).contains(&self.confidence) {
            return Err(DomainError::SchemaValidation(
                "confidence must be finite and within [0.0, 1.0]".to_string(),
            ));
        }

        #[cfg(not(feature = "profile-a-auto-capable"))]
        if self.mode == PresentationMode::AutoAction {
            return Err(DomainError::AutoCapabilityDisabled);
        }

        if let Some(action) = &self.proposed_action {
            action.validate()?;
        } else if self.mode == PresentationMode::AutoAction {
            return Err(DomainError::SchemaValidation(
                "auto_action mode requires a proposed_action".to_string(),
            ));
        }

        Ok(())
    }
}

/// Compile-time flag indicating whether `profile-a-auto-capable` is enabled in `core-domain`.
pub const AUTO_CAPABILITY_ENABLED: bool = cfg!(feature = "profile-a-auto-capable");

/// Request metadata passed to [`InferencePort`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InferenceRequest {
    pub session_id: String,
    pub trace_id: String,
    pub route: PromptRouteConfig,
    pub transcript_segment: Option<String>,
    pub ocr_context: Option<String>,
}

/// Port for verifying signed `CapabilityToken`s without exposing signing keys to `core-domain`.
pub trait TokenVerifier: Send + Sync {
    /// Verifies signature and decodes claims; must fail closed on any tampering or expiration.
    fn verify(&self, raw_token: &str, now_ms: u64) -> Result<CapabilityTokenClaims, DomainError>;
}

/// Port for capturing video frames into the 4-frame drop-oldest ring buffer.
pub trait ScreenPort: Send {
    fn capture_frame(&mut self, now_ms: u64) -> Result<VideoFrame, DomainError>;
}

/// Port for capturing 16 kHz mono PCM audio samples into the 10-second FIFO.
pub trait AudioPort: Send {
    fn read_pcm_samples(&mut self, now_ms: u64) -> Result<Vec<i16>, DomainError>;
}

/// Port for streaming/invoking AI inference via `ai-router`.
pub trait InferencePort: Send {
    fn infer(&mut self, request: &InferenceRequest) -> Result<AssistantSuggestion, DomainError>;
}

/// Target A ONLY input execution port. Compiled out completely in Target B.
#[cfg(feature = "profile-a-auto-capable")]
pub trait InputPort: Send {
    /// Returns the current OS foreground window handle (`HWND`).
    fn foreground_hwnd(&self) -> Result<u64, DomainError>;

    /// Verifies target `HWND` hit-test and allowlist membership before execution.
    fn preflight_hit_test(
        &self,
        action: &ProposedAction,
        allowlist: &[u64],
    ) -> Result<u64, DomainError>;

    /// Injects a single `15–25` character chunk into the verified `HWND`.
    fn send_text_chunk(&mut self, hwnd: u64, chunk: &str) -> Result<(), DomainError>;

    /// Executes a normalized click against the verified `HWND`.
    fn send_click(&mut self, hwnd: u64, coords: NormalizedCoords) -> Result<(), DomainError>;

    /// Immediately flushes any pending input queue on containment abort.
    fn abort_and_flush(&mut self) -> Result<(), DomainError>;
}
