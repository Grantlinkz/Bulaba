//! Fail-closed OpenAI-compatible request/response DTOs and strict JSON parsers.
//!
//! All response payloads use `#[serde(deny_unknown_fields)]` and validate into
//! `core_domain::ports::AssistantSuggestion` so malformed JSON, unknown fields,
//! `NaN`/out-of-range coordinates, or disabled `auto_action` fail closed.

use core_domain::ports::{AiMode, AssistantSuggestion};
use core_domain::{AbortReason, DomainError};
use serde::{Deserialize, Serialize};

/// OpenAI-compatible chat message role.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChatRole {
    System,
    User,
    Assistant,
}

/// Image URL payload for multimodal `ChatContent::Parts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ImageUrlPayload {
    pub url: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

/// Multimodal content part (`text` or `image_url`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ContentPart {
    Text { text: String },
    ImageUrl { image_url: ImageUrlPayload },
}

/// Chat message content: either a plain string or multimodal content parts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum ChatContent {
    Text(String),
    Parts(Vec<ContentPart>),
}

/// OpenAI-compatible chat message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatMessage {
    pub role: ChatRole,
    pub content: ChatContent,
}

/// Supported structured output response formats.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResponseFormatType {
    JsonObject,
    JsonSchema,
}

/// JSON Schema specification passed inside `ResponseFormat`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JsonSchemaSpec {
    pub name: String,
    pub strict: bool,
    pub schema: serde_json::Value,
}

/// OpenAI-compatible `response_format` configuration.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ResponseFormat {
    #[serde(rename = "type")]
    pub format_type: ResponseFormatType,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub json_schema: Option<JsonSchemaSpec>,
}

impl ResponseFormat {
    /// Builds the strict `json_schema` response format for [`AssistantSuggestion`].
    #[must_use]
    pub fn assistant_suggestion_strict() -> Self {
        Self {
            format_type: ResponseFormatType::JsonSchema,
            json_schema: Some(JsonSchemaSpec {
                name: "assistant_suggestion".to_string(),
                strict: true,
                schema: assistant_suggestion_json_schema(),
            }),
        }
    }
}

/// Returns the strict JSON Schema (with `additionalProperties: false`) for `AssistantSuggestion`.
#[must_use]
pub fn assistant_suggestion_json_schema() -> serde_json::Value {
    serde_json::json!({
        "type": "object",
        "additionalProperties": false,
        "required": ["suggestion_id", "mode", "talking_points", "proposed_action", "confidence", "trace_id"],
        "properties": {
            "suggestion_id": { "type": "string", "minLength": 1 },
            "mode": { "type": "string", "enum": ["manual_card", "auto_action"] },
            "talking_points": {
                "type": "array",
                "items": { "type": "string" }
            },
            "proposed_action": {
                "anyOf": [
                    { "type": "null" },
                    {
                        "type": "object",
                        "additionalProperties": false,
                        "required": ["action_type", "target_hint", "normalized_coords", "text_payload"],
                        "properties": {
                            "action_type": { "type": "string", "enum": ["click", "type_text"] },
                            "target_hint": { "type": "string", "minLength": 1 },
                            "normalized_coords": {
                                "anyOf": [
                                    { "type": "null" },
                                    {
                                        "type": "object",
                                        "additionalProperties": false,
                                        "required": ["x", "y"],
                                        "properties": {
                                            "x": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
                                            "y": { "type": "number", "minimum": 0.0, "maximum": 1.0 }
                                        }
                                    }
                                ]
                            },
                            "text_payload": { "type": ["string", "null"] }
                        }
                    }
                ]
            },
            "confidence": { "type": "number", "minimum": 0.0, "maximum": 1.0 },
            "trace_id": { "type": "string", "minLength": 1 }
        }
    })
}

/// OpenAI-compatible `/v1/chat/completions` request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatCompletionRequest {
    pub model: String,
    pub messages: Vec<ChatMessage>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temperature: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_tokens: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub stream: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub response_format: Option<ResponseFormat>,
}

/// Assistant message inside a non-streaming completion choice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssistantMessage {
    pub role: ChatRole,
    pub content: String,
}

