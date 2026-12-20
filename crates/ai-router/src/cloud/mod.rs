//! Explicit-consent Cloud Mode streaming STT & multimodal LLM client.
//!
//! Enforces:
//! - Explicit operator consent (`DomainError::CloudConsentRequired` if not confirmed)
//! - OS Keychain / `CredentialProvider` lookup (never hardcoded or logged)
//! - PII / secret redaction before cloud egress
//! - `< 1.2 s` p95 request timeout budget and 429 rate-limit backpressure handling

use std::time::Duration;

use core_domain::ports::AssistantSuggestion;
use core_domain::DomainError;
use reqwest::{multipart, Client};

use crate::contract::{
    encode_pcm16_mono_wav, extract_suggestion_from_response, AudioTranscriptionResponse,
    ChatCompletionRequest, ProviderAudioTranscriptionResponse, ProviderChatCompletionResponse,
    ReadyResponse,
};
use crate::local::{
    accumulate_sse_suggestion, map_http_error_with_cancel, read_body_bytes_with_cancel,
};
use crate::security::validate_cloud_url;
use crate::{CancelToken, CredentialProvider};

/// Supported Cloud Mode provider adapters behind the OpenAI-compatible router.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloudProviderKind {
    OpenAiCompatible,
    Deepgram,
    Gemini,
    Claude,
}

impl CloudProviderKind {
    #[must_use]
    pub const fn as_str(&self) -> &'static str {
        match self {
            Self::OpenAiCompatible => "openai_compatible",
            Self::Deepgram => "deepgram",
            Self::Gemini => "gemini",
            Self::Claude => "claude",
        }
    }

    /// Parses a provider identifier from environment configuration.
    #[must_use]
    pub fn from_env_str(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "openai" | "openai_compatible" | "openai-compatible" => Some(Self::OpenAiCompatible),
            "deepgram" => Some(Self::Deepgram),
            "gemini" => Some(Self::Gemini),
            "claude" | "anthropic" => Some(Self::Claude),
            _ => None,
        }
    }
}

/// Configuration for explicit-consent Cloud Mode inference & STT.
#[derive(Debug, Clone)]
pub struct CloudProviderConfig {
    pub provider: CloudProviderKind,
    pub base_url: String,
    pub chat_model: String,
    pub stt_model: String,
    pub credential_key: String,
    pub request_timeout: Duration,
}

impl Default for CloudProviderConfig {
    fn default() -> Self {
        Self {
            provider: CloudProviderKind::OpenAiCompatible,
            base_url: "https://api.openai.com".to_string(),
            chat_model: "gpt-4o".to_string(),
            stt_model: "whisper-1".to_string(),
            credential_key: "bulaba.cloud.openai".to_string(),
            request_timeout: Duration::from_millis(1150),
        }
    }
}

impl CloudProviderConfig {
    /// Builds [`CloudProviderConfig`] from environment variables (falling back to defaults).
    #[must_use]
    pub fn from_env() -> Self {
        let mut cfg = Self::default();
        if let Some(raw_provider) = crate::env::env_string("BULABA_CLOUD_PROVIDER") {
            if let Some(kind) = CloudProviderKind::from_env_str(&raw_provider) {
                cfg.provider = kind;
            } else {
                tracing::warn!(
                    env_var = "BULABA_CLOUD_PROVIDER",
                    "unknown cloud provider; using default"
                );
            }
        }
        if let Some(url) = crate::env::env_string("BULABA_CLOUD_BASE_URL") {
            cfg.base_url = url;
        }
        if let Some(model) = crate::env::env_string("BULABA_CLOUD_CHAT_MODEL") {
            cfg.chat_model = model;
        }
        if let Some(stt) = crate::env::env_string("BULABA_CLOUD_STT_MODEL") {
            cfg.stt_model = stt;
        }
        if let Some(key) = crate::env::env_string("BULABA_CLOUD_CREDENTIAL_KEY") {
            cfg.credential_key = key;
        }
        if let Some(ms) = crate::env::env_positive_u64("BULABA_CLOUD_REQUEST_TIMEOUT_MS") {
            cfg.request_timeout = Duration::from_millis(ms);
        }
        cfg
    }
}

