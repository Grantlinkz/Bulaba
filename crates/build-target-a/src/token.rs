//! Backend-signed `CapabilityTokenClaims` issuer and `TokenVerifier` (HMAC-SHA256).
//!
//! Signing keys remain strictly in backend memory (or Windows Credential Manager)
//! so WebView2/JS and untrusted AI payloads cannot forge or extend `Presenting.Auto`
//! TTL or `hwnd_allowlist`.

use ai_router::CredentialProvider;
use core_domain::policy::CapabilityTokenClaims;
use core_domain::ports::TokenVerifier;
use core_domain::DomainError;
use hmac::{Hmac, Mac};
use sha2::Sha256;

type HmacSha256 = Hmac<Sha256>;

/// Credential key name if an operator provisions a persistent signing secret in Credential Manager.
pub const CAPABILITY_SIGNING_KEY_NAME: &str = "capability_signing_key";

/// Default capability token TTL in milliseconds (30 seconds).
pub const DEFAULT_CAPABILITY_TTL_MS: u64 = 30_000;

/// Backend-only HMAC-SHA256 capability token issuer and [`TokenVerifier`].
#[derive(Clone)]
pub struct HmacCapabilityAuthority {
    signing_key: [u8; 32],
}

impl std::fmt::Debug for HmacCapabilityAuthority {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HmacCapabilityAuthority")
            .field("signing_key", &"<redacted>")
            .finish()
    }
}

impl HmacCapabilityAuthority {
    /// Initializes an authority with a fresh per-process CSPRNG signing key.
    pub fn new_ephemeral() -> Result<Self, DomainError> {
        let mut key = [0u8; 32];
        getrandom::getrandom(&mut key).map_err(|err| {
            DomainError::PortError(format!("CSPRNG failed for capability signing key: {err}"))
        })?;
        Ok(Self { signing_key: key })
    }

    /// Initializes from [`CredentialProvider`] if `CAPABILITY_SIGNING_KEY_NAME` is present,
    /// otherwise generates an ephemeral per-process CSPRNG key.
    pub fn from_credentials_or_ephemeral(
        credentials: &dyn CredentialProvider,
    ) -> Result<Self, DomainError> {
        if let Ok(Some(secret)) = credentials.get_secret(CAPABILITY_SIGNING_KEY_NAME) {
            let decoded = hex::decode(secret.trim()).ok();
            if let Some(bytes) = decoded {
                if bytes.len() == 32 {
                    let mut key = [0u8; 32];
                    key.copy_from_slice(&bytes);
                    return Ok(Self { signing_key: key });
                }
            }
        }
        Self::new_ephemeral()
    }

    /// Creates an authority with an explicit 32-byte key (tests only).
    #[cfg(test)]
    #[must_use]
    pub const fn from_test_key(signing_key: [u8; 32]) -> Self {
        Self { signing_key }
    }

    /// Mints and signs a `<payload_hex>.<hmac_sha256_hex>` capability token.
    pub fn mint_token(
        &self,
        session_id: &str,
        now_ms: u64,
        ttl_ms: u64,
        hwnd_allowlist: Vec<u64>,
    ) -> Result<String, DomainError> {
        if session_id.trim().is_empty() {
            return Err(DomainError::TokenVerification(
                "session_id must not be empty".to_string(),
            ));
        }
        if hwnd_allowlist.is_empty() {
            return Err(DomainError::TokenVerification(
                "hwnd_allowlist must not be empty".to_string(),
            ));
        }

        let mut nonce_bytes = [0u8; 16];
        getrandom::getrandom(&mut nonce_bytes).map_err(|err| {
            DomainError::PortError(format!("CSPRNG failed for capability nonce: {err}"))
        })?;

        let claims = CapabilityTokenClaims {
            session_id: session_id.to_string(),
            issued_at_ms: now_ms,
            expires_at_ms: now_ms.saturating_add(ttl_ms.max(1)),
            hwnd_allowlist,
            nonce: hex::encode(nonce_bytes),
        };

        let payload_json = serde_json::to_vec(&claims).map_err(|err| {
            DomainError::TokenVerification(format!("failed to serialize claims: {err}"))
        })?;

        let mut mac = HmacSha256::new_from_slice(&self.signing_key)
            .map_err(|err| DomainError::TokenVerification(format!("HMAC init failed: {err}")))?;
        mac.update(&payload_json);
        let signature = mac.finalize().into_bytes();

        Ok(format!(
            "{}.{}",
            hex::encode(payload_json),
            hex::encode(signature)
        ))
    }
}

impl TokenVerifier for HmacCapabilityAuthority {
    fn verify(&self, raw_token: &str, now_ms: u64) -> Result<CapabilityTokenClaims, DomainError> {
        let Some((payload_hex, sig_hex)) = raw_token.trim().split_once('.') else {
            return Err(DomainError::TokenVerification(
                "malformed capability token format".to_string(),
            ));
        };

        let payload_bytes = hex::decode(payload_hex).map_err(|_| {
            DomainError::TokenVerification("invalid capability token payload encoding".to_string())
        })?;
        let sig_bytes = hex::decode(sig_hex).map_err(|_| {
            DomainError::TokenVerification(
                "invalid capability token signature encoding".to_string(),
            )
        })?;

        let mut mac = HmacSha256::new_from_slice(&self.signing_key)
            .map_err(|err| DomainError::TokenVerification(format!("HMAC init failed: {err}")))?;
        mac.update(&payload_bytes);
        mac.verify_slice(&sig_bytes).map_err(|_| {
            DomainError::TokenVerification("capability token signature mismatch".to_string())
        })?;

        let claims: CapabilityTokenClaims =
            serde_json::from_slice(&payload_bytes).map_err(|err| {
                DomainError::TokenVerification(format!("invalid capability claims JSON: {err}"))
            })?;

        if claims.issued_at_ms > claims.expires_at_ms {
            return Err(DomainError::TokenVerification(
                "capability token issued_at_ms exceeds expires_at_ms".to_string(),
            ));
        }
        if claims.expires_at_ms <= now_ms {
            return Err(DomainError::TokenVerification(
                "capability token has expired".to_string(),
            ));
        }
        if claims.hwnd_allowlist.is_empty() {
            return Err(DomainError::TokenVerification(
                "capability token hwnd_allowlist must not be empty".to_string(),
            ));
        }

        Ok(claims)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mint_and_verify_roundtrip_and_rejects_tampering() {
        let authority = HmacCapabilityAuthority::from_test_key([0x42; 32]);
        let token = authority
            .mint_token("sess-1", 1_000, 5_000, vec![0x1234])
            .expect("mint token");

        let claims = authority.verify(&token, 2_000).expect("valid token");
        assert_eq!(claims.session_id, "sess-1");
        assert_eq!(claims.hwnd_allowlist, vec![0x1234]);

        // Expired token rejected
        assert!(matches!(
            authority.verify(&token, 6_000),
            Err(DomainError::TokenVerification(_))
        ));

        // Tampered token rejected
        let mut tampered = token.clone();
        let last = tampered.pop().expect("non-empty token");
        tampered.push(if last == '0' { '1' } else { '0' });
        assert!(matches!(
            authority.verify(&tampered, 2_000),
            Err(DomainError::TokenVerification(_))
        ));
    }
}
