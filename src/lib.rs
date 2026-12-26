use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

mod badge;
mod docs;
mod platform;
mod probe;
mod profile_template;
mod recipes;
mod tray;
mod vscode;

pub use badge::{badge_colour, badge_rgba, badged_icns, badged_ico, badged_png, DEFAULT_BADGE};
pub use docs::{docs_gen, generated_docs, html_escape};
pub use platform::{preflight_sandbox, Job, WindowWatch};
pub use probe::{
    derive_recipe_id, doctor_probe_env, probe_path, probe_preflight, render_recipe,
    render_recipe_verified, render_report, run_ladder, verify_candidate, write_recipe_atomic,
    write_report_atomic, CandidateStrategy, Confidence, Framework, LadderResult, LeakEntry,
    ProbeFingerprint, ProgressStream, ReportData, VerifyAttempt, DEFAULT_PROBE_TIMEOUT_SECS,
    STABILIZATION_MILLIS,
};
pub use recipes::{local_recipes_dir, recipe_listings, RecipeListing};
pub use tray::{
    disk_usage, execute_tray_action, execute_tray_action_with, format_bytes, run_tray, tray_menu,
    TrayAction, TrayMenu, TrayMenuItem,
};

#[cfg(target_os = "linux")]
pub use platform::{sandbox_args, start_dbus_proxy, DbusProxy, SandboxInputs};

/// Every failure class maps to one stable exit code (docs/failure-model.md).
#[derive(Debug, Clone, PartialEq)]
pub enum Failure {
    BinaryNotFound {
        app: String,
        checked: Vec<PathBuf>,
    },
    EnvUnsupported {
        missing: String,
        fix: String,
    },
    InvalidInput {
        field: String,
        line: usize,
        message: String,
    },
    StoreCorrupt {
        path: PathBuf,
        backup: PathBuf,
        why: String,
    },
    AppUnsupported {
        app: String,
        reason: String,
    },
    IsolationBreachRisk {
        path: PathBuf,
        why: String,
    },
    RetainedProfile {
        path: PathBuf,
    },
    ProbeLeakDetected {
        leaked_paths: Vec<String>,
    },
    ProbeSingleInstanceCollapse {
        detail: String,
    },
    ProbeInconclusive {
        reason: String,
    },
    ProfileLocked {
        profile: PathBuf,
        pids: Vec<u32>,
    },
    PartialSetupRolledBack {
        step: String,
        source: String,
    },
}

impl Failure {
    pub fn code(&self) -> i32 {
        match self {
            Failure::BinaryNotFound { .. } => 10,
            Failure::EnvUnsupported { .. } => 11,
            Failure::InvalidInput { .. } => 12,
            Failure::StoreCorrupt { .. } => 13,
            Failure::AppUnsupported { .. } => 20,
            Failure::IsolationBreachRisk { .. } | Failure::RetainedProfile { .. } => 21,
            Failure::ProbeLeakDetected { .. } => 22,
            Failure::ProbeSingleInstanceCollapse { .. } => 23,
            Failure::ProbeInconclusive { .. } => 24,
            Failure::ProfileLocked { .. } => 30,
            Failure::PartialSetupRolledBack { .. } => 31,
        }
    }

    pub fn class(&self) -> &'static str {
        match self {
            Failure::BinaryNotFound { .. } => "BINARY_NOT_FOUND",
            Failure::EnvUnsupported { .. } => "ENV_UNSUPPORTED",
            Failure::InvalidInput { .. } => "INVALID_INPUT",
            Failure::StoreCorrupt { .. } => "STORE_CORRUPT",
            Failure::AppUnsupported { .. } => "APP_UNSUPPORTED",
            Failure::IsolationBreachRisk { .. } => "ISOLATION_BREACH_RISK",
            Failure::RetainedProfile { .. } => "RETAINED_PROFILE",
            Failure::ProbeLeakDetected { .. } => "PROBE_LEAK_DETECTED",
            Failure::ProbeSingleInstanceCollapse { .. } => "PROBE_SINGLE_INSTANCE_COLLAPSE",
            Failure::ProbeInconclusive { .. } => "PROBE_INCONCLUSIVE",
            Failure::ProfileLocked { .. } => "PROFILE_LOCKED",
            Failure::PartialSetupRolledBack { .. } => "PARTIAL_SETUP_ROLLED_BACK",
        }
    }

    pub fn remediation(&self) -> String {
        match self {
            Failure::BinaryNotFound { .. } => {
                "install the app, or pass --binary-path <path to its executable>".into()
            }
            Failure::EnvUnsupported { fix, .. } => fix.clone(),
            Failure::InvalidInput { field, line, .. } if *line > 0 => {
                format!("fix '{field}' at line {line} and re-run")
            }
            Failure::InvalidInput { field, .. } => format!("fix '{field}' and re-run"),
            Failure::StoreCorrupt { backup, .. } => {
                format!(
                    "inspect {}; a fresh store will be created on the next run",
                    backup.display()
                )
            }
            Failure::AppUnsupported { .. } => {
                "use a supported app (separately list), or the app's built-in account switcher"
                    .into()
            }
            Failure::IsolationBreachRisk { .. } => {
                "keep the path inside the managed profiles root; use remove without --purge to drop the entry".into()
            }
            Failure::RetainedProfile { .. } => {
                "choose a new name, or move the retained profile folder aside before re-adding".into()
            }
            Failure::ProbeLeakDetected { .. } => {
                "add a flag or env override that moves the leaked paths inside {profile_dir}, then probe --verify again".into()
            }
            Failure::ProbeSingleInstanceCollapse { .. } => {
                "the app keeps a global single-instance lock; try the next candidate strategy with --try-strategies".into()
            }
            Failure::ProbeInconclusive { .. } => {
                "check that the app starts in a display session and writes to the supplied profile directory".into()
            }
            Failure::ProfileLocked { .. } => {
                "close the running profile and re-run; do not delete lifecycle lock files".into()
            }
            Failure::PartialSetupRolledBack { .. } => {
                "re-run the command; nothing from the failed attempt was kept".into()
            }
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Failure::BinaryNotFound { app, checked } => {
                write!(f, "no executable for '{app}'")?;
                if checked.is_empty() {
                    write!(f, "; the recipe declares no path for this OS")
                } else {
                    write!(
                        f,
                        "; checked {}",
                        checked
                            .iter()
                            .map(|p| p.display().to_string())
                            .collect::<Vec<_>>()
                            .join(", ")
                    )
                }
            }
            Failure::EnvUnsupported { missing, .. } => write!(f, "{missing}"),
            Failure::InvalidInput {
                field,
                line,
                message,
            } if *line > 0 => {
                write!(f, "{field} (line {line}): {message}")
            }
            Failure::InvalidInput { field, message, .. } => write!(f, "{field}: {message}"),
            Failure::StoreCorrupt { path, backup, why } => {
                write!(
                    f,
                    "{}: {why} (backed up to {})",
                    path.display(),
                    backup.display()
                )
            }
            Failure::AppUnsupported { app, reason } => write!(f, "{app} is unsupported: {reason}"),
            Failure::IsolationBreachRisk { path, why } => write!(f, "{}: {why}", path.display()),
            Failure::RetainedProfile { path } => write!(
                f,
                "{} already exists without a registration; nothing was changed",
                path.display()
            ),
            Failure::ProbeLeakDetected { leaked_paths } => {
                write!(
                    f,
                    "LEAKED PATHS (outside profile_dir): {}",
                    leaked_paths.join(", ")
                )
            }
            Failure::ProbeSingleInstanceCollapse { detail } => write!(f, "{detail}"),
            Failure::ProbeInconclusive { reason } => write!(f, "{reason}"),
            Failure::ProfileLocked { profile, pids } => write!(
                f,
                "{} is running (pids: {})",
                profile.display(),
                pids.iter()
                    .map(|p| p.to_string())
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Failure::PartialSetupRolledBack { step, source } => {
                write!(f, "{step} failed and was rolled back: {source}")
            }
        }
    }
}

