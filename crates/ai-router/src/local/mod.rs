//! Localhost-bound (`127.0.0.1` / `::1` / `localhost`) Ollama / LM Studio & local STT client.

use std::time::Duration;

use core_domain::ports::AssistantSuggestion;
use core_domain::DomainError;
use futures_util::StreamExt;
use reqwest::{multipart, Client, StatusCode};

use crate::contract::{
    encode_pcm16_mono_wav, extract_suggestion_from_response,
    parse_assistant_suggestion_fail_closed, parse_sse_line, AudioTranscriptionResponse,
    ChatCompletionRequest, ErrorResponse, HealthzResponse, ProviderAudioTranscriptionResponse,
    ProviderChatCompletionResponse, ReadyResponse, SseEvent,
};
use crate::security::{redact_pii_and_secrets, validate_loopback_url};
use crate::CancelToken;

/// Configuration for localhost-bound Local Mode inference & STT.
#[derive(Debug, Clone)]
pub struct LocalProviderConfig {
    pub base_url: String,
    pub chat_model: String,
    pub stt_model: String,
    pub bearer_token_key: Option<String>,
    pub request_timeout: Duration,
}

impl Default for LocalProviderConfig {
    fn default() -> Self {
        Self {
            base_url: "http://127.0.0.1:11434".to_string(),
            chat_model: "llama3.2-vision".to_string(),
            stt_model: "whisper-1".to_string(),
            bearer_token_key: None,
            request_timeout: Duration::from_millis(2400),
        }
    }
}

impl LocalProviderConfig {
    /// Builds [`LocalProviderConfig`] from environment variables (falling back to defaults).
    #[must_use]
    pub fn from_env() -> Self {
        let mut cfg = Self::default();
        if let Some(url) = crate::env::env_string("BULABA_LOCAL_BASE_URL") {
            cfg.base_url = url;
        }
        if let Some(model) = crate::env::env_string("BULABA_LOCAL_CHAT_MODEL") {
            cfg.chat_model = model;
        }
        if let Some(stt) = crate::env::env_string("BULABA_LOCAL_STT_MODEL") {
            cfg.stt_model = stt;
        }
        if let Some(key) = crate::env::env_string("BULABA_LOCAL_BEARER_TOKEN_KEY") {
            cfg.bearer_token_key = Some(key);
        }
        if let Some(ms) = crate::env::env_positive_u64("BULABA_LOCAL_REQUEST_TIMEOUT_MS") {
            cfg.request_timeout = Duration::from_millis(ms);
        }
        cfg
    }
}

/// HTTP client for Local Mode (`127.0.0.1` / `::1` / `localhost` enforced).
#[derive(Debug, Clone)]
pub struct LocalClient {
    http: Client,
    config: LocalProviderConfig,
}

impl LocalClient {
    /// Creates a new `LocalClient`, rejecting any non-loopback `base_url` fail-closed.
    pub fn new(http: Client, config: LocalProviderConfig) -> Result<Self, DomainError> {
        let _ = validate_loopback_url(&config.base_url)?;
        Ok(Self { http, config })
    }

    #[must_use]
    pub fn config(&self) -> &LocalProviderConfig {
        &self.config
    }

    fn endpoint(&self, path: &str) -> Result<String, DomainError> {
        let base = validate_loopback_url(&self.config.base_url)?;
        let trimmed_base = base.as_str().trim_end_matches('/');
        let trimmed_path = path.trim_start_matches('/');
        Ok(format!("{trimmed_base}/{trimmed_path}"))
    }

    /// Calls `GET /healthz` on the local provider.
    pub async fn healthz(&self) -> Result<HealthzResponse, DomainError> {
        let url = self.endpoint("/healthz")?;
        let resp = self
            .http
            .get(url)
            .timeout(self.config.request_timeout)
            .send()
            .await
            .map_err(|err| DomainError::PortError(format!("local healthz failed: {err}")))?;

        if !resp.status().is_success() {
            return Err(DomainError::PortError(format!(
                "local healthz returned status {}",
                resp.status()
            )));
        }

        resp.json::<HealthzResponse>()
            .await
            .map_err(|err| DomainError::SchemaValidation(format!("invalid healthz JSON: {err}")))
    }

    /// Calls `GET /ready` on the local provider.
    pub async fn ready(&self) -> Result<ReadyResponse, DomainError> {
        let url = self.endpoint("/ready")?;
        let resp = self
            .http
            .get(url)
            .timeout(self.config.request_timeout)
            .send()
            .await
            .map_err(|err| DomainError::PortError(format!("local ready failed: {err}")))?;

        if !resp.status().is_success() {
            return Err(DomainError::PortError(format!(
                "local ready returned status {}",
                resp.status()
            )));
        }

        resp.json::<ReadyResponse>()
            .await
            .map_err(|err| DomainError::SchemaValidation(format!("invalid ready JSON: {err}")))
    }

