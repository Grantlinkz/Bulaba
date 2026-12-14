//! Windows Credential Manager (`CredReadW`) implementation of [`ai_router::CredentialProvider`].
//!
//! Secrets retrieved from Windows Credential Manager are never logged or written to disk.

use ai_router::CredentialProvider;
use core_domain::DomainError;

/// Prefix for Bulaba credentials in Windows Credential Manager.
pub const DEFAULT_CREDENTIAL_PREFIX: &str = "Bulaba/";

/// Reads Cloud Mode API keys from Windows Credential Manager (`CredReadW`).
#[derive(Debug, Clone)]
pub struct WindowsCredentialProvider {
    target_prefix: String,
}

impl Default for WindowsCredentialProvider {
    fn default() -> Self {
        Self::new(DEFAULT_CREDENTIAL_PREFIX)
    }
}

impl WindowsCredentialProvider {
    /// Creates a provider that looks up `<target_prefix><key>` in Windows Credential Manager.
    #[must_use]
    pub fn new(target_prefix: impl Into<String>) -> Self {
        Self {
            target_prefix: target_prefix.into(),
        }
    }

    /// Formats the full Credential Manager target name for `key`.
    #[must_use]
    pub fn target_name(&self, key: &str) -> String {
        if key.starts_with(&self.target_prefix) {
            key.to_string()
        } else {
            format!("{}{}", self.target_prefix, key)
        }
    }
}

/// Decodes a Windows Credential Manager `CredentialBlob` (UTF-8 or UTF-16LE) without logging it.
pub fn decode_credential_blob(bytes: &[u8]) -> Result<String, DomainError> {
    if bytes.is_empty() {
        return Ok(String::new());
    }

    // Windows Credential Manager UI stores UTF-16LE (often with odd zero bytes for ASCII);
    // programmatic UTF-8 writers store UTF-8 without interior NULs.
    if let Ok(utf8) = std::str::from_utf8(bytes) {
        if !utf8.contains('\0') {
            return Ok(utf8.to_string());
        }
    }

    if bytes.len() % 2 == 0 {
        let units: Vec<u16> = bytes
            .chunks_exact(2)
            .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
            .collect();
        let decoded = String::from_utf16(&units)
            .map_err(|_| DomainError::PortError("invalid UTF-16 credential blob".to_string()))?;
        return Ok(decoded.trim_end_matches('\0').to_string());
    }

    Err(DomainError::PortError(
        "credential blob is neither valid UTF-8 nor UTF-16LE".to_string(),
    ))
}

#[cfg(windows)]
impl CredentialProvider for WindowsCredentialProvider {
    fn get_secret(&self, key: &str) -> Result<Option<String>, DomainError> {
        use std::ffi::c_void;
        use windows::core::{HRESULT, PCWSTR};
        use windows::Win32::Security::Credentials::{
            CredFree, CredReadW, CREDENTIALW, CRED_TYPE_GENERIC,
        };

        const ERROR_NOT_FOUND_WIN32: u32 = 1168;

        if key.trim().is_empty() {
            return Ok(None);
        }

        let target = self.target_name(key);
        let wide_target: Vec<u16> = target.encode_utf16().chain(std::iter::once(0)).collect();
        let mut cred_ptr: *mut CREDENTIALW = std::ptr::null_mut();

        // SAFETY: `wide_target` is NUL-terminated for the duration of `CredReadW`;
        // `cred_ptr` is freed via `CredFree` on success.
        let result = unsafe {
            CredReadW(
                PCWSTR(wide_target.as_ptr()),
                CRED_TYPE_GENERIC,
                0,
                &mut cred_ptr,
            )
        };

        if let Err(err) = result {
            if err.code() == HRESULT::from_win32(ERROR_NOT_FOUND_WIN32) {
                return Ok(None);
            }
            return Err(DomainError::PortError(format!(
                "CredReadW failed for target '{}': {}",
                target,
                err.code()
            )));
        }

        if cred_ptr.is_null() {
            return Ok(None);
        }

        // SAFETY: `cred_ptr` is non-null and initialized by `CredReadW`, freed below.
        let decoded = unsafe {
            let cred = &*cred_ptr;
            let slice = if cred.CredentialBlob.is_null() || cred.CredentialBlobSize == 0 {
                &[]
            } else {
                std::slice::from_raw_parts(cred.CredentialBlob, cred.CredentialBlobSize as usize)
            };
            let res = decode_credential_blob(slice);
            CredFree(cred_ptr.cast::<c_void>());
            res
        }?;

        if decoded.is_empty() {
            Ok(None)
        } else {
            Ok(Some(decoded))
        }
    }
}

#[cfg(not(windows))]
impl CredentialProvider for WindowsCredentialProvider {
    fn get_secret(&self, _key: &str) -> Result<Option<String>, DomainError> {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_name_applies_prefix_idempotently() {
        let provider = WindowsCredentialProvider::default();
        assert_eq!(
            provider.target_name("openai_api_key"),
            "Bulaba/openai_api_key"
        );
        assert_eq!(
            provider.target_name("Bulaba/openai_api_key"),
            "Bulaba/openai_api_key"
        );
    }

    #[test]
    fn decode_credential_blob_supports_utf8_and_utf16le() {
        assert_eq!(
            decode_credential_blob(b"sk-test-123").expect("utf8"),
            "sk-test-123"
        );

        let utf16: Vec<u8> = "sk-utf16\0"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(decode_credential_blob(&utf16).expect("utf16"), "sk-utf16");
        assert_eq!(decode_credential_blob(&[]).expect("empty"), "");
    }
}