fn invalid(field: impl Into<String>, line: usize, message: impl Into<String>) -> Failure {
    Failure::InvalidInput {
        field: field.into(),
        line,
        message: message.into(),
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Untested,
    Tested,
    Unsupported,
}

#[derive(Debug, Clone, PartialEq)]
pub enum OauthMode {
    None,
    Loopback,
    CustomScheme,
}

#[derive(Debug, Clone, PartialEq)]
pub enum VerificationTier {
    Untested,
    CiCanary,
    CiRealApp,
    PhysicalVerified,
}

impl VerificationTier {
    pub fn as_str(&self) -> &'static str {
        match self {
            VerificationTier::Untested => "untested",
            VerificationTier::CiCanary => "ci_canary",
            VerificationTier::CiRealApp => "ci_real_app",
            VerificationTier::PhysicalVerified => "physical_verified",
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Verification {
    pub tier: VerificationTier,
    pub verified_os: Vec<String>,
    pub last_verified: Option<String>,
}

impl Default for Verification {
    fn default() -> Self {
        Self {
            tier: VerificationTier::Untested,
            verified_os: vec![],
            last_verified: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Recipe {
    pub schema: u32,
    pub id: String,
    pub name: String,
    pub status: Status,
    pub oauth_mode: OauthMode,
    pub verification: Verification,
    pub oauth_scheme: String,
    pub reason: String,
    pub detect: BTreeMap<String, Vec<String>>,
    pub executables: BTreeMap<String, Vec<String>>,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub sensitive_paths: Vec<String>,
    pub shareable_paths: Vec<String>,
    pub caveats: Vec<String>,
    pub window_stamp: bool,
}

fn unquote(s: &str) -> String {
    s.trim().trim_matches('"').trim_matches('\'').to_string()
}

fn inline_list(s: &str) -> Vec<String> {
    let t = s.trim().trim_start_matches('[').trim_end_matches(']');
    if t.trim().is_empty() {
        return vec![];
    }
    t.split(',')
        .map(unquote)
        .filter(|x| !x.is_empty())
        .collect()
}

fn has_shell_meta(s: &str) -> bool {
    s.chars().any(|c| {
        matches!(
            c,
            ';' | '&' | '|' | '$' | '`' | '<' | '>' | '(' | ')' | '"' | '\'' | '\\' | '\n'
        )
    })
}

fn valid_verification_month(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() != 7
        || !bytes[0..4].iter().all(u8::is_ascii_digit)
        || bytes[4] != b'-'
        || !bytes[5..7].iter().all(u8::is_ascii_digit)
    {
        return false;
    }
    let month = (bytes[5] - b'0') * 10 + (bytes[6] - b'0');
    (1..=12).contains(&month)
}

/// Parses the documented recipe YAML subset (schema v1): scalar keys,
/// inline lists, and indented maps under executables/env/verification. Every rejection
/// names the field and the line it came from.
pub fn parse_recipe(text: &str) -> Result<Recipe, Failure> {
    let mut r = Recipe {
        schema: 0,
        id: String::new(),
        name: String::new(),
        status: Status::Untested,
        oauth_mode: OauthMode::None,
        verification: Verification::default(),
        oauth_scheme: String::new(),
        reason: String::new(),
        detect: BTreeMap::new(),
        executables: BTreeMap::new(),
        args: vec![],
        env: BTreeMap::new(),
        sensitive_paths: vec![],
        shareable_paths: vec![],
        caveats: vec![],
        window_stamp: false,
    };
    let mut at: BTreeMap<String, usize> = BTreeMap::new();
    let mut verification_at: BTreeMap<String, usize> = BTreeMap::new();
    let mut section = "";
    for (idx, raw) in text.lines().enumerate() {
        let line_no = idx + 1;
        if raw.trim().is_empty() || raw.trim_start().starts_with('#') {
            continue;
        }
        let indented = raw.starts_with(' ') || raw.starts_with('\t');
        let line = raw.trim();
        if indented {
            if section == "executables" || section == "detect" {
                let (k, v) = line.split_once(':').ok_or_else(|| {
                    invalid(
                        section,
                        line_no,
                        format!("expected 'os: [paths]', got '{line}'"),
                    )
                })?;
                let os = k.trim();
                if !matches!(os, "linux" | "macos" | "windows") {
                    return Err(invalid(os, line_no, "os must be linux, macos or windows"));
                }
                let map = if section == "detect" {
                    &mut r.detect
                } else {
                    &mut r.executables
                };
                if map.contains_key(os) {
                    return Err(invalid(os, line_no, "duplicate os entry"));
                }
                let list = inline_list(v);
                if list.is_empty() {
                    return Err(invalid(os, line_no, "at least one path is required"));
                }
                map.insert(os.to_string(), list);
            } else if section == "env" {
                let (k, v) = line.split_once(':').ok_or_else(|| {
                    invalid(
                        "env",
                        line_no,
                        format!("expected 'KEY: value', got '{line}'"),
                    )
                })?;
                let key = k.trim();
                let named = !key.is_empty()
                    && key
                        .chars()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_');
                if !named {
                    return Err(invalid(
                        "env",
                        line_no,
                        format!("'{key}' must be an uppercase env name"),
                    ));
                }
                if r.env.contains_key(key) {
                    return Err(invalid("env", line_no, format!("duplicate env '{key}'")));
                }
                r.env.insert(key.to_string(), unquote(v));
            } else if section == "verification" {
                let (k, v) = line.split_once(':').ok_or_else(|| {
                    invalid(
                        "verification",
                        line_no,
                        format!("expected 'field: value', got '{line}'"),
                    )
                })?;
                let field = k.trim();
                if verification_at.insert(field.to_string(), line_no).is_some() {
                    return Err(invalid(
                        format!("verification.{field}"),
                        line_no,
                        "duplicate verification field",
                    ));
                }
                match field {
                    "tier" => {
                        r.verification.tier = match unquote(v).as_str() {
                            "untested" => VerificationTier::Untested,
                            "ci_canary" => VerificationTier::CiCanary,
                            "ci_real_app" => VerificationTier::CiRealApp,
                            "physical_verified" => VerificationTier::PhysicalVerified,
                            other => {
                                return Err(invalid(
                                    "verification.tier",
                                    line_no,
                                    format!("unknown tier '{other}'"),
                                ));
                            }
                        };
                    }
                    "verified_os" => {
                        let oses = inline_list(v);
                        let mut seen = BTreeMap::new();
                        for os in &oses {
                            if !matches!(os.as_str(), "windows" | "linux" | "macos") {
                                return Err(invalid(
                                    "verification.verified_os",
                                    line_no,
                                    format!("unknown OS '{os}' (windows, linux or macos)"),
                                ));
                            }
                            if seen.insert(os, ()).is_some() {
                                return Err(invalid(
                                    "verification.verified_os",
                                    line_no,
                                    format!("duplicate OS '{os}'"),
                                ));
                            }
                        }
                        r.verification.verified_os = oses;
                    }
                    "last_verified" => {
                        let value = unquote(v);
                        if v.trim() == "null" {
                            r.verification.last_verified = None;
                        } else if valid_verification_month(&value) {
                            r.verification.last_verified = Some(value);
                        } else {
                            return Err(invalid(
                                "verification.last_verified",
                                line_no,
                                "must be null or a YYYY-MM month",
                            ));
                        }
                    }
                    other => {
                        return Err(invalid(
                            format!("verification.{other}"),
                            line_no,
                            "unknown verification field",
                        ));
                    }
                }
            } else {
                return Err(invalid(
                    "line",
                    line_no,
                    format!("unexpected indented line '{line}'"),
                ));
            }
            continue;
        }
        let (k, v) = line.split_once(':').ok_or_else(|| {
            invalid(
                "line",
                line_no,
                format!("expected 'key: value', got '{line}'"),
            )
        })?;
        let key = k.trim();
        if at.insert(key.to_string(), line_no).is_some() {
            return Err(invalid(key, line_no, "duplicate key"));
        }
        section = match key {
            "executables" => "executables",
            "detect" => "detect",
            "env" => "env",
            "verification" => "verification",
            _ => "",
        };
        match key {
            "schema" => {
                r.schema = v.trim().parse().map_err(|_| {
                    invalid("schema", line_no, format!("'{}' is not a number", v.trim()))
                })?;
            }
            "id" => r.id = unquote(v),
            "name" => r.name = unquote(v),
            "status" => {
                r.status = match unquote(v).as_str() {
                    "untested" => Status::Untested,
                    "tested" => Status::Tested,
                    "unsupported" => Status::Unsupported,
                    s => {
                        return Err(invalid(
                            "status",
                            line_no,
                            format!("unknown status '{s}' (untested, tested or unsupported)"),
                        ));
                    }
                };
            }
            "oauth_mode" => {
                r.oauth_mode = match unquote(v).as_str() {
                    "none" => OauthMode::None,
                    "loopback" => OauthMode::Loopback,
                    "custom-scheme" => OauthMode::CustomScheme,
                    s => {
                        return Err(invalid(
                            "oauth_mode",
                            line_no,
                            format!("unknown oauth_mode '{s}' (none, loopback or custom-scheme)"),
                        ));
                    }
                };
            }
            "reason" => r.reason = unquote(v),
            "args" => {
                let list = inline_list(v);
                for a in &list {
                    if has_shell_meta(a) {
                        return Err(invalid(
                            "args",
                            line_no,
                            format!("argument '{a}' contains a shell metacharacter"),
                        ));
                    }
                }
                r.args = list;
            }
            "shareable_paths" => r.shareable_paths = inline_list(v),
            "sensitive_paths" => r.sensitive_paths = inline_list(v),
            "oauth_scheme" => r.oauth_scheme = unquote(v),
            "caveats" => r.caveats = inline_list(v),
            "window_stamp" => {
                r.window_stamp = match unquote(v).as_str() {
                    "true" => true,
                    "false" => false,
                    other => {
                        return Err(invalid(
                            "window_stamp",
                            line_no,
                            format!("window_stamp must be true or false, got '{other}'"),
                        ));
                    }
                };
            }
            "verification" if v.trim().is_empty() => {}
            "verification" => {
                return Err(invalid(
                    "verification",
                    line_no,
                    "verification must be an indented object",
                ));
            }
            "detect" | "executables" | "env" => {}
            other => return Err(invalid(other, line_no, "unknown key")),
        }
    }
    if !at.contains_key("schema") {
        return Err(invalid(
            "schema",
            0,
            "missing required field (schema must be 1)",
        ));
    }
    if r.schema != 1 {
        return Err(invalid(
            "schema",
            at.get("schema").copied().unwrap_or(0),
            format!("schema must be 1, got {}", r.schema),
        ));
    }
    let id_line = at.get("id").copied().unwrap_or(0);
    if r.id.is_empty() {
        return Err(invalid("id", id_line, "id is required"));
    }
    let slug_ok =
        r.id.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if !slug_ok {
        return Err(invalid("id", id_line, "id must be a lowercase slug"));
    }
    if r.name.is_empty() {
        return Err(invalid(
            "name",
            at.get("name").copied().unwrap_or(0),
            "name is required",
        ));
    }
    if !at.contains_key("status") {
        return Err(invalid(
            "status",
            0,
            "missing required field (untested, tested or unsupported)",
        ));
    }
    if !at.contains_key("oauth_mode") {
        return Err(invalid(
            "oauth_mode",
            0,
            "missing required field (none, loopback or custom-scheme)",
        ));
    }
    if !at.contains_key("verification") {
        return Err(invalid(
            "verification",
            0,
            "missing required verification block",
        ));
    }
    for field in ["tier", "verified_os", "last_verified"] {
        if !verification_at.contains_key(field) {
            return Err(invalid(
                format!("verification.{field}"),
                at.get("verification").copied().unwrap_or(0),
                "missing required verification field",
            ));
        }
    }
    match &r.verification.tier {
        VerificationTier::Untested
            if !r.verification.verified_os.is_empty() || r.verification.last_verified.is_some() =>
        {
            return Err(invalid(
                "verification",
                at.get("verification").copied().unwrap_or(0),
                "untested requires verified_os: [] and last_verified: null",
            ));
        }
        VerificationTier::CiCanary
        | VerificationTier::CiRealApp
        | VerificationTier::PhysicalVerified
            if r.verification.verified_os.is_empty() || r.verification.last_verified.is_none() =>
        {
            return Err(invalid(
                "verification",
                at.get("verification").copied().unwrap_or(0),
                "verified tiers require at least one verified OS and a YYYY-MM last_verified",
            ));
        }
        _ => {}
    }
    if r.status == Status::Unsupported && r.reason.is_empty() {
        return Err(invalid(
            "reason",
            at.get("status").copied().unwrap_or(0),
            "an unsupported recipe needs a reason",
        ));
    }
    if r.status != Status::Unsupported && r.executables.is_empty() {
        return Err(invalid(
            "executables",
            at.get("executables").copied().unwrap_or(0),
            "executables are required",
        ));
    }
    if r.status != Status::Unsupported && r.detect.is_empty() {
        return Err(invalid(
            "detect",
            at.get("detect").copied().unwrap_or(0),
            "detect paths are required",
        ));
    }
    Ok(r)
}

pub fn validate_set(recipes: &[Recipe]) -> Result<(), Failure> {
    let mut seen: BTreeMap<&str, ()> = BTreeMap::new();
    for r in recipes {
        if seen.insert(r.id.as_str(), ()).is_some() {
            return Err(invalid("id", 0, format!("duplicate id '{}'", r.id)));
        }
    }
    Ok(())
}

const RECIPE_SOURCES: [&str; 7] = [
    include_str!("../recipes/cursor.yaml"),
    include_str!("../recipes/vscode.yaml"),
    include_str!("../recipes/discord.yaml"),
    include_str!("../recipes/claude-desktop.yaml"),
    include_str!("../recipes/slack.yaml"),
    include_str!("../recipes/telegram.yaml"),
    include_str!("../recipes/microsoft-teams.yaml"),
];

pub fn builtin_recipes() -> Vec<Recipe> {
    let recipes: Vec<Recipe> = RECIPE_SOURCES
        .iter()
        .map(|t| parse_recipe(t).expect("builtin recipe"))
        .collect();
    validate_set(&recipes).expect("builtin recipe ids");
    recipes
}

pub fn check_recipes() -> Result<usize, Failure> {
    let recipes: Vec<Recipe> = RECIPE_SOURCES
        .iter()
        .map(|t| parse_recipe(t))
        .collect::<Result<Vec<Recipe>, Failure>>()?;
    validate_set(&recipes)?;
    Ok(recipe_listings()?.len())
}

pub fn find_recipe(id: &str) -> Result<Recipe, Failure> {
    recipes::all_recipes()?
        .into_iter()
        .find(|r| r.id == id)
        .ok_or_else(|| {
            invalid(
                "app",
                0,
                format!("unknown app '{id}' (try: separately list)"),
            )
        })
}

fn status_str(s: &Status) -> &'static str {
    match s {
        Status::Untested => "untested",
        Status::Tested => "tested",
        Status::Unsupported => "unsupported",
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub app: String,
    pub profile: String,
    pub badge: Option<String>,
    pub proxy: Option<String>,
    pub links: BTreeMap<String, String>,
    pub link_mode: Option<String>,
    pub oauth_acknowledged: bool,
    pub status: Status,
}

#[derive(Debug, Clone, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Num(i64),
    Str(String),
    Arr(Vec<Json>),
    Obj(BTreeMap<String, Json>),
}

fn json_ws(b: &[char], i: &mut usize) {
    while *i < b.len() && b[*i].is_whitespace() {
        *i += 1;
    }
}

fn json_value(b: &[char], i: &mut usize) -> Result<Json, String> {
    json_ws(b, i);
    match b.get(*i) {
        None => Err("unexpected end of input".into()),
        Some('{') => json_obj(b, i),
        Some('[') => json_arr(b, i),
        Some('"') => json_str(b, i).map(Json::Str),
        Some('n') => json_lit(b, i, "null", Json::Null),
        Some('t') => json_lit(b, i, "true", Json::Bool(true)),
        Some('f') => json_lit(b, i, "false", Json::Bool(false)),
        Some(c) if c.is_ascii_digit() || *c == '-' => json_num(b, i),
        Some(c) => Err(format!("unexpected character '{c}' at offset {i}")),
    }
}

fn json_lit(b: &[char], i: &mut usize, word: &str, v: Json) -> Result<Json, String> {
    for c in word.chars() {
        if b.get(*i) != Some(&c) {
            return Err(format!("expected '{word}' at offset {i}"));
        }
        *i += 1;
    }
    Ok(v)
}

fn json_num(b: &[char], i: &mut usize) -> Result<Json, String> {
    let start = *i;
    if b.get(*i) == Some(&'-') {
        *i += 1;
    }
    let digits = *i;
    while b.get(*i).is_some_and(|c| c.is_ascii_digit()) {
        *i += 1;
    }
    if *i == digits {
        return Err(format!("expected a number at offset {start}"));
    }
    let s: String = b[start..*i].iter().collect();
    s.parse()
        .map(Json::Num)
        .map_err(|_| format!("bad number '{s}'"))
}

fn json_str(b: &[char], i: &mut usize) -> Result<String, String> {
    *i += 1;
    let mut out = String::new();
    loop {
        match b.get(*i) {
            None => return Err("unterminated string".into()),
            Some('"') => {
                *i += 1;
                return Ok(out);
            }
            Some('\\') => {
                *i += 1;
                match b.get(*i) {
                    Some('"') => out.push('"'),
                    Some('\\') => out.push('\\'),
                    Some('n') => out.push('\n'),
                    Some('t') => out.push('\t'),
                    Some('/') => out.push('/'),
                    Some(c) => return Err(format!("bad escape '\\{c}'")),
                    None => return Err("unterminated escape".into()),
                }
                *i += 1;
            }
            Some(c) => {
                out.push(*c);
                *i += 1;
            }
        }
    }
}

fn json_obj(b: &[char], i: &mut usize) -> Result<Json, String> {
    *i += 1;
    let mut m = BTreeMap::new();
    json_ws(b, i);
    if b.get(*i) == Some(&'}') {
        *i += 1;
        return Ok(Json::Obj(m));
    }
    loop {
        json_ws(b, i);
        if b.get(*i) != Some(&'"') {
            return Err(format!("expected a string key at offset {i}"));
        }
        let k = json_str(b, i)?;
        json_ws(b, i);
        if b.get(*i) != Some(&':') {
            return Err(format!("expected ':' at offset {i}"));
        }
        *i += 1;
        let v = json_value(b, i)?;
        m.insert(k, v);
        json_ws(b, i);
        match b.get(*i) {
            Some(',') => *i += 1,
            Some('}') => {
                *i += 1;
                return Ok(Json::Obj(m));
            }
            _ => return Err(format!("expected ',' or '}}' at offset {i}")),
        }
    }
}

fn json_arr(b: &[char], i: &mut usize) -> Result<Json, String> {
    *i += 1;
    let mut v = vec![];
    json_ws(b, i);
    if b.get(*i) == Some(&']') {
        *i += 1;
        return Ok(Json::Arr(v));
    }
    loop {
        v.push(json_value(b, i)?);
        json_ws(b, i);
        match b.get(*i) {
            Some(',') => *i += 1,
            Some(']') => {
                *i += 1;
                return Ok(Json::Arr(v));
            }
            _ => return Err(format!("expected ',' or ']' at offset {i}")),
        }
    }
}

fn json_escape(s: &str) -> String {
    let mut out = String::new();
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out
}

fn store_json(entries: &BTreeMap<(String, String), Entry>) -> String {
    let mut out = String::from("{\"profiles\":[");
    for (i, e) in entries.values().enumerate() {
        if i > 0 {
            out.push(',');
        }
        let badge = e
            .badge
            .as_deref()
            .map(|b| format!("\"{}\"", json_escape(b)))
            .unwrap_or_else(|| "null".into());
        let proxy = e
            .proxy
            .as_deref()
            .map(|p| format!("\"{}\"", json_escape(p)))
            .unwrap_or_else(|| "null".into());
        let links: Vec<String> = e
            .links
            .iter()
            .map(|(k, v)| format!("\"{}\":\"{}\"", json_escape(k), json_escape(v)))
            .collect();
        let link_mode = e
            .link_mode
            .as_deref()
            .map(|m| format!("\"{m}\""))
            .unwrap_or_else(|| "null".into());
        out.push_str(&format!(
            "{{\"app\":\"{}\",\"links\":{{{}}},\"link_mode\":{},\"oauth_acknowledged\":{},\"profile\":\"{}\",\"badge\":{},\"proxy\":{},\"status\":\"{}\"}}",
            json_escape(&e.app),
            links.join(","),
            link_mode,
            e.oauth_acknowledged,
            json_escape(&e.profile),
            badge,
            proxy,
            status_str(&e.status)
        ));
    }
    out.push_str("]}\n");
    out
}

fn take_str(e: &mut BTreeMap<String, Json>, key: &str) -> Result<String, String> {
    match e.remove(key) {
        Some(Json::Str(s)) => Ok(s),
        _ => Err(format!("profile entry needs a string \"{key}\"")),
    }
}

fn store_from_json(v: Json) -> Result<BTreeMap<(String, String), Entry>, String> {
    let Json::Obj(mut m) = v else {
        return Err("expected an object".into());
    };
    let Some(Json::Arr(list)) = m.remove("profiles") else {
        return Err("expected a \"profiles\" array".into());
    };
    let mut out = BTreeMap::new();
    for item in list {
        let Json::Obj(mut e) = item else {
            return Err("each profile entry must be an object".into());
        };
        let app = take_str(&mut e, "app")?;
        let profile = take_str(&mut e, "profile")?;
        let badge = match e.remove("badge") {
            Some(Json::Str(s)) => Some(s),
            Some(Json::Null) | None => None,
            _ => return Err("badge must be a string or null".into()),
        };
        let proxy = match e.remove("proxy") {
            Some(Json::Str(s)) => Some(s),
            Some(Json::Null) | None => None,
            _ => return Err("proxy must be a string or null".into()),
        };
        let links = match e.remove("links") {
            Some(Json::Obj(m)) => {
                let mut out = BTreeMap::new();
                for (k, v) in m {
                    if let Json::Str(s) = v {
                        out.insert(k, s);
                    }
                }
                out
            }
            Some(Json::Null) | None => BTreeMap::new(),
            _ => return Err("links must be an object".into()),
        };
        let link_mode = match e.remove("link_mode") {
            Some(Json::Str(s)) => Some(s),
            Some(Json::Null) | None => None,
            _ => return Err("link_mode must be a string or null".into()),
        };
        let oauth_acknowledged = match e.remove("oauth_acknowledged") {
            Some(Json::Bool(b)) => b,
            Some(Json::Null) | None => false,
            _ => return Err("oauth_acknowledged must be a boolean".into()),
        };
        let status = match take_str(&mut e, "status")?.as_str() {
            "untested" => Status::Untested,
            "tested" => Status::Tested,
            "unsupported" => Status::Unsupported,
            other => return Err(format!("unknown status '{other}'")),
        };
        out.insert(
            (app.clone(), profile.clone()),
            Entry {
                app,
                profile,
                badge,
                proxy,
                links,
                link_mode,
                oauth_acknowledged,
                status,
            },
        );
    }
    Ok(out)
}

fn parse_json_text(text: &str) -> Result<Json, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    let value = json_value(&chars, &mut i)?;
    json_ws(&chars, &mut i);
    if i != chars.len() {
        return Err(format!("trailing input at offset {i}"));
    }
    Ok(value)
}

fn store_path(base: &Path) -> PathBuf {
    base.join("profiles.json")
}

fn backup_path(base: &Path) -> PathBuf {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let mut candidate = base.join(format!("profiles.json.corrupt.{secs}.bak"));
    let mut n = 1;
    while candidate.exists() {
        candidate = base.join(format!("profiles.json.corrupt.{secs}.{n}.bak"));
        n += 1;
    }
    candidate
}

fn corrupt(base: &Path, why: &str) -> Failure {
    let path = store_path(base);
    let backup = backup_path(base);
    let _ = fs::rename(&path, &backup);
    Failure::StoreCorrupt {
        path,
        backup,
        why: why.to_string(),
    }
}

/// Loads profiles.json. A corrupt store is moved aside to
/// profiles.json.corrupt.<epoch>.bak and reported; it is never overwritten.
pub fn load_store(base: &Path) -> Result<BTreeMap<(String, String), Entry>, Failure> {
    let path = store_path(base);
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(corrupt(base, &e.to_string())),
    };
    let value = match parse_json_text(&text) {
        Ok(v) => v,
        Err(why) => return Err(corrupt(base, &why)),
    };
    store_from_json(value).map_err(|why| corrupt(base, &why))
}

/// Atomically writes profiles.json: a temp file in the same directory, then
/// a rename over the destination.
pub fn save_store(base: &Path, entries: &BTreeMap<(String, String), Entry>) -> Result<(), Failure> {
    fs::create_dir_all(base).map_err(|e| Failure::PartialSetupRolledBack {
        step: "store".into(),
        source: e.to_string(),
    })?;
    let tmp = base.join(format!("profiles.json.tmp-{}", std::process::id()));
    fs::write(&tmp, store_json(entries)).map_err(|e| Failure::PartialSetupRolledBack {
        step: "store".into(),
        source: e.to_string(),
    })?;
    if let Err(e) = fs::rename(&tmp, store_path(base)) {
        let _ = fs::remove_file(&tmp);
        return Err(Failure::PartialSetupRolledBack {
            step: "store".into(),
            source: e.to_string(),
        });
    }
    Ok(())
}

pub fn data_dir() -> PathBuf {
    if let Ok(d) = std::env::var("SEPARATELY_HOME") {
        return PathBuf::from(d);
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(d) = std::env::var("APPDATA") {
            return PathBuf::from(d).join("separately");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(h) = std::env::var("HOME") {
            return PathBuf::from(h).join("Library/Application Support/separately");
        }
    }
    if let Ok(d) = std::env::var("XDG_DATA_HOME") {
        return PathBuf::from(d).join("separately");
    }
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()))
        .join(".local/share/separately")
}

pub fn profile_dir(base: &Path, app: &str, profile: &str) -> PathBuf {
    base.join("profiles").join(app).join(profile)
}

/// Where the filtered session bus proxy listens for this profile.
pub fn dbus_proxy_socket(base: &Path, app: &str, profile: &str) -> PathBuf {
    profile_dir(base, app, profile)
        .join("data")
        .join("dbus-proxy.sock")
}

fn parse_pids(text: &str) -> Vec<u32> {
    text.lines().filter_map(|l| l.trim().parse().ok()).collect()
}

fn pid_alive(pid: u32) -> bool {
    if cfg!(target_os = "linux") {
        Path::new(&format!("/proc/{pid}")).exists()
    } else if cfg!(target_os = "windows") {
        Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).contains(&pid.to_string()))
            .unwrap_or(false)
    } else {
        Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .map(|s| s.success())
            .unwrap_or(false)
    }
}