/// Non-streaming OpenAI-compatible completion choice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatCompletionChoice {
    pub index: u32,
    pub message: AssistantMessage,
    pub finish_reason: String,
}

/// Non-streaming OpenAI-compatible `/v1/chat/completions` response.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatCompletionResponse {
    pub id: String,
    pub model: String,
    pub choices: Vec<ChatCompletionChoice>,
    pub trace_id: String,
}

/// Provider-compatible DTO for `/v1/chat/completions` that accepts standard OpenAI
/// fields (`created`, `object`, `usage`, etc.) without requiring `trace_id`.
#[derive(Debug, Clone, Deserialize)]
pub struct ProviderAssistantMessage {
    pub role: ChatRole,
    #[serde(default)]
    pub content: Option<String>,
}

/// Provider-compatible choice DTO for `/v1/chat/completions`.
#[derive(Debug, Clone, Deserialize)]
pub struct ProviderChatCompletionChoice {
    pub index: u32,
    pub message: ProviderAssistantMessage,
    #[serde(default)]
    pub finish_reason: Option<String>,
}

/// Provider-compatible response envelope for `/v1/chat/completions`.
#[derive(Debug, Clone, Deserialize)]
pub struct ProviderChatCompletionResponse {
    pub id: String,
    pub model: String,
    pub choices: Vec<ProviderChatCompletionChoice>,
    #[serde(default)]
    pub trace_id: Option<String>,
}

impl ProviderChatCompletionResponse {
    /// Maps a provider response envelope into the strict [`ChatCompletionResponse`] contract,
    /// populating `trace_id` from the router request when omitted by the provider.
    pub fn into_contract(
        self,
        router_trace_id: &str,
    ) -> Result<ChatCompletionResponse, DomainError> {
        let choices = self
            .choices
            .into_iter()
            .map(|c| {
                let content = c.message.content.ok_or_else(|| {
                    DomainError::SchemaValidation(
                        "provider completion choice missing message.content".to_string(),
                    )
                })?;
                Ok(ChatCompletionChoice {
                    index: c.index,
                    message: AssistantMessage {
                        role: c.message.role,
                        content,
                    },
                    finish_reason: c.finish_reason.unwrap_or_else(|| "stop".to_string()),
                })
            })
            .collect::<Result<Vec<_>, DomainError>>()?;

        Ok(ChatCompletionResponse {
            id: self.id,
            model: self.model,
            choices,
            trace_id: self
                .trace_id
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| router_trace_id.to_string()),
        })
    }
}

/// Streaming SSE delta payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatDelta {
    #[serde(default)]
    pub role: Option<ChatRole>,
    #[serde(default)]
    pub content: Option<String>,
}

/// Streaming SSE choice.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatCompletionChunkChoice {
    pub index: u32,
    pub delta: ChatDelta,
    #[serde(default)]
    pub finish_reason: Option<String>,
}

/// Streaming SSE chunk emitted when `stream: true`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChatCompletionChunk {
    pub id: String,
    pub model: String,
    pub choices: Vec<ChatCompletionChunkChoice>,
}

/// Result of parsing a single SSE `data:` line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SseEvent {
    Chunk(ChatCompletionChunk),
    Done,
}

/// `/healthz` response payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HealthzResponse {
    pub status: String,
    pub mode: AiMode,
    pub version: String,
}

/// `/ready` response payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadyResponse {
    pub ready: bool,
    pub active_provider: String,
    pub mode: AiMode,
    pub keychain_configured: bool,
}

/// Standardized error response payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ErrorResponse {
    pub code: String,
    pub message: String,
    pub trace_id: String,
    #[serde(default)]
    pub abort_reason: Option<AbortReason>,
}

/// `/v1/audio/transcriptions` response payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AudioTranscriptionResponse {
    pub text: String,
    #[serde(default)]
    pub language: Option<String>,
    pub duration_ms: u64,
    pub trace_id: String,
}

/// Provider-compatible DTO for `/v1/audio/transcriptions` accepting OpenAI's text-only
/// response without requiring `trace_id` or `duration_ms`.
#[derive(Debug, Clone, Deserialize)]
pub struct ProviderAudioTranscriptionResponse {
    pub text: String,
    #[serde(default)]
    pub language: Option<String>,
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
}

