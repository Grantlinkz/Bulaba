//! Localhost-bound (`127.0.0.1` / `::1` / `localhost`) Ollama / LM Studio & local STT client.

use std::time::Duration;

use core_domain::ports::AssistantSuggestion;
use core_domain::DomainError;
use futures_util::StreamExt;
use reqwest::{multipart, Client, StatusCode};
use tokio::sync::watch;

use crate::contract::{
    extract_suggestion_from_response, parse_assistant_suggestion_fail_closed, parse_sse_line,
    AudioTranscriptionResponse, ChatCompletionRequest, ChatCompletionResponse, ErrorResponse,
    HealthzResponse, ReadyResponse, SseEvent,
};
use crate::security::{redact_pii_and_secrets, validate_loopback_url};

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
        mut cancel_rx: watch::Receiver<bool>,
    ) -> Result<AssistantSuggestion, DomainError> {
        if *cancel_rx.borrow() {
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
            _ = cancel_rx.changed() => {
                return Err(DomainError::PortError("local inference cancelled".to_string()));
            }
            res = builder.send() => {
                res.map_err(|err| DomainError::PortError(format!("local request failed: {err}")))?
            }
        };

        let status = resp.status();
        if !status.is_success() {
            return Err(map_http_error(status, resp).await);
        }

        if is_streaming {
            accumulate_sse_suggestion(resp, cancel_rx).await
        } else {
            let parsed: ChatCompletionResponse = resp.json().await.map_err(|err| {
                DomainError::SchemaValidation(format!("invalid local completion JSON: {err}"))
            })?;
            extract_suggestion_from_response(&parsed)
        }
    }

    /// Invokes `POST /v1/audio/transcriptions` with 16 kHz mono PCM audio bytes.
    pub async fn transcribe_audio(
        &self,
        pcm_bytes: &[u8],
        language: Option<&str>,
        idempotency_key: &str,
        request_id: &str,
        bearer_token: Option<&str>,
    ) -> Result<AudioTranscriptionResponse, DomainError> {
        let url = self.endpoint("/v1/audio/transcriptions")?;
        let file_part = multipart::Part::bytes(pcm_bytes.to_vec())
            .file_name("audio.pcm")
            .mime_str("application/octet-stream")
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

        let resp = builder
            .send()
            .await
            .map_err(|err| DomainError::PortError(format!("local STT request failed: {err}")))?;

        let status = resp.status();
        if !status.is_success() {
            return Err(map_http_error(status, resp).await);
        }

        resp.json::<AudioTranscriptionResponse>()
            .await
            .map_err(|err| DomainError::SchemaValidation(format!("invalid local STT JSON: {err}")))
    }
}

pub(crate) async fn accumulate_sse_suggestion(
    resp: reqwest::Response,
    mut cancel_rx: watch::Receiver<bool>,
) -> Result<AssistantSuggestion, DomainError> {
    let mut stream = resp.bytes_stream();
    let mut line_buf = String::new();
    let mut content_acc = String::new();
    let mut saw_done = false;

    loop {
        let chunk_opt = tokio::select! {
            _ = cancel_rx.changed() => {
                return Err(DomainError::PortError("streaming inference cancelled".to_string()));
            }
            next = stream.next() => next,
        };

        let Some(chunk_res) = chunk_opt else {
            break;
        };

        let bytes = chunk_res
            .map_err(|err| DomainError::PortError(format!("SSE stream read error: {err}")))?;
        let text = std::str::from_utf8(&bytes)
            .map_err(|err| DomainError::SchemaValidation(format!("non-UTF8 SSE chunk: {err}")))?;
        line_buf.push_str(text);

        while let Some(newline_idx) = line_buf.find('\n') {
            let line = line_buf[..newline_idx].to_string();
            line_buf.drain(..=newline_idx);

            if let Some(event) = parse_sse_line(&line)? {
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

    if !saw_done && !line_buf.trim().is_empty() {
        if let Some(SseEvent::Chunk(chunk)) = parse_sse_line(&line_buf)? {
            if let Some(choice) = chunk.choices.first() {
                if let Some(delta) = &choice.delta.content {
                    content_acc.push_str(delta);
                }
            }
        }
    }

    parse_assistant_suggestion_fail_closed(&content_acc)
}

pub(crate) async fn map_http_error(status: StatusCode, resp: reqwest::Response) -> DomainError {
    let body_text = resp.text().await.unwrap_or_default();
    let redacted = redact_pii_and_secrets(&body_text);

    if status == StatusCode::UNPROCESSABLE_ENTITY {
        if let Ok(err_dto) = serde_json::from_str::<ErrorResponse>(&body_text) {
            return DomainError::SchemaValidation(redact_pii_and_secrets(&err_dto.message));
        }
        return DomainError::SchemaValidation(format!("upstream 422 schema failure: {redacted}"));
    }

    if status == StatusCode::TOO_MANY_REQUESTS {
        return DomainError::PortError("upstream rate-limited (429 Too Many Requests)".to_string());
    }

    DomainError::PortError(format!("upstream HTTP {status}: {redacted}"))
}
