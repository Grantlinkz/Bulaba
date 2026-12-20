//! Minimal, zero-dependency `.env` loader and typed environment variable helpers.
//!
//! Follows 12-Factor precedence: process environment variables already set in the
//! shell always take precedence over values in `.env`. Neither `.env` values nor
//! secret keys are ever logged.

use std::fs;
use std::path::{Path, PathBuf};

/// Searches from the current working directory up through ancestor directories
/// for a `.env` file and applies any unset variables to the process environment.
///
/// Returns `Some(path)` if a `.env` file was found and parsed, or `None` otherwise.
pub fn load_dotenv() -> Option<PathBuf> {
    let cwd = std::env::current_dir().ok()?;
    let path = find_dotenv_upwards(&cwd)?;
    match load_dotenv_from_path(&path) {
        Ok(_) => Some(path),
        Err(err) => {
            tracing::warn!(error = %err, "failed to read .env file; continuing with process environment");
            None
        }
    }
}

/// Loads variables from an explicit `.env` file path without overriding
/// variables already present in the process environment.
pub fn load_dotenv_from_path(path: &Path) -> Result<usize, std::io::Error> {
    let contents = fs::read_to_string(path)?;
    let pairs = parse_dotenv(&contents);
    let mut applied = 0usize;

    for (key, value) in pairs {
        if std::env::var_os(&key).is_none() {
            std::env::set_var(&key, &value);
            applied += 1;
        }
    }

    Ok(applied)
}

/// Walks upward from `start_dir` to find the nearest `.env` file.
#[must_use]
pub fn find_dotenv_upwards(start_dir: &Path) -> Option<PathBuf> {
    let mut dir = Some(start_dir);
    while let Some(current) = dir {
        let candidate = current.join(".env");
        if candidate.is_file() {
            return Some(candidate);
        }
        dir = current.parent();
    }
    None
}

/// Parses `.env` file contents into `(KEY, VALUE)` pairs.
#[must_use]
pub fn parse_dotenv(input: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let stripped_bom = input.strip_prefix('\u{feff}').unwrap_or(input);

    for raw_line in stripped_bom.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        let line = line
            .strip_prefix("export ")
            .map(str::trim_start)
            .unwrap_or(line);

        let Some((raw_key, raw_val)) = line.split_once('=') else {
            continue;
        };

        let key = raw_key.trim();
        if key.is_empty() || key.contains(char::is_whitespace) {
            continue;
        }

        let value = parse_dotenv_value(raw_val.trim());
        out.push((key.to_string(), value));
    }

    out
}

fn parse_dotenv_value(raw: &str) -> String {
    if raw.len() >= 2 && raw.starts_with('"') && raw.ends_with('"') {
        let inner = &raw[1..raw.len() - 1];
        return unescape_double_quoted(inner);
    }

    if raw.len() >= 2 && raw.starts_with('\'') && raw.ends_with('\'') {
        return raw[1..raw.len() - 1].to_string();
    }

    // Unquoted value: strip inline `#` comment when preceded by whitespace.
    let mut end = raw.len();
    let mut prev_ws = false;
    for (idx, ch) in raw.char_indices() {
        if ch == '#' && prev_ws {
            end = idx;
            break;
        }
        prev_ws = ch.is_whitespace();
    }

    raw[..end].trim().to_string()
}

fn unescape_double_quoted(inner: &str) -> String {
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(ch) = chars.next() {
        if ch == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('"') => out.push('"'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(ch);
        }
    }
    out
}

/// Reads a non-empty trimmed environment variable.
#[must_use]
pub fn env_string(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// Reads a boolean environment variable (`true/1/yes/on` vs `false/0/no/off`).
#[must_use]
pub fn env_bool(key: &str) -> Option<bool> {
    let raw = env_string(key)?;
    match raw.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => {
            tracing::warn!(
                env_var = key,
                "invalid boolean environment variable; using default"
            );
            None
        }
    }
}

/// Reads a positive `u64` environment variable (`> 0`).
#[must_use]
pub fn env_positive_u64(key: &str) -> Option<u64> {
    let raw = env_string(key)?;
    match raw.parse::<u64>() {
        Ok(val) if val > 0 => Some(val),
        _ => {
            tracing::warn!(
                env_var = key,
                "invalid positive integer environment variable; using default"
            );
            None
        }
    }
}

/// Reads a positive `usize` environment variable (`> 0`).
#[must_use]
pub fn env_positive_usize(key: &str) -> Option<usize> {
    let raw = env_string(key)?;
    match raw.parse::<usize>() {
        Ok(val) if val > 0 => Some(val),
        _ => {
            tracing::warn!(
                env_var = key,
                "invalid positive usize environment variable; using default"
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_comments_quotes_exports_and_inline_comments() {
        let input = "\u{feff}\
# Comment line
RUST_LOG=debug
export BULABA_LOCAL_BASE_URL=\"http://127.0.0.1:11435\"
BULABA_LOCAL_CHAT_MODEL='qwen2.5-vl'
BULABA_CLOUD_ENABLED=false # inline comment
EMPTY_VAL=
INVALID LINE WITHOUT EQUALS
";
        let pairs = parse_dotenv(input);
        assert_eq!(
            pairs,
            vec![
                ("RUST_LOG".to_string(), "debug".to_string()),
                (
                    "BULABA_LOCAL_BASE_URL".to_string(),
                    "http://127.0.0.1:11435".to_string()
                ),
                (
                    "BULABA_LOCAL_CHAT_MODEL".to_string(),
                    "qwen2.5-vl".to_string()
                ),
                ("BULABA_CLOUD_ENABLED".to_string(), "false".to_string()),
                ("EMPTY_VAL".to_string(), String::new()),
            ]
        );
    }

    #[test]
    fn load_dotenv_from_path_respects_existing_process_env() {
        let dir = std::env::temp_dir().join("bulaba_dotenv_test");
        let _ = fs::create_dir_all(&dir);
        let env_path = dir.join(".env");
        fs::write(
            &env_path,
            "BULABA_TEST_EXISTING=from_file\nBULABA_TEST_NEW=from_file_new\n",
        )
        .unwrap();

        std::env::set_var("BULABA_TEST_EXISTING", "from_process");
        std::env::remove_var("BULABA_TEST_NEW");

        let applied = load_dotenv_from_path(&env_path).unwrap();
        assert_eq!(applied, 1);
        assert_eq!(
            std::env::var("BULABA_TEST_EXISTING").unwrap(),
            "from_process"
        );
        assert_eq!(std::env::var("BULABA_TEST_NEW").unwrap(), "from_file_new");

        std::env::remove_var("BULABA_TEST_EXISTING");
        std::env::remove_var("BULABA_TEST_NEW");
        let _ = fs::remove_file(&env_path);
        let _ = fs::remove_dir(&dir);
    }
}