/// An OS-owned lock protects launch and removal, even before a launcher has
/// published its PID. Keep the file outside the profile directory so purge
/// cannot detach the locked inode from the next launcher.
fn profile_lifecycle_lock(base: &Path, app: &str, profile: &str) -> Result<fs::File, Failure> {
    slug_profile(app)?;
    slug_profile(profile)?;
    let parent = base.join("lifecycle-locks").join(app);
    let profile_path = profile_dir(base, app, profile);
    let lock_error = |e: std::io::Error| Failure::PartialSetupRolledBack {
        step: "profile lifecycle lock".into(),
        source: e.to_string(),
    };
    fs::create_dir_all(&parent).map_err(lock_error)?;
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(parent.join(profile))
        .map_err(lock_error)?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(fs::TryLockError::WouldBlock) => Err(Failure::ProfileLocked {
            profile: profile_path,
            pids: locked_pids(base, app, profile),
        }),
        Err(fs::TryLockError::Error(e)) => Err(lock_error(e)),
    }
}

/// Owns the profile until the app (including its tracked process tree) stops.
pub struct ProfileRun {
    base: PathBuf,
    app: String,
    profile: String,
    _lock: fs::File,
}

impl ProfileRun {
    pub fn acquire(base: &Path, app: &str, profile: &str) -> Result<Self, Failure> {
        let lock = profile_lifecycle_lock(base, app, profile)?;
        if !load_store(base)?.contains_key(&(app.to_string(), profile.to_string())) {
            return Err(invalid("profile", 0, format!("no profile {app}/{profile}")));
        }
        // Also honor a PID marker left by a running launcher from an older release.
        let pids = locked_pids(base, app, profile);
        if !pids.is_empty() {
            return Err(Failure::ProfileLocked {
                profile: profile_dir(base, app, profile),
                pids,
            });
        }
        lock_profile(base, app, profile, std::process::id())?;
        Ok(Self {
            base: base.to_path_buf(),
            app: app.to_string(),
            profile: profile.to_string(),
            _lock: lock,
        })
    }
}