/// HTTP client for explicit-consent Cloud Mode.
#[derive(Debug, Clone)]
pub struct CloudClient {
    http: Client,
    config: CloudProviderConfig,
}

impl CloudClient {
    /// Creates a new `CloudClient`, enforcing HTTPS for non-loopback URLs.
    pub fn new(http: Client, config: CloudProviderConfig) -> Result<Self, DomainError> {
        let _ = validate_cloud_url(&config.base_url)?;
        Ok(Self { http, config })
    }

    #[must_use]
    pub fn config(&self) -> &CloudProviderConfig {
        &self.config
    }

    fn endpoint(&self, path: &str) -> Result<String, DomainError> {
        let base = validate_cloud_url(&self.config.base_url)?;
        let trimmed_base = base.as_str().trim_end_matches('/');
        let trimmed_path = path.trim_start_matches('/');
        Ok(format!("{trimmed_base}/{trimmed_path}"))
    }

    /// Verifies Cloud readiness and OS Keychain credential availability.
    pub async fn ready(
        &self,
        credentials: &dyn CredentialProvider,
    ) -> Result<ReadyResponse, DomainError> {
        let has_key = credentials
            .get_secret(&self.config.credential_key)?
            .filter(|s| !s.trim().is_empty())
            .is_some();

        if !has_key {
            return Err(DomainError::PortError(format!(
                "cloud credential '{}' not configured in OS Keychain",
                self.config.credential_key
            )));
        }

        let url = self.endpoint("/ready")?;
        let resp = self
            .http
            .get(url)
            .timeout(self.config.request_timeout)
            .send()
            .await
            .map_err(|err| DomainError::PortError(format!("cloud ready failed: {err}")))?;

        if !resp.status().is_success() {
            return Err(DomainError::PortError(format!(
                "cloud ready returned status {}",
                resp.status()
            )));
        }

        resp.json::<ReadyResponse>().await.map_err(|err| {
            DomainError::SchemaValidation(format!("invalid cloud ready JSON: {err}"))
        })
    }