impl ProviderAudioTranscriptionResponse {
    /// Normalizes the provider transcription JSON into [`AudioTranscriptionResponse`],
    /// populating `trace_id` from the request and deriving `duration_ms` from audio metadata
    /// (16 kHz, 16-bit mono PCM = 32 bytes/ms) when omitted by the provider.
    #[must_use]
    pub fn into_contract(
        self,
        router_trace_id: &str,
        pcm_bytes_len: usize,
    ) -> AudioTranscriptionResponse {
        let derived_ms = ((pcm_bytes_len as u64).saturating_mul(1000)) / 32_000;
        let duration_ms = self
            .duration_ms
            .or_else(|| {
                self.duration
                    .filter(|d| d.is_finite() && *d >= 0.0)
                    .map(|d| (d * 1000.0).round() as u64)
            })
            .unwrap_or(derived_ms);

        AudioTranscriptionResponse {
            text: self.text,
            language: self.language,
            duration_ms,
            trace_id: router_trace_id.to_string(),
        }
    }
}

/// Encodes raw 16-bit little-endian mono PCM bytes into a standard RIFF/WAVE container.
pub fn encode_pcm16_mono_wav(
    pcm_bytes: &[u8],
    sample_rate_hz: u32,
) -> Result<Vec<u8>, DomainError> {
    let data_len = u32::try_from(pcm_bytes.len())
        .map_err(|_| DomainError::PortError("audio payload exceeds WAV 4 GiB limit".to_string()))?;
    let riff_chunk_size = 36u32
        .checked_add(data_len)
        .ok_or_else(|| DomainError::PortError("audio payload exceeds WAV RIFF size".to_string()))?;
    let byte_rate = sample_rate_hz
        .checked_mul(2)
        .ok_or_else(|| DomainError::PortError("invalid WAV sample rate".to_string()))?;

    let mut wav = Vec::with_capacity(44 + pcm_bytes.len());
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_chunk_size.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes()); // PCM fmt chunk size
    wav.extend_from_slice(&1u16.to_le_bytes()); // AudioFormat = 1 (PCM)
    wav.extend_from_slice(&1u16.to_le_bytes()); // NumChannels = 1 (mono)
    wav.extend_from_slice(&sample_rate_hz.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&2u16.to_le_bytes()); // BlockAlign = 2 bytes/sample
    wav.extend_from_slice(&16u16.to_le_bytes()); // BitsPerSample = 16
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.extend_from_slice(pcm_bytes);
    Ok(wav)
}

/// Parses raw JSON text from `choices[0].message.content` (or accumulated SSE chunks)
/// into [`AssistantSuggestion`] with strict `#[serde(deny_unknown_fields)]` and `.validate()`.
///
/// Fails closed with [`DomainError::SchemaValidation`] or [`DomainError::AutoCapabilityDisabled`].
pub fn parse_assistant_suggestion_fail_closed(
    raw_json: &str,
) -> Result<AssistantSuggestion, DomainError> {
    let trimmed = raw_json.trim();
    if trimmed.is_empty() {
        return Err(DomainError::SchemaValidation(
            "empty assistant suggestion JSON payload".to_string(),
        ));
    }

    let suggestion: AssistantSuggestion = serde_json::from_str(trimmed)
        .map_err(|err| DomainError::SchemaValidation(format!("strict JSON parse failed: {err}")))?;

    suggestion.validate()?;
    Ok(suggestion)
}

/// Extracts and validates the first choice from a [`ChatCompletionResponse`].
pub fn extract_suggestion_from_response(
    response: &ChatCompletionResponse,
) -> Result<AssistantSuggestion, DomainError> {
    let first = response.choices.first().ok_or_else(|| {
        DomainError::SchemaValidation("completion response contained zero choices".to_string())
    })?;
    parse_assistant_suggestion_fail_closed(&first.message.content)
}