impl Drop for ProfileRun {
    fn drop(&mut self) {
        // Drop still holds the OS lock. No other new launcher can publish here.
        let _ = unlock_profile(&self.base, &self.app, &self.profile);
    }
}

/// Records that `pid` is using the profile, so purge refuses while it runs.
pub fn lock_profile(base: &Path, app: &str, profile: &str, pid: u32) -> Result<(), Failure> {
    let dir = profile_dir(base, app, profile);
    fs::create_dir_all(&dir).map_err(|e| Failure::PartialSetupRolledBack {
        step: "lock".into(),
        source: e.to_string(),
    })?;
    fs::write(dir.join("lock"), format!("{pid}\n")).map_err(|e| Failure::PartialSetupRolledBack {
        step: "lock".into(),
        source: e.to_string(),
    })
}

pub fn unlock_profile(base: &Path, app: &str, profile: &str) -> Result<(), Failure> {
    let path = profile_dir(base, app, profile).join("lock");
    match fs::remove_file(&path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(Failure::PartialSetupRolledBack {
            step: "unlock".into(),
            source: e.to_string(),
        }),
    }
}

/// PIDs in the profile lockfile that are still alive, sorted.
pub fn locked_pids(base: &Path, app: &str, profile: &str) -> Vec<u32> {
    let path = profile_dir(base, app, profile).join("lock");
    let mut pids: Vec<u32> = fs::read_to_string(path)
        .map(|t| parse_pids(&t))
        .unwrap_or_default()
        .into_iter()
        .filter(|p| pid_alive(*p))
        .collect();
    pids.sort_unstable();
    pids.dedup();
    pids
}

struct StoreLock {
    path: PathBuf,
}

impl StoreLock {
    fn acquire(base: &Path) -> Result<StoreLock, Failure> {
        fs::create_dir_all(base).map_err(|e| Failure::PartialSetupRolledBack {
            step: "store".into(),
            source: e.to_string(),
        })?;
        let path = base.join("store.lock");
        let pid = std::process::id();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            // The lock is only ever taken with create_new, including when a
            // stale lock was just removed, so exactly one process wins.
            let opened = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&path);
            match opened {
                Ok(mut f) => {
                    use std::io::Write;
                    let _ = writeln!(f, "{pid}");
                    return Ok(StoreLock { path });
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    let held = fs::read_to_string(&path)
                        .map(|t| parse_pids(&t))
                        .unwrap_or_default();
                    if held.is_empty() || !held.iter().any(|p| *p != pid && pid_alive(*p)) {
                        let _ = fs::remove_file(&path);
                        continue;
                    }
                    if Instant::now() >= deadline {
                        return Err(Failure::ProfileLocked {
                            profile: path,
                            pids: held,
                        });
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
                Err(e) => {
                    return Err(Failure::PartialSetupRolledBack {
                        step: "store".into(),
                        source: e.to_string(),
                    });
                }
            }
        }
    }
}

impl Drop for StoreLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn slug_profile(s: &str) -> Result<(), Failure> {
    let ok = s
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if s.is_empty() || !ok {
        return Err(invalid(
            "profile",
            0,
            format!("'{s}' must be a lowercase slug"),
        ));
    }
    Ok(())
}

pub fn add_profile(
    base: &Path,
    app: &str,
    profile: &str,
    badge: Option<&str>,
    proxy: Option<&str>,
) -> Result<PathBuf, Failure> {
    slug_profile(profile)?;
    if let Some(spec) = badge {
        if badge_colour(spec).is_none() {
            return Err(invalid(
                "badge",
                0,
                format!("'{spec}' is not a colour name or #RRGGBB"),
            ));
        }
    }
    if let Some(url) = proxy {
        let ok = url.starts_with("http://")
            || url.starts_with("https://")
            || url.starts_with("socks5://");
        if !ok {
            return Err(invalid(
                "proxy",
                0,
                format!("'{url}' must be an http://, https:// or socks5:// URL"),
            ));
        }
    }
    let recipe = find_recipe(app)?;
    if recipe.status == Status::Unsupported {
        return Err(Failure::AppUnsupported {
            app: recipe.id.clone(),
            reason: recipe.reason.clone(),
        });
    }
    let _lock = StoreLock::acquire(base)?;
    let previous = load_store(base)?;
    let key = (app.to_string(), profile.to_string());
    if previous.contains_key(&key) {
        return Err(invalid(
            "profile",
            0,
            format!("profile {app}/{profile} already exists (remove it first)"),
        ));
    }
    let dir = profile_dir(base, app, profile);
    // A non-purge removal deliberately leaves data (and perhaps shared
    // settings) behind. Creating a new profile must not overwrite it or
    // silently reuse data without the original consent/link metadata.
    match fs::symlink_metadata(&dir) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Ok(metadata) if metadata.is_file() => {
            return Err(Failure::PartialSetupRolledBack {
                // Preserve the existing typed failure for an ordinary blocking
                // file, without staging anything or truncating that file.
                step: "commit".into(),
                source: format!("profile path is an existing file: {}", dir.display()),
            });
        }
        Ok(_) => return Err(Failure::RetainedProfile { path: dir }),
        Err(error) => {
            return Err(Failure::PartialSetupRolledBack {
                step: "inspect profile path".into(),
                source: error.to_string(),
            })
        }
    }
    let _lifecycle = profile_lifecycle_lock(base, app, profile)?;
    let parent = dir
        .parent()
        .map(Path::to_path_buf)
        .unwrap_or_else(|| base.to_path_buf());
    let stage = parent.join(format!(".staging-{profile}-{}", std::process::id()));
    if let Err(e) = stage_profile(&stage, &recipe, profile, badge) {
        let _ = fs::remove_dir_all(&stage);
        return Err(Failure::PartialSetupRolledBack {
            step: "stage".into(),
            source: e.to_string(),
        });
    }
    let mut next = previous.clone();
    next.insert(
        key.clone(),
        Entry {
            app: app.to_string(),
            profile: profile.to_string(),
            badge: badge.map(str::to_string),
            proxy: proxy.map(str::to_string),
            links: BTreeMap::new(),
            link_mode: None,
            oauth_acknowledged: false,
            status: recipe.status.clone(),
        },
    );
    if let Err(f) = save_store(base, &next) {
        let _ = fs::remove_dir_all(&stage);
        return Err(Failure::PartialSetupRolledBack {
            step: "store".into(),
            source: f.to_string(),
        });
    }
    if let Err(e) = fs::rename(&stage, &dir) {
        let _ = save_store(base, &previous);
        let _ = fs::remove_dir_all(&stage);
        return Err(Failure::PartialSetupRolledBack {
            step: "commit".into(),
            source: e.to_string(),
        });
    }
    if let Err(f) = platform::after_commit(base, &dir, &recipe, profile) {
        let _ = fs::remove_dir_all(&dir);
        let _ = save_store(base, &previous);
        return Err(f);
    }
    Ok(dir)
}