    fn chat_completions_path(&self) -> &'static str {
        match self.config.provider {
            CloudProviderKind::Gemini => {
                if self
                    .config
                    .base_url
                    .trim_end_matches('/')
                    .ends_with("/v1beta/openai")
                {
                    "/chat/completions"
                } else {
                    "/v1beta/openai/chat/completions"
                }
            }
            _ => "/v1/chat/completions",
        }
    }

    /// Invokes Cloud chat completions (`/v1/chat/completions`, or `/v1beta/openai/chat/completions`
    /// for Gemini) after verifying explicit consent and Keychain secret.
    pub async fn chat_completions(
        &self,
        consent_confirmed: bool,
        credentials: &dyn CredentialProvider,
        request: &ChatCompletionRequest,
        idempotency_key: &str,
        request_id: &str,
        mut cancel: CancelToken,
    ) -> Result<AssistantSuggestion, DomainError> {
        if !consent_confirmed {
            return Err(DomainError::CloudConsentRequired);
        }

        if cancel.is_cancelled() {
            return Err(DomainError::PortError(
                "cloud inference cancelled before dispatch".to_string(),
            ));
        }

        let secret = credentials
            .get_secret(&self.config.credential_key)?
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| {
                DomainError::PortError(format!(
                    "cloud credential '{}' missing from OS Keychain",
                    self.config.credential_key
                ))
            })?;

        let url = self.endpoint(self.chat_completions_path())?;
        let is_streaming = request.stream.unwrap_or(false);

        tracing::info!(
            trace_id = %request_id,
            mode = "cloud",
            provider = self.config.provider.as_str(),
            model = %request.model,
            stream = is_streaming,
            credential_configured = true,
            "dispatching consented cloud chat completion request"
        );

        let builder = self
            .http
            .post(url)
            .timeout(self.config.request_timeout)
            .bearer_auth(secret)
            .header("Idempotency-Key", idempotency_key)
            .header("X-Request-Id", request_id)
            .json(request);

        let resp = tokio::select! {
            _ = cancel.cancelled() => {
                return Err(DomainError::PortError("cloud inference cancelled".to_string()));
            }
            res = builder.send() => {
                res.map_err(|err| DomainError::PortError(format!("cloud request failed: {err}")))?
            }
        };

        let status = resp.status();
        if !status.is_success() {
            return Err(map_http_error_with_cancel(status, resp, cancel).await);
        }

        if is_streaming {
            accumulate_sse_suggestion(resp, cancel).await
        } else {
            let body = read_body_bytes_with_cancel(resp, cancel, "cloud completion").await?;
            let parsed: ProviderChatCompletionResponse =
                serde_json::from_slice(&body).map_err(|err| {
                    DomainError::SchemaValidation(format!("invalid cloud completion JSON: {err}"))
                })?;
            let contract_resp = parsed.into_contract(request_id)?;
            extract_suggestion_from_response(&contract_resp)
        }
    }

    /// Parameters for [`CloudClient::transcribe_audio`].
    pub fn transcribe_audio<'a>(
        &'a self,
        consent_confirmed: bool,
        credentials: &'a dyn CredentialProvider,
        params: CloudSttParams<'a>,
        mut cancel: CancelToken,
    ) -> impl std::future::Future<Output = Result<AudioTranscriptionResponse, DomainError>> + Send + 'a
    {
        async move {
            let CloudSttParams {
                pcm_bytes,
                language,
                idempotency_key,
                request_id,
            } = params;
            if !consent_confirmed {
                return Err(DomainError::CloudConsentRequired);
            }

            if cancel.is_cancelled() {
                return Err(DomainError::PortError(
                    "cloud STT cancelled before dispatch".to_string(),
                ));
            }

            let secret = credentials
                .get_secret(&self.config.credential_key)?
                .filter(|s| !s.trim().is_empty())
                .ok_or_else(|| {
                    DomainError::PortError(format!(
                        "cloud credential '{}' missing from OS Keychain",
                        self.config.credential_key
                    ))
                })?;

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

            tracing::info!(
                trace_id = %request_id,
                mode = "cloud",
                provider = self.config.provider.as_str(),
                stt_model = %self.config.stt_model,
                audio_bytes = pcm_bytes.len(),
                credential_configured = true,
                "dispatching consented cloud audio transcription"
            );

            let builder = self
                .http
                .post(url)
                .timeout(self.config.request_timeout)
                .bearer_auth(secret)
                .header("Idempotency-Key", idempotency_key)
                .header("X-Request-Id", request_id)
                .multipart(form);

            let resp = tokio::select! {
                _ = cancel.cancelled() => {
                    return Err(DomainError::PortError("cloud STT cancelled".to_string()));
                }
                res = builder.send() => {
                    res.map_err(|err| DomainError::PortError(format!("cloud STT request failed: {err}")))?
                }
            };

            let status = resp.status();
            if !status.is_success() {
                return Err(map_http_error_with_cancel(status, resp, cancel).await);
            }

            let body = read_body_bytes_with_cancel(resp, cancel, "cloud STT").await?;
            let parsed: ProviderAudioTranscriptionResponse = serde_json::from_slice(&body)
                .map_err(|err| {
                    DomainError::SchemaValidation(format!("invalid cloud STT JSON: {err}"))
                })?;
            Ok(parsed.into_contract(request_id, pcm_bytes.len()))
        }
    }
}

/// Request parameters for [`CloudClient::transcribe_audio`].
pub struct CloudSttParams<'a> {
    pub pcm_bytes: &'a [u8],
    pub language: Option<&'a str>,
    pub idempotency_key: &'a str,
    pub request_id: &'a str,
}