/// Provider-compatible streaming SSE chunk DTO (accepts extra OpenAI fields).
#[derive(Debug, Clone, Deserialize)]
struct ProviderChatCompletionChunk {
    id: String,
    model: String,
    choices: Vec<ProviderChatCompletionChunkChoice>,
}

#[derive(Debug, Clone, Deserialize)]
struct ProviderChatCompletionChunkChoice {
    index: u32,
    delta: ProviderChatDelta,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
struct ProviderChatDelta {
    #[serde(default)]
    role: Option<ChatRole>,
    #[serde(default)]
    content: Option<String>,
}

impl From<ProviderChatCompletionChunk> for ChatCompletionChunk {
    fn from(chunk: ProviderChatCompletionChunk) -> Self {
        Self {
            id: chunk.id,
            model: chunk.model,
            choices: chunk
                .choices
                .into_iter()
                .map(|c| ChatCompletionChunkChoice {
                    index: c.index,
                    delta: ChatDelta {
                        role: c.delta.role,
                        content: c.delta.content,
                    },
                    finish_reason: c.finish_reason,
                })
                .collect(),
        }
    }
}

/// Parses a single SSE `data:` line into [`SseEvent`]. Returns `Ok(None)` for comments/blank lines.
pub fn parse_sse_line(line: &str) -> Result<Option<SseEvent>, DomainError> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.starts_with(':') {
        return Ok(None);
    }

    let Some(data) = trimmed.strip_prefix("data:") else {
        return Ok(None);
    };
    let payload = data.trim();
    if payload == "[DONE]" {
        return Ok(Some(SseEvent::Done));
    }

    let chunk: ProviderChatCompletionChunk = serde_json::from_str(payload).map_err(|err| {
        DomainError::SchemaValidation(format!("invalid SSE chat completion chunk: {err}"))
    })?;
    Ok(Some(SseEvent::Chunk(chunk.into())))
}

#[cfg(test)]
mod tests {
    use super::*;
    use core_domain::ports::PresentationMode;

    #[test]
    fn rejects_unknown_fields_fail_closed() {
        let json = r#"{
            "suggestion_id": "sug-1",
            "mode": "manual_card",
            "talking_points": ["Check input"],
            "proposed_action": null,
            "confidence": 0.9,
            "trace_id": "tr-1",
            "unexpected_field": true
        }"#;
        let err = parse_assistant_suggestion_fail_closed(json).unwrap_err();
        assert!(matches!(err, DomainError::SchemaValidation(_)));
    }

    #[test]
    fn rejects_out_of_range_coordinates_fail_closed() {
        let json = r#"{
            "suggestion_id": "sug-2",
            "mode": "manual_card",
            "talking_points": ["Click button"],
            "proposed_action": {
                "action_type": "click",
                "target_hint": "Submit",
                "normalized_coords": { "x": 1.25, "y": 0.5 },
                "text_payload": null
            },
            "confidence": 0.8,
            "trace_id": "tr-2"
        }"#;
        let err = parse_assistant_suggestion_fail_closed(json).unwrap_err();
        assert!(matches!(err, DomainError::SchemaValidation(_)));
    }

    #[test]
    fn parses_valid_manual_card_suggestion() {
        let json = r#"{
            "suggestion_id": "sug-3",
            "mode": "manual_card",
            "talking_points": ["Summarize status"],
            "proposed_action": null,
            "confidence": 0.95,
            "trace_id": "tr-3"
        }"#;
        let parsed = parse_assistant_suggestion_fail_closed(json).unwrap();
        assert_eq!(parsed.mode, PresentationMode::ManualCard);
        assert_eq!(parsed.talking_points.len(), 1);
    }

    #[test]
    fn sse_line_parser_handles_chunks_and_done() {
        let chunk_line = r#"data: {"id":"cmpl-1","model":"llama3","choices":[{"index":0,"delta":{"content":"hello"},"finish_reason":null}]}"#;
        let parsed = parse_sse_line(chunk_line).unwrap();
        assert!(matches!(parsed, Some(SseEvent::Chunk(_))));
        assert_eq!(
            parse_sse_line("data: [DONE]").unwrap(),
            Some(SseEvent::Done)
        );
        assert_eq!(parse_sse_line(": keepalive").unwrap(), None);
    }
}
