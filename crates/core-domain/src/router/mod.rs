//! Modality-aware prompt router and persona metadata (pure domain, zero OS/network deps).

use serde::{Deserialize, Serialize};

use crate::ports::AiMode;

/// Input modalities available for the current inference turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Modality {
    ScreenAndAudio,
    ScreenOnly,
    AudioOnly,
}

/// Operator persona controlling prompt framing and output density.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Persona {
    #[default]
    DecisionSupport,
    AccessibilityWorkflow,
    ConciseSummary,
}

/// Pure routing metadata passed to [`crate::ports::InferencePort`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptRouteConfig {
    pub modality: Modality,
    pub persona: Persona,
    pub ai_mode: AiMode,
    pub max_talking_points: usize,
}

/// Builds modality-aware prompt routing configurations without performing I/O.
#[derive(Debug, Clone)]
pub struct PromptRouter {
    persona: Persona,
    max_talking_points: usize,
}

impl Default for PromptRouter {
    fn default() -> Self {
        Self::new(Persona::DecisionSupport, 4)
    }
}

impl PromptRouter {
    /// Creates a new prompt router with the given persona and talking-point cap.
    #[must_use]
    pub fn new(persona: Persona, max_talking_points: usize) -> Self {
        Self {
            persona,
            max_talking_points: max_talking_points.max(1),
        }
    }

    /// Selects the appropriate [`PromptRouteConfig`] for the active capture modalities.
    #[must_use]
    pub const fn build_route(
        &self,
        has_video: bool,
        has_audio: bool,
        ai_mode: AiMode,
    ) -> Option<PromptRouteConfig> {
        let modality = match (has_video, has_audio) {
            (true, true) => Modality::ScreenAndAudio,
            (true, false) => Modality::ScreenOnly,
            (false, true) => Modality::AudioOnly,
            (false, false) => return None,
        };

        Some(PromptRouteConfig {
            modality,
            persona: self.persona,
            ai_mode,
            max_talking_points: self.max_talking_points,
        })
    }
}
