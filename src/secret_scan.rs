//! Conservative, content-only checks for shared configuration files.
//!
//! `link` refuses a source whose text looks credential-bearing so a persistent
//! link does not silently expose new credentials; `diff` re-runs the same
//! detector on existing links and ordinary shared paths. Only a rule name is
//! reported, never the matched value or file contents.

use std::fs;
use std::io::Read;
use std::path::Path;

pub(crate) const MAX_SCAN_BYTES: u64 = 4 * 1024 * 1024;

fn is_ident(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_'
}

fn has_key_assignment(text: &str, key: &str) -> bool {
    let hay = text.to_ascii_lowercase();
    let needle = key.to_ascii_lowercase();
    let bytes = hay.as_bytes();
    let mut start = 0;
    while start < hay.len() {
        let Some(offset) = hay[start..].find(needle.as_str()) else {
            break;
        };
        let index = start + offset;
        let before_ok = index == 0 || !is_ident(bytes[index - 1]);
        let mut after = index + needle.len();
        if before_ok && after <= bytes.len() {
            // JSON/TOML keys may close their quote before the separator.
            if after < bytes.len() && (bytes[after] == b'"' || bytes[after] == b'\'') {
                after += 1;
            }
            while after < bytes.len() && bytes[after].is_ascii_whitespace() {
                after += 1;
            }
            if after < bytes.len() && (bytes[after] == b':' || bytes[after] == b'=') {
                return true;
            }
        }
        start = index + 1;
    }
    false
}

fn has_token_prefix(text: &str, prefix: &str) -> bool {
    let bytes = text.as_bytes();
    let needle = prefix.as_bytes();
    let mut start = 0;
    while start < text.len() {
        let Some(offset) = text[start..].find(prefix) else {
            break;
        };
        let index = start + offset;
        let before_ok = index == 0 || !is_ident(bytes[index - 1]);
        let after = index + needle.len();
        let after_ok = after < bytes.len()
            && (bytes[after].is_ascii_alphanumeric() || bytes[after] == b'_');
        if before_ok && after_ok {
            return true;
        }
        start = index + 1;
    }
    false
}

fn has_mcp_server(text: &str) -> bool {
    text.contains("mcpServers")
        && (has_key_assignment(text, "env") || has_key_assignment(text, "command"))
}

/// Returns the conservative rule name that matched, or `None`.
pub(crate) fn detect_rule(text: &str) -> Option<&'static str> {
    for key in [
        "ANTHROPIC_API_KEY",
        "OPENAI_API_KEY",
        "GITHUB_TOKEN",
        "apiKey",
        "api_key",
        "authorization",
        "password",
        "secret",
        "token",
    ] {
        if has_key_assignment(text, key) {
            return Some(key);
        }
    }
    if has_token_prefix(text, "ghp_") {
        return Some("ghp_");
    }
    if has_token_prefix(text, "sk-") {
        return Some("sk-");
    }
    if has_mcp_server(text) {
        return Some("mcpServers");
    }
    None
}

/// Reads a bounded regular file without following a leaf link or reparse
/// point, verifying the opened identity before returning UTF-8 text.
pub(crate) fn read_text_for_scan(path: &Path) -> Option<String> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_SCAN_BYTES {
        return None;
    }
    let expected = crate::config_unlink::regular_identity(path)?;
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        const O_NOFOLLOW: i32 = 0x20000;
        const O_NONBLOCK: i32 = 0x800;
        options.custom_flags(O_NOFOLLOW | O_NONBLOCK);
    }
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::OpenOptionsExt;
        const O_NOFOLLOW: i32 = 0x100;
        const O_NONBLOCK: i32 = 0x4;
        options.custom_flags(O_NOFOLLOW | O_NONBLOCK);
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        use windows::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
        options.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0);
    }
    let mut file = options.open(path).ok()?;
    let opened = file.metadata().ok()?;
    if !opened.is_file() || crate::config_unlink::redirected(&opened) {
        return None;
    }
    #[cfg(unix)]
    let identity = {
        use std::os::unix::fs::MetadataExt;
        Some((opened.dev(), opened.ino(), 0))
    };
    #[cfg(windows)]
    let identity = crate::config_unlink::windows_file_identity(&file);
    #[cfg(not(any(unix, windows)))]
    let identity = Some(expected);
    if identity != Some(expected) {
        return None;
    }
    let mut bytes = Vec::new();
    (&mut file)
        .take(MAX_SCAN_BYTES + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > MAX_SCAN_BYTES {
        return None;
    }
    let after = file.metadata().ok()?;
    if after.len() != opened.len()
        || after.modified().ok() != opened.modified().ok()
        || crate::config_unlink::regular_identity(path) != Some(expected)
    {
        return None;
    }
    String::from_utf8(bytes).ok()
}