    /// Invokes `POST /v1/chat/completions` (non-streaming or streaming SSE) with cancellation.
    pub async fn chat_completions(
        &self,
        request: &ChatCompletionRequest,
        idempotency_key: &str,
        request_id: &str,
        bearer_token: Option<&str>,
        mut cancel: CancelToken,
    ) -> Result<AssistantSuggestion, DomainError> {
        if cancel.is_cancelled() {
            return Err(DomainError::PortError(
                "local inference cancelled before dispatch".to_string(),
            ));
        }

        let url = self.endpoint("/v1/chat/completions")?;
        let mut builder = self
            .http
            .post(url)
            .timeout(self.config.request_timeout)
            .header("Idempotency-Key", idempotency_key)
            .header("X-Request-Id", request_id)
            .json(request);

        if let Some(token) = bearer_token {
            builder = builder.bearer_auth(token);
        }

        let is_streaming = request.stream.unwrap_or(false);

        tracing::info!(
            trace_id = %request_id,
            mode = "local",
            model = %request.model,
            stream = is_streaming,
            credential_configured = bearer_token.is_some(),
            "dispatching local chat completion request"
        );

        let resp = tokio::select! {
            _ = cancel.cancelled() => {
                return Err(DomainError::PortError("local inference cancelled".to_string()));
            }
            res = builder.send() => {
                res.map_err(|err| DomainError::PortError(format!("local request failed: {err}")))?
            }
        };

        let status = resp.status();
        if !status.is_success() {
            return Err(map_http_error_with_cancel(status, resp, cancel).await);
        }

        if is_streaming {
            accumulate_sse_suggestion(resp, cancel).await
        } else {
            let body = read_body_bytes_with_cancel(resp, cancel, "local completion").await?;
            let parsed: ProviderChatCompletionResponse =
                serde_json::from_slice(&body).map_err(|err| {
                    DomainError::SchemaValidation(format!("invalid local completion JSON: {err}"))
                })?;
            let contract_resp = parsed.into_contract(request_id)?;
            extract_suggestion_from_response(&contract_resp)
        }
    }

    /// Invokes `POST /v1/audio/transcriptions` with 16 kHz mono PCM audio bytes (wrapped as WAV).
    pub async fn transcribe_audio(
        &self,
        pcm_bytes: &[u8],
        language: Option<&str>,
        idempotency_key: &str,
        request_id: &str,
        bearer_token: Option<&str>,
        mut cancel: CancelToken,
    ) -> Result<AudioTranscriptionResponse, DomainError> {
        if cancel.is_cancelled() {
            return Err(DomainError::PortError(
                "local STT cancelled before dispatch".to_string(),
            ));
        }
        let url = self.endpoint("/v1/audio/transcriptions")?;
        let wav_bytes = encode_pcm16_mono_wav(pcm_bytes, 16_000)?;
        let file_part = multipart::Part::bytes(wav_bytes)
            .file_name("audio.wav")
            .mime_str("audio/wav")
            .map_err(|err| DomainError::PortError(format!("invalid audio mime: {err}")))?;

        let mut form = multipart::Form::new()
            .part("file", file_part)
            .text("model", self.config.stt_model.clone())
            .text("response_format", "json");

        if let Some(lang) = language {
            form = form.text("language", lang.to_string());
        }

        let mut builder = self
            .http
            .post(url)
            .timeout(self.config.request_timeout)
            .header("Idempotency-Key", idempotency_key)
            .header("X-Request-Id", request_id)
            .multipart(form);

        if let Some(token) = bearer_token {
            builder = builder.bearer_auth(token);
        }

        tracing::info!(
            trace_id = %request_id,
            mode = "local",
            stt_model = %self.config.stt_model,
            audio_bytes = pcm_bytes.len(),
            credential_configured = bearer_token.is_some(),
            "dispatching local audio transcription"
        );

        let resp = tokio::select! {
            _ = cancel.cancelled() => {
                return Err(DomainError::PortError("local STT cancelled".to_string()));
            }
            res = builder.send() => {
                res.map_err(|err| DomainError::PortError(format!("local STT request failed: {err}")))?
            }
        };

        let status = resp.status();
        if !status.is_success() {
            return Err(map_http_error_with_cancel(status, resp, cancel).await);
        }

        let body = read_body_bytes_with_cancel(resp, cancel, "local STT").await?;
        let parsed: ProviderAudioTranscriptionResponse =
            serde_json::from_slice(&body).map_err(|err| {
                DomainError::SchemaValidation(format!("invalid local STT JSON: {err}"))
            })?;
        Ok(parsed.into_contract(request_id, pcm_bytes.len()))
    }
}