/// Verifies that `dir` may be purged: its resolved target must be strictly
/// inside the managed profiles root, and nothing may be running from it.
/// There is no override; purge never deletes outside the root.
fn purge_guard(base: &Path, dir: &Path) -> Result<(), Failure> {
    if fs::symlink_metadata(dir).is_err() {
        return Ok(());
    }
    let root_path = base.join("profiles");
    let root = match fs::canonicalize(&root_path) {
        Ok(r) => r,
        Err(e) => {
            return Err(Failure::IsolationBreachRisk {
                path: root_path,
                why: format!("managed profiles root cannot be resolved: {e}"),
            });
        }
    };
    let target = match fs::canonicalize(dir) {
        Ok(t) => t,
        Err(e) => {
            return Err(Failure::IsolationBreachRisk {
                path: dir.to_path_buf(),
                why: format!("target cannot be resolved: {e}"),
            });
        }
    };
    if !target.starts_with(&root) || target == root {
        return Err(Failure::IsolationBreachRisk {
            path: dir.to_path_buf(),
            why: format!(
                "resolves outside {} (to {})",
                root.display(),
                target.display()
            ),
        });
    }
    let app = dir
        .parent()
        .and_then(|p| p.file_name())
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let profile = dir
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default();
    let pids = locked_pids(base, &app, &profile);
    if !pids.is_empty() {
        return Err(Failure::ProfileLocked {
            profile: dir.to_path_buf(),
            pids,
        });
    }
    Ok(())
}

/// Deletes a profile directory that purge_guard has already verified. A link
/// is unlinked, never followed; a real directory is removed recursively.
fn purge_dir(dir: &Path) -> std::io::Result<()> {
    let md = fs::symlink_metadata(dir)?;
    if md.file_type().is_symlink() {
        #[cfg(windows)]
        {
            return fs::remove_dir(dir).or_else(|_| fs::remove_file(dir));
        }
        #[cfg(not(windows))]
        {
            return fs::remove_file(dir);
        }
    }
    fs::remove_dir_all(dir)
}

pub fn remove_profile(base: &Path, app: &str, profile: &str, purge: bool) -> Result<(), Failure> {
    let _lock = StoreLock::acquire(base)?;
    let previous = load_store(base)?;
    let key = (app.to_string(), profile.to_string());
    if !previous.contains_key(&key) {
        return Err(invalid("profile", 0, format!("no profile {app}/{profile}")));
    }
    let _lifecycle = profile_lifecycle_lock(base, app, profile)?;
    let dir = profile_dir(base, app, profile);
    if purge {
        purge_guard(base, &dir)?;
    }
    let recipe = find_recipe(app)?;
    let mut next = previous.clone();
    next.remove(&key);
    save_store(base, &next)?;
    platform::remove_launcher(base, &dir, &recipe, profile);
    if purge && fs::symlink_metadata(&dir).is_ok() {
        if let Err(e) = purge_dir(&dir) {
            let _ = save_store(base, &previous);
            return Err(Failure::PartialSetupRolledBack {
                step: "purge".into(),
                source: e.to_string(),
            });
        }
    }
    Ok(())
}

#[cfg(unix)]
pub fn link_share(
    base: &Path,
    app: &str,
    profile: &str,
    names: &[String],
) -> Result<Vec<PathBuf>, Failure> {
    let recipe = find_recipe(app)?;
    let dir = profile_dir(base, app, profile).join("data");
    let mut made = vec![];
    for n in names {
        if n.is_empty() || n.contains('/') || n.contains('\\') || n == ".." {
            return Err(invalid(
                "share",
                0,
                format!("'{n}' must be a single directory name"),
            ));
        }
        if !recipe.shareable_paths.iter().any(|s| s == n) {
            return Err(Failure::IsolationBreachRisk {
                path: dir.join(n),
                why: format!(
                    "'{n}' is not shareable for {app} (shareable: {})",
                    recipe.shareable_paths.join(", ")
                ),
            });
        }
        let shared = base.join("shared").join(app).join(n);
        fs::create_dir_all(shared.parent().unwrap()).map_err(|e| {
            Failure::PartialSetupRolledBack {
                step: "link".into(),
                source: e.to_string(),
            }
        })?;
        if !shared.exists() {
            fs::create_dir_all(&shared).map_err(|e| Failure::PartialSetupRolledBack {
                step: "link".into(),
                source: e.to_string(),
            })?;
        }
        let target = dir.join(n);
        if target.symlink_metadata().is_ok() {
            fs::remove_dir_all(&target)
                .or_else(|_| fs::remove_file(&target))
                .map_err(|e| Failure::PartialSetupRolledBack {
                    step: "link".into(),
                    source: e.to_string(),
                })?;
        }
        std::os::unix::fs::symlink(&shared, &target).map_err(|e| {
            Failure::PartialSetupRolledBack {
                step: "link".into(),
                source: e.to_string(),
            }
        })?;
        made.push(target);
    }
    Ok(made)
}

#[cfg(not(unix))]
pub fn link_share(_b: &Path, _a: &str, _p: &str, _n: &[String]) -> Result<Vec<PathBuf>, Failure> {
    Err(Failure::EnvUnsupported {
        missing: "link needs POSIX symlinks, which this platform does not have".into(),
        fix: "run link on Linux or macOS".into(),
    })
}

pub fn os_key() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

#[derive(Debug, PartialEq)]
pub struct CommandSpec {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

/// Finds the app binary: an explicit override first (must be a file), then the
/// recipe's candidates for this OS (absolute paths directly, bare names on
/// PATH). Missing => BinaryNotFound listing every path probed.
pub fn resolve_executable(
    recipe: &Recipe,
    override_path: Option<&Path>,
) -> Result<PathBuf, Failure> {
    if let Some(p) = override_path {
        if p.is_file() {
            platform::check_supported(p)?;
            if recipe.id == "vscode" {
                vscode::check_profile_data_override(Some(p))?;
            }
            return Ok(p.to_path_buf());
        }
        return Err(Failure::BinaryNotFound {
            app: recipe.id.clone(),
            checked: vec![p.to_path_buf()],
        });
    }
    let (found, checked) = platform::resolve(recipe);
    match found {
        Some(p) => {
            platform::check_supported(&p)?;
            if recipe.id == "vscode" {
                vscode::check_profile_data_override(Some(&p))?;
            }
            Ok(p)
        }
        None => Err(Failure::BinaryNotFound {
            app: recipe.id.clone(),
            checked,
        }),
    }
}

pub fn build_command(
    recipe: &Recipe,
    base: &Path,
    profile: &str,
    sandbox: bool,
    binary_path: Option<&Path>,
) -> Result<CommandSpec, Failure> {
    if recipe.status == Status::Unsupported {
        return Err(Failure::AppUnsupported {
            app: recipe.id.clone(),
            reason: recipe.reason.clone(),
        });
    }
    if recipe.id == "vscode" {
        vscode::check_profile_data_override(binary_path)?;
    }
    let dir = profile_dir(base, &recipe.id, profile).join("data");
    let exe = match binary_path {
        Some(p) => p.to_string_lossy().into_owned(),
        None => recipe
            .executables
            .get(os_key())
            .and_then(|v| v.first())
            .cloned()
            .ok_or_else(|| Failure::BinaryNotFound {
                app: recipe.id.clone(),
                checked: vec![],
            })?,
    };
    let fill = |s: &str| profile_template::expand(s, &dir);
    let mut args: Vec<String> = recipe.args.iter().map(|a| fill(a)).collect();
    if recipe.args.iter().any(|a| a.starts_with("--user-data-dir")) {
        args.push(format!("--class=separately-{}-{}", recipe.id, profile));
    }
    let env: Vec<(String, String)> = recipe
        .env
        .iter()
        .map(|(k, v)| (k.clone(), fill(v)))
        .collect();
    if sandbox {
        if os_key() != "linux" {
            return Err(Failure::EnvUnsupported {
                missing: "--sandbox needs bubblewrap, which is Linux-only".into(),
                fix: "run without --sandbox on macOS and Windows".into(),
            });
        }
        platform::preflight_sandbox()?;
        let home = dir.join("home");
        fs::create_dir_all(&home).map_err(|e| Failure::PartialSetupRolledBack {
            step: "sandbox".into(),
            source: e.to_string(),
        })?;
        let mut extra_binds: Vec<PathBuf> = vec![];
        if let Some(entry) = peek_entry(base, &recipe.id, profile) {
            for source in entry.links.values() {
                let p = PathBuf::from(source);
                let s = p.to_string_lossy().into_owned();
                // A link whose source was deleted on the host is skipped: bwrap
                // would otherwise abort with a raw "Can't find source path".
                if p.is_file()
                    && ["/home/", "/root/", "/tmp/", "/run/"]
                        .iter()
                        .any(|r| s.starts_with(r))
                {
                    extra_binds.push(p);
                }
            }
        }
        let bargs = platform::bwrap_plan(recipe, &dir, &home, &exe, args, extra_binds, env.clone());
        return Ok(CommandSpec {
            program: "bwrap".into(),
            args: bargs,
            env,
        });
    }
    Ok(CommandSpec {
        program: exe,
        args,
        env,
    })
}

fn desktop_value(value: &str) -> String {
    value
        .replace('\\', "\\\\")
        .replace('\n', "\\n")
        .replace('\r', "\\r")
        .replace('\t', "\\t")
}

fn desktop_exec_argument(value: &str) -> String {
    let mut quoted = String::from("\"");
    for ch in value.chars() {
        if matches!(ch, '\\' | '"' | '$' | '`') {
            quoted.push('\\');
        } else if ch == '%' {
            // This is a literal percent, not a launcher field code.
            quoted.push('%');
        }
        quoted.push(ch);
    }
    quoted.push('"');
    // Desktop string unescaping happens before the Exec quoting layer.
    desktop_value(&quoted)
}

pub fn desktop_entry(
    recipe: &Recipe,
    profile: &str,
    icon: &Path,
    executable: &Path,
) -> std::io::Result<String> {
    let binary = executable
        .to_str()
        .filter(|path| executable.is_absolute() && !path.chars().any(char::is_control))
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the Linux launcher requires an absolute UTF-8 Separately executable path without control characters",
            )
        })?;
    let argument = desktop_exec_argument(binary);
    // GIO checks argv[0] before field expansion, and the Exec spec forbids '='
    // in argv[0]. For those cases use a fixed dispatcher and pass the binary
    // as data, never as part of shell source. TryExec checks the real path.
    let command = if binary.contains(['%', '=']) {
        format!(
            "/bin/sh -c {} separately-launcher {argument}",
            desktop_exec_argument(r#"exec "$@""#)
        )
    } else {
        argument
    };
    let class = if recipe.args.iter().any(|a| a.starts_with("--user-data-dir")) {
        format!(" --class=separately-{}-{}", recipe.id, profile)
    } else {
        String::new()
    };
    Ok(format!(
        "[Desktop Entry]\nType=Application\nName={} ({})\nTryExec={}\nExec={command} run {} {}{}\nIcon={}\nStartupWMClass=separately-{}-{}\nCategories=Utility;\n",
        recipe.name,
        profile,
        desktop_value(binary),
        recipe.id,
        profile,
        class,
        desktop_value(&icon.to_string_lossy()),
        recipe.id,
        profile
    ))
}

