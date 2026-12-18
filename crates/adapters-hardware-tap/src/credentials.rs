//! Companion-device credential provider implementing [`ai_router::CredentialProvider`].
//!
//! On Windows, reads Cloud Mode API keys from Windows Credential Manager (`CredReadW`)
//! using `Win32_Security_Credentials` only (never `Win32_UI_WindowsAndMessaging`).
//! On non-Windows companion devices, provides a portable fail-closed fallback.

use ai_router::CredentialProvider;
use core_domain::DomainError;

/// Prefix for Bulaba credentials in Windows Credential Manager.
pub const DEFAULT_CREDENTIAL_PREFIX: &str = "Bulaba/";

/// Reads Cloud Mode API keys from the companion OS credential store.
#[derive(Debug, Clone)]
pub struct HardwareCredentialProvider {
    target_prefix: String,
}

impl Default for HardwareCredentialProvider {
    fn default() -> Self {
        Self::new(DEFAULT_CREDENTIAL_PREFIX)
    }
}

impl HardwareCredentialProvider {
    /// Creates a provider that looks up `<target_prefix><key>` in the OS credential store.
    #[must_use]
    pub fn new(target_prefix: impl Into<String>) -> Self {
        Self {
            target_prefix: target_prefix.into(),
        }
    }

    /// Formats the full credential target name for `key`.
    #[must_use]
    pub fn target_name(&self, key: &str) -> String {
        if key.starts_with(&self.target_prefix) {
            key.to_string()
        } else {
            format!("{}{}", self.target_prefix, key)
        }
    }
}

/// Explicit provisioning encoding for a Credential Manager `CredentialBlob`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CredentialBlobEncoding {
    /// Standard Windows Credential Manager UTF-16LE encoding (with optional trailing NULs).
    Utf16Le,
    /// Explicit UTF-8 encoding (with or without `utf8:` prefix / UTF-8 BOM).
    Utf8,
}

/// Prefix marker for explicit UTF-8 credential blobs.
pub const UTF8_CREDENTIAL_BLOB_PREFIX: &[u8] = b"utf8:";

/// Decodes a Windows Credential Manager `CredentialBlob` according to the explicit encoding
/// contract (`utf8:` prefix or UTF-8 BOM -> UTF-8; otherwise UTF-16LE per Windows Credential
/// Manager provisioning) without logging it.
pub fn decode_credential_blob(bytes: &[u8]) -> Result<String, DomainError> {
    if bytes.is_empty() {
        return Ok(String::new());
    }

    if let Some(rest) = bytes.strip_prefix(UTF8_CREDENTIAL_BLOB_PREFIX) {
        return decode_credential_blob_with_encoding(rest, CredentialBlobEncoding::Utf8);
    }

    if let Some(rest) = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]) {
        return decode_credential_blob_with_encoding(rest, CredentialBlobEncoding::Utf8);
    }

    decode_credential_blob_with_encoding(bytes, CredentialBlobEncoding::Utf16Le)
}

/// Decodes a `CredentialBlob` using the caller-specified [`CredentialBlobEncoding`].
pub fn decode_credential_blob_with_encoding(
    bytes: &[u8],
    encoding: CredentialBlobEncoding,
) -> Result<String, DomainError> {
    if bytes.is_empty() {
        return Ok(String::new());
    }

    match encoding {
        CredentialBlobEncoding::Utf8 => {
            let utf8 = std::str::from_utf8(bytes)
                .map_err(|_| DomainError::PortError("invalid UTF-8 credential blob".to_string()))?;
            if utf8.contains('\0') {
                return Err(DomainError::PortError(
                    "UTF-8 credential blob must not contain interior NULs".to_string(),
                ));
            }
            Ok(utf8.to_string())
        }
        CredentialBlobEncoding::Utf16Le => {
            if !bytes.len().is_multiple_of(2) {
                return Err(DomainError::PortError(
                    "UTF-16LE credential blob has odd byte length".to_string(),
                ));
            }
            let (chunks, _) = bytes.as_chunks::<2>();
            let units: Vec<u16> = chunks
                .iter()
                .map(|&[lo, hi]| u16::from_le_bytes([lo, hi]))
                .collect();
            let decoded = String::from_utf16(&units).map_err(|_| {
                DomainError::PortError("invalid UTF-16 credential blob".to_string())
            })?;
            Ok(decoded
                .trim_start_matches('\u{FEFF}')
                .trim_end_matches('\0')
                .to_string())
        }
    }
}

#[cfg(windows)]
impl CredentialProvider for HardwareCredentialProvider {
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
impl CredentialProvider for HardwareCredentialProvider {
    fn get_secret(&self, _key: &str) -> Result<Option<String>, DomainError> {
        Ok(None)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn target_name_applies_prefix_idempotently() {
        let provider = HardwareCredentialProvider::default();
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
    fn decode_credential_blob_respects_contract_and_handles_ambiguous_utf16le() {
        assert_eq!(
            decode_credential_blob(b"utf8:companion-secret").unwrap(),
            "companion-secret"
        );
        assert_eq!(
            decode_credential_blob_with_encoding(b"companion-secret", CredentialBlobEncoding::Utf8)
                .unwrap(),
            "companion-secret"
        );

        let utf16: Vec<u8> = "sk-test"
            .encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect();
        assert_eq!(decode_credential_blob(&utf16).unwrap(), "sk-test");

        // U+4142 in UTF-16LE is [0x42, 0x41], which is also valid NUL-free UTF-8 ("BA").
        let ambiguous_utf16le = [0x42u8, 0x41u8];
        assert_eq!(
            decode_credential_blob(&ambiguous_utf16le).unwrap(),
            "\u{4142}"
        );
        assert_eq!(decode_credential_blob(&[]).unwrap(), "");
    }

    #[test]
    fn empty_key_returns_none_without_error() {
        let provider = HardwareCredentialProvider::default();
        assert_eq!(provider.get_secret("   ").unwrap(), None);
    }
}
