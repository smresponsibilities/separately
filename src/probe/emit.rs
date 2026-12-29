use super::{CandidateStrategy, ProbeFingerprint};
use crate::{invalid, os_key, parse_recipe, Failure};
use std::fs;
use std::path::Path;

pub fn derive_recipe_id(binary: &Path) -> String {
    let stem = binary
        .file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut out = String::new();
    for ch in stem.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_lowercase() || lower.is_ascii_digit() {
            out.push(lower);
        } else if !out.is_empty() && !out.ends_with('-') {
            out.push('-');
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "probed-app".into()
    } else {
        out
    }
}

pub(super) fn clean_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    if let Some(rest) = text.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{rest}")
    } else if let Some(rest) = text.strip_prefix(r"\\?\") {
        rest.to_string()
    } else {
        text.into_owned()
    }
}

fn single_line(text: &str) -> String {
    text.chars()
        .map(|ch| if ch == '\n' || ch == '\r' { ' ' } else { ch })
        .collect()
}

fn inline_entry(text: &str) -> String {
    single_line(text).trim().to_string()
}

fn sanitize_scalar(text: &str) -> String {
    single_line(text).replace('"', "'")
}

fn sanitize_caveat(text: &str) -> String {
    single_line(text).replace(',', ";").trim().to_string()
}

/// Renders a deterministic schema-v1 draft recipe for a verified strategy.
/// Always validates through `parse_recipe` before returning.
pub fn render_recipe(
    fingerprint: &ProbeFingerprint,
    strategy: &CandidateStrategy,
    id: &str,
) -> Result<String, Failure> {
    render_recipe_verified(fingerprint, strategy, id, strategy.window_stamp, &[])
}

pub fn render_recipe_verified(
    fingerprint: &ProbeFingerprint,
    strategy: &CandidateStrategy,
    id: &str,
    window_stamp: bool,
    extra_caveats: &[String],
) -> Result<String, Failure> {
    if id.is_empty()
        || !id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
    {
        return Err(invalid("id", 0, format!("'{id}' must be a lowercase slug")));
    }
    let mut out = String::new();
    out.push_str("schema: 1\n");
    out.push_str(&format!("id: {id}\n"));
    out.push_str(&format!("name: {id}\n"));
    out.push_str("status: untested\n");
    if let Some(scheme) = fingerprint.detected_oauth_schemes.first() {
        out.push_str("oauth_mode: custom-scheme\n");
        out.push_str(&format!("oauth_scheme: {scheme}://\n"));
    } else {
        out.push_str("oauth_mode: none\n");
    }
    let os = os_key();
    let binary_path = clean_path(&fingerprint.resolved_binary);
    let detect_path = fingerprint
        .resolved_binary
        .parent()
        .map(clean_path)
        .unwrap_or_else(|| binary_path.clone());
    out.push_str("detect:\n");
    out.push_str(&format!("  {os}: [{}]\n", inline_entry(&detect_path)));
    out.push_str("executables:\n");
    out.push_str(&format!("  {os}: [{}]\n", inline_entry(&binary_path)));
    let args: Vec<String> = strategy.args.iter().map(|a| inline_entry(a)).collect();
    out.push_str(&format!("args: [{}]\n", args.join(", ")));
    let mut env = strategy.env.clone();
    if os == "macos" {
        env.entry("CFFIXED_USER_HOME".to_string())
            .or_insert_with(|| "{profile_dir}/home".to_string());
    }
    if !env.is_empty() {
        out.push_str("env:\n");
        for (key, value) in &env {
            out.push_str(&format!("  {key}: \"{}\"\n", sanitize_scalar(value)));
        }
    }
    out.push_str("shareable_paths: []\n");
    if window_stamp {
        out.push_str("window_stamp: true\n");
    }
    let mut caveats: Vec<String> = vec![];
    for source in fingerprint
        .warnings
        .iter()
        .chain(strategy.caveats.iter())
        .chain(extra_caveats.iter())
    {
        let cleaned = sanitize_caveat(source);
        if !cleaned.is_empty() && !caveats.iter().any(|c| c == &cleaned) {
            caveats.push(cleaned);
        }
    }
    if !caveats.is_empty() {
        out.push_str(&format!("caveats: [{}]\n", caveats.join(", ")));
    }
    out.push_str("\nverification:\n  tier: untested\n  verified_os: []\n  last_verified: null\n");
    parse_recipe(&out)?;
    Ok(out)
}

/// Writes a recipe through a same-directory temp file and rename.
pub fn write_recipe_atomic(path: &Path, yaml: &str) -> Result<(), Failure> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| Failure::PartialSetupRolledBack {
            step: "recipe dir".into(),
            source: e.to_string(),
        })?;
    }
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "recipe.yaml".into());
    let tmp = path.with_file_name(format!(".{file_name}.tmp-{}", std::process::id()));
    fs::write(&tmp, yaml).map_err(|e| Failure::PartialSetupRolledBack {
        step: "recipe write".into(),
        source: e.to_string(),
    })?;
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(Failure::PartialSetupRolledBack {
            step: "recipe write".into(),
            source: e.to_string(),
        });
    }
    Ok(())
}