pub fn badged_svg(name: &str, badge: &str) -> String {
    let initial = name.chars().next().unwrap_or('S');
    format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"128\" height=\"128\"><rect width=\"128\" height=\"128\" rx=\"24\" fill=\"#222\"/><text x=\"64\" y=\"82\" font-size=\"64\" text-anchor=\"middle\" fill=\"#fff\">{initial}</text><circle cx=\"102\" cy=\"102\" r=\"20\" fill=\"{badge}\"/></svg>\n")
}

pub fn macos_plist(recipe: &Recipe, profile: &str) -> String {
    format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict><key>CFBundleName</key><string>{} ({})</string><key>CFBundleIdentifier</key><string>com.separately.{}.{}</string><key>CFBundleExecutable</key><string>launch</string></dict></plist>\n",
        recipe.name, profile, recipe.id, profile)
}

pub fn windows_launcher(recipe: &Recipe, profile: &str) -> String {
    format!("@echo off\r\nrem Separately launcher for {} profile {} (experimental: taskbar AppUserModelID separation not yet verified)\r\nseparately run {} {}\r\n",
        recipe.name, profile, recipe.id, profile)
}

/// Refreshes a registered macOS profile's launcher without recreating the
/// profile or adopting an unowned pre-registration wrapper.
#[cfg(target_os = "macos")]
pub fn refresh_macos_wrapper(base: &Path, app: &str, profile: &str) -> Result<PathBuf, Failure> {
    slug_profile(app)?;
    slug_profile(profile)?;
    let missing = || invalid("profile", 0, format!("no profile {app}/{profile}"));
    let key = (app.to_owned(), profile.to_owned());
    // Do not create a store lock in an unregistered or mistyped store. The
    // second read after the lock protects against a concurrent removal.
    if !load_store(base)?.contains_key(&key) {
        return Err(missing());
    }
    let _lock = StoreLock::acquire(base)?;
    let entry = load_store(base)?.remove(&key).ok_or_else(missing)?;
    let recipe = find_recipe(app)?;
    if recipe.status == Status::Unsupported {
        return Err(Failure::AppUnsupported {
            app: app.to_owned(),
            reason: recipe.reason.clone(),
        });
    }
    let dir = profile_dir(base, app, profile);
    // A registration is attached only to real data managed by this store.
    // Do not create a missing profile or follow an external data-root link.
    let expected = fs::canonicalize(base).map(|store| profile_dir(&store, app, profile));
    if !matches!((fs::canonicalize(&dir), expected), (Ok(actual), Ok(expected)) if actual == expected)
        || !fs::symlink_metadata(&dir).is_ok_and(|metadata| metadata.is_dir())
        || !fs::symlink_metadata(dir.join("data")).is_ok_and(|metadata| metadata.is_dir())
    {
        return Err(Failure::IsolationBreachRisk {
            path: dir,
            why: "expected a real profile and data directory in this store".into(),
        });
    }
    let _lifecycle = profile_lifecycle_lock(base, app, profile)?;
    let pids = locked_pids(base, app, profile);
    if !pids.is_empty() {
        return Err(Failure::ProfileLocked { profile: dir, pids });
    }
    let badge = entry
        .badge
        .as_deref()
        .and_then(badge_colour)
        .unwrap_or(DEFAULT_BADGE);
    platform::refresh_wrapper(base, &dir, &recipe, profile, badge)
}

#[cfg(not(target_os = "macos"))]
pub fn refresh_macos_wrapper(_base: &Path, app: &str, _profile: &str) -> Result<PathBuf, Failure> {
    Err(Failure::AppUnsupported {
        app: app.to_owned(),
        reason: "wrapper-refresh is only available on macOS".into(),
    })
}

pub fn write_launcher(
    base: &Path,
    recipe: &Recipe,
    profile: &str,
    badge: Option<&str>,
) -> Result<PathBuf, Failure> {
    let dir = profile_dir(base, &recipe.id, profile);
    let path = write_launcher_into(&dir, recipe, profile, badge).map_err(|e| {
        Failure::PartialSetupRolledBack {
            step: "launcher".into(),
            source: e.to_string(),
        }
    })?;
    #[cfg(target_os = "macos")]
    {
        let _ = path;
        platform::after_commit(base, &dir, recipe, profile)?;
        platform::launcher_path(base, &dir, recipe, profile).ok_or_else(|| {
            Failure::PartialSetupRolledBack {
                step: "read macOS wrapper registration".into(),
                source: "wrapper receipt is missing".into(),
            }
        })
    }
    #[cfg(not(target_os = "macos"))]
    Ok(path)
}

fn write_launcher_into(
    dir: &Path,
    recipe: &Recipe,
    profile: &str,
    badge: Option<&str>,
) -> std::io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let icon = dir.join("icon.svg");
    fs::write(&icon, badged_svg(&recipe.name, badge.unwrap_or("#e11d48")))?;
    let rgb = badge.and_then(badge_colour).unwrap_or(DEFAULT_BADGE);
    let ico = dir.join("icon.ico");
    fs::write(&ico, badged_ico(rgb))?;
    #[cfg(target_os = "macos")]
    {
        let _ = profile;
        let icns = dir.join("icon.icns");
        fs::write(&icns, badged_icns(rgb))?;
        Ok(icns)
    }
    #[cfg(not(target_os = "macos"))]
    platform::write_launcher(dir, recipe, profile, &ico)
}

fn stage_profile(
    stage: &Path,
    recipe: &Recipe,
    profile: &str,
    badge: Option<&str>,
) -> std::io::Result<()> {
    fs::create_dir_all(stage.join("data"))?;
    write_launcher_into(stage, recipe, profile, badge)?;
    Ok(())
}

fn check_store(base: &Path) -> Result<usize, String> {
    let path = store_path(base);
    let text = match fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(0),
        Err(e) => return Err(e.to_string()),
    };
    let value = parse_json_text(&text)?;
    let entries = store_from_json(value)?;
    Ok(entries.len())
}

pub struct SchemaFacts {
    pub required: Vec<String>,
    pub properties: Vec<String>,
    pub status: Vec<String>,
    pub oauth_mode: Vec<String>,
    pub verification_required: Vec<String>,
    pub verification_tier: Vec<String>,
    pub verification_os: Vec<String>,
}

/// Extracts the parts of recipe-v1.schema.json that the Rust validator
/// enforces: required keys, closed key sets, and their enums.
pub fn schema_facts(text: &str) -> Result<SchemaFacts, Failure> {
    let value = parse_json_text(text).map_err(|why| invalid("schema-file", 0, why))?;
    let Json::Obj(m) = value else {
        return Err(invalid("schema-file", 0, "expected an object"));
    };
    let list = |v: &Json| -> Vec<String> {
        match v {
            Json::Arr(items) => items
                .iter()
                .filter_map(|item| match item {
                    Json::Str(s) => Some(s.clone()),
                    _ => None,
                })
                .collect(),
            _ => vec![],
        }
    };
    let required = m.get("required").map(list).unwrap_or_default();
    let props = match m.get("properties") {
        Some(Json::Obj(p)) => p,
        _ => return Err(invalid("schema-file", 0, "expected a properties object")),
    };
    let enum_of = |properties: &BTreeMap<String, Json>, name: &str| -> Vec<String> {
        match properties.get(name) {
            Some(Json::Obj(prop)) => prop.get("enum").map(list).unwrap_or_default(),
            _ => vec![],
        }
    };
    let verification = match props.get("verification") {
        Some(Json::Obj(v)) => v,
        _ => return Err(invalid("schema-file", 0, "expected verification object")),
    };
    let verification_required = verification.get("required").map(list).unwrap_or_default();
    let verification_props = match verification.get("properties") {
        Some(Json::Obj(p)) => p,
        _ => {
            return Err(invalid(
                "schema-file",
                0,
                "expected verification properties object",
            ))
        }
    };
    let verification_tier = enum_of(verification_props, "tier");
    let verification_os = match verification_props.get("verified_os") {
        Some(Json::Obj(os)) => match os.get("items") {
            Some(Json::Obj(item)) => item.get("enum").map(list).unwrap_or_default(),
            _ => vec![],
        },
        _ => vec![],
    };
    Ok(SchemaFacts {
        required,
        properties: props.keys().cloned().collect(),
        status: enum_of(props, "status"),
        oauth_mode: enum_of(props, "oauth_mode"),
        verification_required,
        verification_tier,
        verification_os,
    })
}

pub struct Report {
    pub lines: Vec<String>,
    pub code: i32,
}