pub(crate) async fn read_body_bytes_with_cancel(
    resp: reqwest::Response,
    mut cancel: CancelToken,
    context: &str,
) -> Result<Vec<u8>, DomainError> {
    if cancel.is_cancelled() {
        return Err(DomainError::PortError(format!(
            "{context} cancelled before reading response body"
        )));
    }

    let bytes = tokio::select! {
        _ = cancel.cancelled() => {
            return Err(DomainError::PortError(format!(
                "{context} cancelled while reading response body"
            )));
        }
        res = resp.bytes() => {
            res.map_err(|err| DomainError::PortError(format!("{context} body read failed: {err}")))?
        }
    };

    if cancel.is_cancelled() {
        return Err(DomainError::PortError(format!("{context} cancelled")));
    }

    Ok(bytes.to_vec())
}

/// Maximum buffered SSE line length in bytes before rejecting oversized input.
const MAX_SSE_LINE_BYTES: usize = 256 * 1024;

fn validate_sse_chunk_line_limits(
    pending_len: usize,
    chunk: &[u8],
    max_line_bytes: usize,
) -> Result<(), DomainError> {
    let mut current_len = pending_len;
    for &byte in chunk {
        current_len += 1;
        if current_len > max_line_bytes {
            return Err(DomainError::SchemaValidation(format!(
                "SSE line exceeds maximum length of {max_line_bytes} bytes"
            )));
        }
        if byte == b'\n' {
            current_len = 0;
        }
    }
    Ok(())
}

pub(crate) async fn accumulate_sse_suggestion(
    resp: reqwest::Response,
    mut cancel: CancelToken,
) -> Result<AssistantSuggestion, DomainError> {
    let mut stream = resp.bytes_stream();
    let mut byte_buf: Vec<u8> = Vec::new();
    let mut content_acc = String::new();
    let mut saw_done = false;

    loop {
        if cancel.is_cancelled() {
            return Err(DomainError::PortError(
                "streaming inference cancelled".to_string(),
            ));
        }

        let chunk_opt = tokio::select! {
            _ = cancel.cancelled() => {
                return Err(DomainError::PortError("streaming inference cancelled".to_string()));
            }
            next = stream.next() => next,
        };

        let Some(chunk_res) = chunk_opt else {
            break;
        };

        let bytes = chunk_res
            .map_err(|err| DomainError::PortError(format!("SSE stream read error: {err}")))?;
        validate_sse_chunk_line_limits(byte_buf.len(), &bytes, MAX_SSE_LINE_BYTES)?;
        byte_buf.extend_from_slice(&bytes);

        while let Some(newline_idx) = byte_buf.iter().position(|&b| b == b'\n') {
            let line_bytes: Vec<u8> = byte_buf.drain(..=newline_idx).collect();
            let line = std::str::from_utf8(&line_bytes).map_err(|err| {
                DomainError::SchemaValidation(format!("non-UTF8 SSE line: {err}"))
            })?;

            if let Some(event) = parse_sse_line(line)? {
                match event {
                    SseEvent::Chunk(chunk) => {
                        if let Some(choice) = chunk.choices.first() {
                            if let Some(delta) = &choice.delta.content {
                                content_acc.push_str(delta);
                            }
                        }
                    }
                    SseEvent::Done => {
                        saw_done = true;
                        break;
                    }
                }
            }
        }

        if saw_done {
            break;
        }
    }

    if cancel.is_cancelled() {
        return Err(DomainError::PortError(
            "streaming inference cancelled".to_string(),
        ));
    }

    if !saw_done && !byte_buf.is_empty() {
        let trailing = std::str::from_utf8(&byte_buf).map_err(|err| {
            DomainError::SchemaValidation(format!("non-UTF8 trailing SSE data: {err}"))
        })?;
        if !trailing.trim().is_empty() {
            if let Some(SseEvent::Chunk(chunk)) = parse_sse_line(trailing)? {
                if let Some(choice) = chunk.choices.first() {
                    if let Some(delta) = &choice.delta.content {
                        content_acc.push_str(delta);
                    }
                }
            }
        }
    }

    parse_assistant_suggestion_fail_closed(&content_acc)
}

pub(crate) async fn map_http_error_with_cancel(
    status: StatusCode,
    resp: reqwest::Response,
    cancel: CancelToken,
) -> DomainError {
    match read_body_bytes_with_cancel(resp, cancel, "HTTP error response").await {
        Ok(bytes) => {
            let body_text = String::from_utf8_lossy(&bytes).into_owned();
            map_http_error_body(status, &body_text)
        }
        Err(cancel_err) => cancel_err,
    }
}

fn map_http_error_body(status: StatusCode, body_text: &str) -> DomainError {
    let redacted = redact_pii_and_secrets(body_text);

    if status == StatusCode::UNPROCESSABLE_ENTITY {
        if let Ok(err_dto) = serde_json::from_str::<ErrorResponse>(body_text) {
            return DomainError::SchemaValidation(redact_pii_and_secrets(&err_dto.message));
        }
        return DomainError::SchemaValidation(format!("upstream 422 schema failure: {redacted}"));
    }

    if status == StatusCode::TOO_MANY_REQUESTS {
        return DomainError::PortError("upstream rate-limited (429 Too Many Requests)".to_string());
    }

    DomainError::PortError(format!("upstream HTTP {status}: {redacted}"))
}
