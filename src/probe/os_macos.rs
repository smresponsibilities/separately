use super::fingerprint::{
    file_contains_any, plist_array_strings_after_key, plist_string_after_key,
};
use crate::Failure;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

pub fn preflight() -> Result<(), Failure> {
    Ok(())
}

fn find_on_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .map(|dir| dir.join(name))
        .find(|path| path.is_file())
}

pub fn doctor_probe_env(lines: &mut Vec<String>) -> bool {
    if let Some(codesign) = find_on_path("codesign") {
        lines.push(format!("ok   probe codesign: {}", codesign.display()));
        false
    } else {
        lines.push(
            "fail probe codesign: not found on PATH (hint: install Xcode command-line tools)"
                .to_string(),
        );
        true
    }
}

pub struct MacOsProbe {
    pub bundle_id: Option<String>,
    prefs_path: Option<PathBuf>,
    before: Option<(u64, u128)>,
    pub warnings: Vec<String>,
}

pub struct MacOsOutcome {
    pub status: String,
    pub leak: Option<(String, u64)>,
}

fn bundle_root(binary: &Path) -> Option<PathBuf> {
    for ancestor in binary.ancestors() {
        if ancestor
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
            && ancestor.is_dir()
        {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

pub fn parse_bundle_identifier(plist: &str) -> Option<String> {
    let id = plist_string_after_key(plist, "CFBundleIdentifier")?;
    let safe = !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_');
    if safe {
        Some(id)
    } else {
        None
    }
}

pub fn parse_bundle_schemes(plist: &str) -> Vec<String> {
    plist_array_strings_after_key(plist, "CFBundleURLSchemes")
}

fn metadata_fingerprint(path: &Path) -> Option<(u64, u128)> {
    let metadata = fs::metadata(path).ok()?;
    let mtime = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some((metadata.len(), mtime))
}

pub fn has_app_sandbox_entitlement(binary: &Path, bundle: &Path) -> bool {
    if file_contains_any(binary, &[b"com.apple.security.app-sandbox"]).is_some() {
        return true;
    }
    let contents = bundle.join("Contents");
    let Ok(entries) = fs::read_dir(&contents) else {
        return false;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_file()
            && path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.contains("entitlements"))
            && fs::read_to_string(&path)
                .is_ok_and(|text| text.contains("com.apple.security.app-sandbox"))
        {
            return true;
        }
    }
    false
}

pub fn begin(binary: &Path) -> MacOsProbe {
    let bundle = bundle_root(binary);
    let mut bundle_id = None;
    let mut warnings = vec![];
    if let Some(bundle) = &bundle {
        let plist_path = bundle.join("Contents").join("Info.plist");
        if let Ok(plist) = fs::read_to_string(&plist_path) {
            bundle_id = parse_bundle_identifier(&plist);
        }
        if has_app_sandbox_entitlement(binary, bundle) {
            warnings.push(
                "app_sandbox_warning: com.apple.security.app-sandbox entitlement detected; cfprefsd/container isolation may bypass HOME".into(),
            );
        }
    }
    let prefs_path = bundle_id.as_ref().and_then(|id| {
        std::env::var_os("HOME").map(|home| {
            PathBuf::from(home)
                .join("Library")
                .join("Preferences")
                .join(format!("{id}.plist"))
        })
    });
    let before = prefs_path.as_deref().and_then(metadata_fingerprint);
    MacOsProbe {
        bundle_id,
        prefs_path,
        before,
        warnings,
    }
}

impl MacOsProbe {
    pub fn finish(&self) -> MacOsOutcome {
        let Some(bundle_id) = &self.bundle_id else {
            return MacOsOutcome {
                status: "skipped".into(),
                leak: None,
            };
        };
        let Some(path) = &self.prefs_path else {
            return MacOsOutcome {
                status: "skipped".into(),
                leak: None,
            };
        };
        let after = metadata_fingerprint(path);
        if after != self.before {
            let size = after.map(|(size, _)| size).unwrap_or(0);
            return MacOsOutcome {
                status: "fail".into(),
                leak: Some((format!("Library/Preferences/{bundle_id}.plist"), size)),
            };
        }
        MacOsOutcome {
            status: "pass".into(),
            leak: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_synthetic_plist_identifier_and_schemes() {
        let plist = r#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>com.example.SyntheticApp</string>
<key>CFBundleURLTypes</key><array><dict>
<key>CFBundleURLSchemes</key><array><string>synth</string><string>SynthApp://</string></array>
</dict></array>
</dict></plist>"#;
        assert_eq!(
            parse_bundle_identifier(plist).as_deref(),
            Some("com.example.SyntheticApp")
        );
        assert_eq!(parse_bundle_schemes(plist), vec!["synth", "SynthApp://"]);
        assert_eq!(parse_bundle_identifier("<plist></plist>"), None);
        assert_eq!(
            parse_bundle_identifier(
                "<key>CFBundleIdentifier</key><string>bad/id</string>"
            ),
            None
        );
    }

    #[test]
    fn detects_synthetic_app_sandbox_entitlement() {
        let root = std::env::temp_dir().join(format!(
            "separately-macos-entitlement-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        let bundle = root.join("Synthetic.app");
        let contents = bundle.join("Contents");
        fs::create_dir_all(contents.join("MacOS")).unwrap();
        let binary = contents.join("MacOS").join("Synthetic");
        fs::write(&binary, b"binary without entitlement").unwrap();
        assert!(!has_app_sandbox_entitlement(&binary, &bundle));
        fs::write(
            contents.join("Synthetic.entitlements"),
            "<plist><dict><key>com.apple.security.app-sandbox</key><true/></dict></plist>",
        )
        .unwrap();
        assert!(has_app_sandbox_entitlement(&binary, &bundle));
        let _ = fs::remove_dir_all(&root);
    }
}