/// Read-only health report for the store, the recipe registry and the
/// platform prerequisites. Exit codes: 0 healthy, 11 missing isolation
/// dependency, 12 invalid recipe, 13 damaged store.
pub fn doctor(base: &Path) -> Report {
    let mut lines = vec![];
    let mut store_broken = false;
    let mut recipes_broken = false;
    match fs::read_dir(base) {
        Ok(_) => lines.push(format!("ok   store dir: {} is readable", base.display())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => lines.push(format!(
            "warn store dir: {} does not exist yet (created on first add)",
            base.display()
        )),
        Err(e) => {
            store_broken = true;
            lines.push(format!(
                "fail store dir: {} cannot be read: {e}",
                base.display()
            ));
        }
    }
    match check_store(base) {
        Ok(0) => lines.push("ok   store file: no profiles yet".to_string()),
        Ok(n) => lines.push(format!("ok   store file: {n} profile(s)")),
        Err(why) => {
            store_broken = true;
            lines.push(format!("fail store file: profiles.json is invalid: {why}"));
        }
    }
    match recipe_listings() {
        Ok(listings) => {
            let n = listings.len();
            lines.push(format!("ok   recipes: {n} valid"));
            for listing in &listings {
                if listing.source != "local" {
                    continue;
                }
                if listing.overrides_bundled {
                    lines.push(format!(
                        "warn recipe {}: source: local (overrides bundled recipe)",
                        listing.recipe.id
                    ));
                } else {
                    lines.push(format!("ok   recipe {}: source: local", listing.recipe.id));
                }
            }
        }
        Err(f) => {
            recipes_broken = true;
            lines.push(format!("fail recipes: {f}"));
        }
    }
    let isolation_missing = platform::doctor_checks(&mut lines);
    let code = if recipes_broken {
        12
    } else if isolation_missing {
        11
    } else if store_broken {
        13
    } else {
        0
    };
    Report { lines, code }
}

pub fn probe_env_doctor() -> Report {
    let mut lines = vec![];
    let missing = probe::doctor_probe_env(&mut lines);
    let code = if missing { 11 } else { 0 };
    Report { lines, code }
}

fn peek_entry(base: &Path, app: &str, profile: &str) -> Option<Entry> {
    let text = fs::read_to_string(store_path(base)).ok()?;
    let value = parse_json_text(&text).ok()?;
    let entries = store_from_json(value).ok()?;
    entries
        .get(&(app.to_string(), profile.to_string()))
        .cloned()
}

/// The launch plan plus the profile's stored environment: a per-profile
/// proxy is injected as HTTP_PROXY / HTTPS_PROXY.
pub fn plan_spec(
    recipe: &Recipe,
    base: &Path,
    profile: &str,
    sandbox: bool,
    binary_path: Option<&Path>,
) -> Result<CommandSpec, Failure> {
    let mut spec = build_command(recipe, base, profile, sandbox, binary_path)?;
    if let Some(entry) = peek_entry(base, &recipe.id, profile) {
        if let Some(proxy) = entry.proxy {
            spec.env.push(("HTTP_PROXY".into(), proxy.clone()));
            spec.env.push(("HTTPS_PROXY".into(), proxy));
        }
    }
    spec.env.sort();
    Ok(spec)
}

pub fn plan_json(
    recipe: &Recipe,
    base: &Path,
    profile: &str,
    sandbox: bool,
    binary_path: Option<&Path>,
) -> Result<String, Failure> {
    let spec = plan_spec(recipe, base, profile, sandbox, binary_path)?;
    let binary = match binary_path {
        Some(p) => p.display().to_string(),
        None => spec.program.clone(),
    };
    let data_dir = profile_dir(base, &recipe.id, profile).join("data");
    let isolation_mode = if sandbox { "bubblewrap" } else { "flag-only" };
    let oauth = match recipe.oauth_mode {
        OauthMode::None => "none",
        OauthMode::Loopback => "loopback",
        OauthMode::CustomScheme => "custom-scheme",
    };
    let args: Vec<String> = spec
        .args
        .iter()
        .map(|a| format!("\"{}\"", json_escape(a)))
        .collect();
    let env: Vec<String> = spec
        .env
        .iter()
        .map(|(k, v)| format!("[\"{}\",\"{}\"]", json_escape(k), json_escape(v)))
        .collect();
    #[cfg(target_os = "macos")]
    let wrapper = {
        let dir = profile_dir(base, &recipe.id, profile);
        match platform::launcher_path(base, &dir, recipe, profile) {
            Some(path) => format!(",\"wrapper\":\"{}\"", json_escape(&path.to_string_lossy())),
            None => ",\"wrapper\":null".to_owned(),
        }
    };
    #[cfg(not(target_os = "macos"))]
    let wrapper = String::new();
    Ok(format!(
        "{{\"app\":\"{}\",\"args\":[{}],\"binary\":\"{}\",\"data_dir\":\"{}\",\"env\":[{}],\"isolation_mode\":\"{}\",\"oauth_guidance\":\"{}\",\"oauth_mode\":\"{}\",\"profile\":\"{}\"{}}}\n",
        json_escape(&recipe.id),
        args.join(","),
        json_escape(&binary),
        json_escape(&data_dir.to_string_lossy()),
        env.join(","),
        isolation_mode,
        json_escape(&oauth_guidance(recipe)),
        oauth,
        json_escape(profile),
        wrapper,
    ))
}

pub fn oauth_guidance(recipe: &Recipe) -> String {
    match recipe.oauth_mode {
        OauthMode::CustomScheme => {
            let scheme = if recipe.oauth_scheme.is_empty() {
                format!("{}://", recipe.id)
            } else {
                recipe.oauth_scheme.clone()
            };
            format!(
                "first login opens {scheme} in your default browser: close other {name} instances during sign-in, or copy the callback URL",
                name = recipe.name
            )
        }
        OauthMode::Loopback => {
            "sign-in completes in your default browser on a local port".to_string()
        }
        OauthMode::None => "none".to_string(),
    }
}

fn store_snapshot(base: &Path) -> Result<BTreeMap<(String, String), Entry>, String> {
    let text = match fs::read_to_string(store_path(base)) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeMap::new()),
        Err(e) => return Err(e.to_string()),
    };
    let value = parse_json_text(&text)?;
    store_from_json(value)
}

pub fn oauth_acknowledged(base: &Path, app: &str, profile: &str) -> bool {
    peek_entry(base, app, profile)
        .map(|e| e.oauth_acknowledged)
        .unwrap_or(false)
}

pub fn running_profiles(base: &Path, app: &str) -> Vec<String> {
    let mut out = vec![];
    let Ok(entries) = store_snapshot(base) else {
        return out;
    };
    for (a, p) in entries.keys() {
        if a == app && !locked_pids(base, a, p).is_empty() {
            out.push(p.clone());
        }
    }
    out
}

pub fn ack_oauth(base: &Path, app: &str, profile: &str) -> Result<(), Failure> {
    let _lock = StoreLock::acquire(base)?;
    let previous = load_store(base)?;
    let key = (app.to_string(), profile.to_string());
    if !previous.contains_key(&key) {
        return Err(invalid("profile", 0, format!("no profile {app}/{profile}")));
    }
    let mut next = previous.clone();
    if let Some(e) = next.get_mut(&key) {
        e.oauth_acknowledged = true;
    }
    save_store(base, &next)
}

/// Inputs for the one core launch path shared by the CLI and the tray.
#[derive(Debug, Clone, Default)]
pub struct RunOptions {
    pub sandbox: bool,
    pub stamp_windows: bool,
    pub binary_path: Option<PathBuf>,
    pub ack_oauth: bool,
    pub no_oauth_warn: bool,
}

/// The first-login warning for a custom-URI recipe, before the app starts.
pub fn oauth_run_warning(base: &Path, recipe: &Recipe, profile: &str) -> Option<String> {
    if recipe.oauth_mode != OauthMode::CustomScheme || oauth_acknowledged(base, &recipe.id, profile)
    {
        return None;
    }
    let mut message = format!("warning: {}", oauth_guidance(recipe));
    let others: Vec<String> = running_profiles(base, &recipe.id)
        .into_iter()
        .filter(|p| p != profile)
        .collect();
    if !others.is_empty() {
        message.push_str(&format!(
            "\nnote: another {} profile is running: {}",
            recipe.name,
            others.join(", ")
        ));
    }
    message.push_str(&format!(
        "\nhint: run separately ack-oauth {} {} once signed in",
        recipe.id, profile
    ));
    Some(message)
}

/// The single launch path: resolves the binary, takes the live-profile guard,
/// builds the same plan as `plan --dry-run`, holds the process job, starts the
/// window stamper and D-Bus proxy where supported, and waits for the app.
pub fn launch_profile(
    base: &Path,
    recipe_id: &str,
    profile: &str,
    opts: &RunOptions,
    notify: &mut dyn FnMut(&str),
) -> Result<i32, Failure> {
    let recipe = find_recipe(recipe_id)?;
    #[cfg(not(target_os = "windows"))]
    if opts.stamp_windows {
        return Err(Failure::EnvUnsupported {
            missing: "--stamp-windows needs the Windows shell APIs".into(),
            fix: "run without --stamp-windows on Linux and macOS".into(),
        });
    }
    let exe = resolve_executable(&recipe, opts.binary_path.as_deref())?;
    let _profile = ProfileRun::acquire(base, recipe_id, profile)?;
    let spec = plan_spec(&recipe, base, profile, opts.sandbox, Some(&exe))?;
    let job = Job::new()?;
    let warning = if opts.no_oauth_warn {
        None
    } else {
        oauth_run_warning(base, &recipe, profile)
    };
    if let Some(warning) = warning {
        notify(&warning);
    }
    if opts.ack_oauth {
        let _ = ack_oauth(base, &recipe.id, profile);
    }
    #[cfg(target_os = "linux")]
    let mut dbus_proxy: Option<DbusProxy> = None;
    #[cfg(target_os = "linux")]
    if opts.sandbox {
        if let Ok(addr) = std::env::var("DBUS_SESSION_BUS_ADDRESS") {
            if !addr.is_empty() {
                let socket = dbus_proxy_socket(base, &recipe.id, profile);
                dbus_proxy = Some(start_dbus_proxy(&addr, &socket)?);
            }
        }
    }
    let mut cmd = Command::new(&spec.program);
    cmd.args(&spec.args);
    for (k, v) in &spec.env {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().map_err(|e| Failure::EnvUnsupported {
        missing: format!("could not launch {}: {e}", exe.display()),
        fix: "check that the file is executable for this user".into(),
    })?;
    let _ = job.assign(child.id());
    #[cfg(target_os = "windows")]
    let stamping = recipe.window_stamp || opts.stamp_windows;
    #[cfg(target_os = "windows")]
    let window_watch = if stamping {
        let aumid = format!("Separately.{}.{}", recipe.id, profile);
        let icon = profile_dir(base, &recipe.id, profile).join("icon.ico");
        job.watch_windows(&aumid, &icon)
    } else {
        None
    };
    let status = child.wait().map_err(|e| Failure::EnvUnsupported {
        missing: format!("lost track of the launched app: {e}"),
        fix: "check the process state, then re-run".into(),
    });
    // The window's icon handle must outlive the app: stop the watcher
    // (and destroy the HICON) only once the job is empty.
    job.wait_empty();
    #[cfg(target_os = "windows")]
    if let Some(watch) = window_watch {
        watch.stop();
    }
    #[cfg(target_os = "linux")]
    drop(dbus_proxy);
    Ok(status?.code().unwrap_or(1))
}

fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];
    let mut msg = data.to_vec();
    let bit_len = (data.len() as u64) * 8;
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in msg.chunks(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }
    h.iter().map(|x| format!("{x:08x}")).collect()
}

fn is_auth_path(recipe: &Recipe, rel: &str) -> bool {
    let lower = rel.replace('\\', "/").to_ascii_lowercase();
    let banned = [
        "cookies",
        "local storage",
        "session storage",
        "indexeddb",
        "login data",
        "web data",
        "network",
        "keychain",
        "keyring",
        "tokens",
        "credentials",
    ];
    if banned.iter().any(|b| lower.contains(b)) {
        return true;
    }
    if lower.ends_with(".ldb") {
        return true;
    }
    recipe.sensitive_paths.iter().any(|s| {
        let s = s.to_ascii_lowercase();
        lower == s || lower.starts_with(&format!("{s}/")) || lower.contains(&format!("/{s}"))
    })
}

fn clean_rel(rel: &str) -> Option<PathBuf> {
    if rel.is_empty() {
        return None;
    }
    let p = Path::new(rel);
    if p.is_absolute() {
        return None;
    }
    let s = rel.replace('\\', "/");
    if s.contains(':') {
        return None;
    }
    let mut out = PathBuf::new();
    for part in s.split('/') {
        match part {
            "" | "." => {}
            ".." => return None,
            other => out.push(other),
        }
    }
    if out.as_os_str().is_empty() {
        None
    } else {
        Some(out)
    }
}

fn remove_link(target: &Path) -> std::io::Result<()> {
    let md = fs::symlink_metadata(target)?;
    if md.file_type().is_symlink() {
        #[cfg(windows)]
        {
            return fs::remove_dir(target).or_else(|_| fs::remove_file(target));
        }
        #[cfg(not(windows))]
        {
            return fs::remove_file(target);
        }
    }
    if md.is_dir() {
        fs::remove_dir_all(target)
    } else {
        fs::remove_file(target)
    }
}

#[cfg(unix)]
fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (fs::metadata(a), fs::metadata(b)) {
        (Ok(x), Ok(y)) => x.dev() == y.dev() && x.ino() == y.ino(),
        _ => false,
    }
}

#[cfg(not(unix))]
fn same_file(_a: &Path, _b: &Path) -> bool {
    false
}

fn link_one(source: &Path, target: &Path, mode: &mut Option<String>) -> Result<(), Failure> {
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(source, target).map_err(|e| {
            Failure::PartialSetupRolledBack {
                step: "link".into(),
                source: e.to_string(),
            }
        })?;
        *mode = Some("symlink".into());
        Ok(())
    }
    #[cfg(windows)]
    {
        match std::os::windows::fs::symlink_file(source, target) {
            Ok(()) => {
                *mode = Some("symlink".into());
                Ok(())
            }
            Err(e) if e.raw_os_error() == Some(1314) => {
                if source.is_dir() {
                    return Err(Failure::EnvUnsupported {
                        missing: "directory symlinks need Developer Mode or elevation".into(),
                        fix: "enable Developer Mode, or unlink --copy".into(),
                    });
                }
                std::fs::hard_link(source, target).map_err(|e| {
                    Failure::PartialSetupRolledBack {
                        step: "link".into(),
                        source: e.to_string(),
                    }
                })?;
                *mode = Some("hardlink".into());
                Ok(())
            }
            Err(e) => Err(Failure::PartialSetupRolledBack {
                step: "link".into(),
                source: e.to_string(),
            }),
        }
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = (source, target, mode);
        Err(Failure::EnvUnsupported {
            missing: "no symlinks on this platform".into(),
            fix: "use macOS, Linux or Windows".into(),
        })
    }
}

pub struct LinkOptions<'a> {
    pub names: &'a [String],
    pub source: Option<&'a Path>,
    pub replace: bool,
    pub unsafe_allow_auth: bool,
}

pub fn link_profile(
    base: &Path,
    app: &str,
    profile: &str,
    opts: &LinkOptions,
) -> Result<(Vec<String>, bool), Failure> {
    let recipe = find_recipe(app)?;
    let _lock = StoreLock::acquire(base)?;
    let previous = load_store(base)?;
    let key = (app.to_string(), profile.to_string());
    let Some(entry) = previous.get(&key) else {
        return Err(invalid("profile", 0, format!("no profile {app}/{profile}")));
    };
    let data = profile_dir(base, app, profile).join("data");
    if !data.is_dir() {
        return Err(invalid(
            "profile",
            0,
            format!("no profile data dir for {app}/{profile}"),
        ));
    }
    let names: Vec<String> = if opts.names.is_empty() {
        recipe.shareable_paths.clone()
    } else {
        opts.names.to_vec()
    };
    if names.is_empty() {
        return Err(invalid(
            "share",
            0,
            "no shareable paths to link".to_string(),
        ));
    }
    let source_root = match opts.source {
        Some(s) => s.to_path_buf(),
        None => base.join("shared").join(app),
    };
    if !source_root.is_dir() {
        return Err(invalid(
            "source",
            0,
            format!("{} is not a directory", source_root.display()),
        ));
    }
    let canonical_source_root =
        fs::canonicalize(&source_root).map_err(|e| Failure::PartialSetupRolledBack {
            step: "link".into(),
            source: e.to_string(),
        })?;
    let mut created: Vec<PathBuf> = vec![];
    let mut links = entry.links.clone();
    let mut mode: Option<String> = entry.link_mode.clone();
    let mut failure: Option<Failure> = None;
    for name in &names {
        let step = (|| -> Result<(), Failure> {
            let Some(rel) = clean_rel(name) else {
                return Err(Failure::IsolationBreachRisk {
                    path: data.join(name),
                    why: format!("'{name}' is not a safe relative path"),
                });
            };
            if is_auth_path(&recipe, name) && !opts.unsafe_allow_auth {
                return Err(Failure::IsolationBreachRisk {
                    path: data.join(name),
                    why: format!("'{name}' is an auth or session path (--unsafe-allow-auth)"),
                });
            }
            let source = source_root.join(&rel);
            if !source.exists() {
                return Err(invalid(
                    "share",
                    0,
                    format!("{} does not exist", source.display()),
                ));
            }
            let canonical =
                fs::canonicalize(&source).map_err(|e| Failure::PartialSetupRolledBack {
                    step: "link".into(),
                    source: e.to_string(),
                })?;
            if !canonical.starts_with(&canonical_source_root) {
                return Err(Failure::IsolationBreachRisk {
                    path: source,
                    why: "resolves outside the source directory".to_string(),
                });
            }
            let target = data.join(&rel);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(|e| Failure::PartialSetupRolledBack {
                    step: "link".into(),
                    source: e.to_string(),
                })?;
            }
            if fs::symlink_metadata(&target).is_ok() {
                let same = fs::read_link(&target).map(|t| t == source).unwrap_or(false);
                if !same {
                    if !opts.replace {
                        return Err(Failure::IsolationBreachRisk {
                            path: target,
                            why: "already exists and differs; pass --replace".to_string(),
                        });
                    }
                    remove_link(&target).map_err(|e| Failure::PartialSetupRolledBack {
                        step: "link".into(),
                        source: e.to_string(),
                    })?;
                } else {
                    links.insert(name.clone(), source.to_string_lossy().into_owned());
                    return Ok(());
                }
            }
            link_one(&source, &target, &mut mode)?;
            created.push(target);
            links.insert(name.clone(), source.to_string_lossy().into_owned());
            Ok(())
        })();
        if let Err(f) = step {
            failure = Some(f);
            break;
        }
    }
    if let Some(f) = failure {
        for t in &created {
            let _ = remove_link(t);
        }
        return Err(f);
    }
    let mut next = previous.clone();
    if let Some(e) = next.get_mut(&key) {
        e.links = links;
        e.link_mode = mode.clone();
    }
    if let Err(f) = save_store(base, &next) {
        for t in &created {
            let _ = remove_link(t);
        }
        return Err(Failure::PartialSetupRolledBack {
            step: "link".into(),
            source: f.to_string(),
        });
    }
    Ok((names, mode.as_deref() == Some("hardlink")))
}

pub fn unlink_profile(
    base: &Path,
    app: &str,
    profile: &str,
    names: &[String],
    copy: bool,
) -> Result<Vec<String>, Failure> {
    let _lock = StoreLock::acquire(base)?;
    let previous = load_store(base)?;
    let key = (app.to_string(), profile.to_string());
    let Some(entry) = previous.get(&key) else {
        return Err(invalid("profile", 0, format!("no profile {app}/{profile}")));
    };
    let data = profile_dir(base, app, profile).join("data");
    let wanted: Vec<String> = if names.is_empty() {
        entry.links.keys().cloned().collect()
    } else {
        names.to_vec()
    };
    let mut links = entry.links.clone();
    let mut done = vec![];
    for name in &wanted {
        let Some(rel) = clean_rel(name) else {
            return Err(Failure::IsolationBreachRisk {
                path: data.join(name),
                why: format!("'{name}' is not a safe relative path"),
            });
        };
        let target = data.join(&rel);
        if fs::symlink_metadata(&target).is_err() {
            links.remove(name);
            continue;
        }
        if copy {
            let is_dir = fs::metadata(&target).map(|m| m.is_dir()).unwrap_or(false);
            if is_dir {
                return Err(invalid(
                    "share",
                    0,
                    format!("cannot --copy directory '{name}'"),
                ));
            }
            let bytes = fs::read(&target).map_err(|e| Failure::PartialSetupRolledBack {
                step: "unlink".into(),
                source: e.to_string(),
            })?;
            let tmp = target.with_extension("separately-tmp");
            fs::write(&tmp, &bytes).map_err(|e| Failure::PartialSetupRolledBack {
                step: "unlink".into(),
                source: e.to_string(),
            })?;
            remove_link(&target).map_err(|e| Failure::PartialSetupRolledBack {
                step: "unlink".into(),
                source: e.to_string(),
            })?;
            fs::rename(&tmp, &target).map_err(|e| Failure::PartialSetupRolledBack {
                step: "unlink".into(),
                source: e.to_string(),
            })?;
        } else {
            remove_link(&target).map_err(|e| Failure::PartialSetupRolledBack {
                step: "unlink".into(),
                source: e.to_string(),
            })?;
        }
        links.remove(name);
        done.push(name.clone());
    }
    let mut next = previous.clone();
    if let Some(e) = next.get_mut(&key) {
        e.links = links;
        if e.links.is_empty() {
            e.link_mode = None;
        }
    }
    save_store(base, &next)?;
    Ok(done)
}

pub fn diff_profile(base: &Path, app: &str, profile: &str, json: bool) -> Result<String, Failure> {
    let recipe = find_recipe(app)?;
    let previous = load_store(base)?;
    let key = (app.to_string(), profile.to_string());
    let Some(entry) = previous.get(&key) else {
        return Err(invalid("profile", 0, format!("no profile {app}/{profile}")));
    };
    let data = profile_dir(base, app, profile).join("data");
    let source_root = base.join("shared").join(app);
    let mut names: Vec<String> = recipe.shareable_paths.clone();
    for k in entry.links.keys() {
        if !names.contains(k) {
            names.push(k.clone());
        }
    }
    names.sort();
    let mut rows: Vec<(String, &str, i64, String, String)> = vec![];
    for name in &names {
        let target = data.join(name);
        let source = match entry.links.get(name) {
            Some(s) => PathBuf::from(s),
            None => source_root.join(name),
        };
        let mut delta = 0i64;
        let mut hp = String::new();
        let mut hs = String::new();
        let class = match fs::symlink_metadata(&target) {
            Err(_) => {
                if source.exists() {
                    "missing_in_profile"
                } else {
                    "missing_in_source"
                }
            }
            Ok(m) => {
                if m.file_type().is_symlink() {
                    match fs::read_link(&target) {
                        Ok(d) if d.exists() => {
                            hs = fs::read(&d).map(|b| sha256_hex(&b)).unwrap_or_default();
                            "linked"
                        }
                        _ => "broken_link",
                    }
                } else if !source.exists() {
                    "missing_in_source"
                } else if same_file(&target, &source) {
                    "linked"
                } else {
                    let pb = fs::read(&target).unwrap_or_default();
                    let sb = fs::read(&source).unwrap_or_default();
                    hp = sha256_hex(&pb);
                    hs = sha256_hex(&sb);
                    delta = pb.len() as i64 - sb.len() as i64;
                    if hp == hs {
                        "identical"
                    } else {
                        "diverged"
                    }
                }
            }
        };
        rows.push((name.clone(), class, delta, hp, hs));
    }
    if json {
        let items: Vec<String> = rows
            .iter()
            .map(|(n, c, d, hp, hs)| {
                format!(
                    "{{\"class\":\"{}\",\"name\":\"{}\",\"sha256_profile\":\"{}\",\"sha256_source\":\"{}\",\"size_delta\":{}}}",
                    c,
                    json_escape(n),
                    hp,
                    hs,
                    d
                )
            })
            .collect();
        Ok(format!("{{\"entries\":[{}]}}\n", items.join(",")))
    } else {
        let mut out = String::new();
        for (n, c, d, ..) in &rows {
            if *c == "diverged" {
                out.push_str(&format!("{n}: {c} ({d:+} bytes)\n"));
            } else {
                out.push_str(&format!("{n}: {c}\n"));
            }
        }
        Ok(out)
    }
}
