use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

mod config_link;
mod config_unlink;
mod store_lock;
use store_lock::{ExclusiveLease, StoreLock};

mod badge;
mod catalog;
mod docs;
mod drift;
mod platform;
mod probe;
mod profile_create;
mod profile_purge;
mod profile_template;
mod proxy;
mod recipes;
mod runtime_marker;
mod secret_scan;
mod tray;
mod vscode;

pub use badge::{badge_colour, badge_rgba, badged_icns, badged_ico, badged_png, DEFAULT_BADGE};
pub use docs::{docs_gen, generated_docs, html_escape};
pub use platform::{preflight_sandbox, Job, WindowWatch};
pub use probe::{
    check_probe_outputs, derive_recipe_id, doctor_probe_env, probe_path, probe_preflight,
    render_recipe, render_recipe_verified, render_report, run_ladder, validate_recipe_id,
    verify_candidate, write_recipe_atomic, write_report_atomic, CandidateStrategy, Confidence,
    Framework, LadderResult, LeakEntry, ProbeFingerprint, ProgressStream, ReportData,
    VerifyAttempt, DEFAULT_PROBE_TIMEOUT_SECS, STABILIZATION_MILLIS,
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
    LauncherUnverified {
        path: PathBuf,
    },
    LauncherRefreshPending {
        path: PathBuf,
        why: String,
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
            Failure::LauncherUnverified { .. } => 32,
            Failure::LauncherRefreshPending { .. } => 33,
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
            Failure::LauncherUnverified { .. } => "LAUNCHER_UNVERIFIED",
            Failure::LauncherRefreshPending { .. } => "LAUNCHER_REFRESH_PENDING",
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
            Failure::LauncherUnverified { .. } =>
                "use separately run <app> <profile> in the intended store; do not recreate the profile to repair the shortcut".into(),
            Failure::LauncherRefreshPending { .. } =>
                "re-run wrapper-refresh from the intended executable and store to finalize the menu".into(),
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
            Failure::LauncherUnverified { path } => write!(
                f,
                "{}: cannot verify the existing menu and its receipt; left unchanged",
                path.display()
            ),
            Failure::LauncherRefreshPending { path, why } => write!(
                f,
                "{}: menu installed, ownership update pending ({why})",
                path.display()
            ),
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

/// Reads profile entries and recovers proven corrupt files under the writer lease.
pub fn load_store(base: &Path) -> Result<BTreeMap<(String, String), Entry>, Failure> {
    catalog::load(base)
}

/// Atomically writes profiles.json: a temp file in the same directory, then
/// a rename over the destination.
pub fn save_store(base: &Path, entries: &BTreeMap<(String, String), Entry>) -> Result<(), Failure> {
    fs::create_dir_all(base).map_err(|e| Failure::PartialSetupRolledBack {
        step: "store".into(),
        source: e.to_string(),
    })?;
    let path = store_path(base);
    catalog::verify_regular_or_missing(&path)?;
    let tmp =
        store_lock::stage_file(base, "profiles", store_json(entries).as_bytes()).map_err(|e| {
            Failure::PartialSetupRolledBack {
                step: "store".into(),
                source: e.to_string(),
            }
        })?;
    if let Err(failure) = catalog::verify_regular_or_missing(&path) {
        let _ = fs::remove_file(&tmp);
        return Err(failure);
    }
    if let Err(e) = fs::rename(&tmp, path) {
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

/// Legacy profile socket path; live launches use a private runtime path.
pub fn dbus_proxy_socket(base: &Path, app: &str, profile: &str) -> PathBuf {
    profile_dir(base, app, profile)
        .join("data")
        .join("dbus-proxy.sock")
}

fn parse_pids(text: &str) -> Vec<u32> {
    text.lines().filter_map(|l| l.trim().parse().ok()).collect()
}

fn pid_alive(pid: u32) -> bool {
    #[cfg(target_os = "linux")]
    {
        platform::pid_is_alive(pid)
    }
    #[cfg(target_os = "windows")]
    {
        Command::new("tasklist")
            .args(["/FI", &format!("PID eq {pid}"), "/NH"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).contains(&pid.to_string()))
            .unwrap_or(false)
    }
    #[cfg(not(any(target_os = "linux", target_os = "windows")))]
    {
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
fn profile_lifecycle_lock(
    base: &Path,
    app: &str,
    profile: &str,
) -> Result<ExclusiveLease, Failure> {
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
        Ok(()) => {
            let lease = ExclusiveLease::from_locked(file);
            #[cfg(target_os = "linux")]
            if platform::desktop_worker_running(base, app, profile)? {
                return Err(Failure::ProfileLocked {
                    profile: profile_path,
                    pids: locked_pids(base, app, profile),
                });
            }
            Ok(lease)
        }
        Err(fs::TryLockError::WouldBlock) => Err(Failure::ProfileLocked {
            profile: profile_path,
            pids: locked_pids(base, app, profile),
        }),
        Err(fs::TryLockError::Error(e)) => Err(lock_error(e)),
    }
}

/// Owns the profile until the app (including its tracked process tree) stops.
pub struct ProfileRun {
    marker: runtime_marker::OwnedMarker,
    _lock: ExclusiveLease,
}

impl ProfileRun {
    pub fn acquire(base: &Path, app: &str, profile: &str) -> Result<Self, Failure> {
        let lock = profile_lifecycle_lock(base, app, profile)?;
        if !load_store(base)?.contains_key(&(app.to_string(), profile.to_string())) {
            return Err(invalid("profile", 0, format!("no profile {app}/{profile}")));
        }
        let dir = profile_dir(base, app, profile);
        // A recorded catalog entry is not permission to launch through a
        // redirected profile data path or recreate data that has gone missing.
        config_link::verify_data_directory(base, &dir.join("data"))?;
        let marker = runtime_marker::OwnedMarker::publish(base, &dir, std::process::id())?;
        Ok(Self {
            marker,
            _lock: lock,
        })
    }
}

impl Drop for ProfileRun {
    fn drop(&mut self) {
        // The marker is removed only if it is still ours, before the native
        // lifecycle lease releases. A foreign replacement must survive.
        let _ = self.marker.release();
    }
}

/// Records an explicit lock for compatibility with existing library callers.
pub fn lock_profile(base: &Path, app: &str, profile: &str, pid: u32) -> Result<(), Failure> {
    slug_profile(app)?;
    slug_profile(profile)?;
    runtime_marker::OwnedMarker::publish(base, &profile_dir(base, app, profile), pid).map(|_| ())
}

pub fn unlock_profile(base: &Path, app: &str, profile: &str) -> Result<(), Failure> {
    slug_profile(app)?;
    slug_profile(profile)?;
    runtime_marker::remove_for_pid(base, &profile_dir(base, app, profile), std::process::id())
}

/// PIDs in the profile lockfile that are still alive, sorted.
pub fn locked_pids(base: &Path, app: &str, profile: &str) -> Vec<u32> {
    if slug_profile(app).is_err() || slug_profile(profile).is_err() {
        return Vec::new();
    }
    runtime_marker::live_pids(base, &profile_dir(base, app, profile)).unwrap_or_default()
}

// A read-only observation for UI and OAuth guidance, not an authorization
// grant. Mutation and launch still take the authoritative lifecycle lease.
pub(crate) fn profile_is_running(base: &Path, app: &str, profile: &str) -> Result<bool, Failure> {
    slug_profile(app)?;
    slug_profile(profile)?;
    let controller_running =
        !runtime_marker::live_pids(base, &profile_dir(base, app, profile))?.is_empty();
    #[cfg(target_os = "linux")]
    if !controller_running {
        return platform::desktop_worker_status(base, app, profile);
    }
    Ok(controller_running)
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
    add_profile_with(base, app, profile, badge, proxy, platform::after_commit)
}

fn add_profile_with(
    base: &Path,
    app: &str,
    profile: &str,
    badge: Option<&str>,
    proxy: Option<&str>,
    install: impl FnOnce(&Path, &Path, &Recipe, &str) -> Result<(), Failure>,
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
                "expected an http://, https:// or socks5:// URL",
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
    let setup_error = |e: std::io::Error| Failure::PartialSetupRolledBack {
        step: "profile store resolution".into(),
        source: e.to_string(),
    };
    fs::create_dir_all(base).map_err(setup_error)?;
    let base = fs::canonicalize(base).map_err(setup_error)?;
    let key = (app.to_string(), profile.to_string());
    let duplicate = || {
        invalid(
            "profile",
            0,
            format!("profile {app}/{profile} already exists (remove it first)"),
        )
    };
    // Avoid doing native launcher work for an already registered profile.
    // This snapshot is read-only: only the leased path may back up corruption.
    let before = match catalog::snapshot(&base) {
        Ok(snapshot) => snapshot,
        Err(_) => {
            let lease = StoreLock::acquire(&base)?;
            if lease.root() != base {
                return Err(config_unlink::refuse(
                    &base,
                    "profile store changed during setup",
                ));
            }
            catalog::load_locked(&lease)?
        }
    };
    if before.contains_key(&key) {
        return Err(duplicate());
    }
    let _lifecycle = profile_lifecycle_lock(&base, app, profile)?;

    let mut pending = profile_create::Creation::reserve(&base, app, profile)?;
    let dir = pending.path().to_path_buf();
    // Per-profile setup includes native shell/filesystem operations. The
    // profile lease protects this identity without blocking other names.
    // The catalog is still untouched; clicking a provisional native launcher
    // cannot run this profile while its lifecycle lease is held.
    let prepared = pending
        .prepare(&recipe, badge)
        .and_then(|()| pending.verify())
        .and_then(|()| install(&base, &dir, &recipe, profile));
    if let Err(f) = prepared {
        pending.rollback()?;
        return Err(f);
    }

    let committed = (|| {
        let lease = StoreLock::acquire(&base)?;
        if lease.root() != base {
            return Err(config_unlink::refuse(
                &base,
                "profile store changed before catalog commit",
            ));
        }
        pending.verify()?;
        // Merge into the current catalog, not the snapshot taken before the
        // launcher installed. Independent profiles may have committed since.
        let mut entries = catalog::load_locked(&lease)?;
        if entries.contains_key(&key) {
            return Err(duplicate());
        }
        entries.insert(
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
        save_store(&base, &entries)
    })();
    if let Err(f) = committed {
        // Nothing was committed to the catalog by this attempt. Remove only
        // its verified native launcher and owned files, not any other writer.
        pending.verify()?;
        platform::remove_launcher(&base, &dir, &recipe.id, profile);
        pending.rollback()?;
        return Err(f);
    }
    Ok(dir)
}

pub fn remove_preview(
    base: &Path,
    app: &str,
    profile: &str,
    purge: bool,
) -> Result<Vec<String>, Failure> {
    // Strictly read-only: no catalog lease, no marker, no directory creation,
    // no registry writes, and no launcher or backup mutation.
    let entries = catalog::read_only(base)?;
    let key = (app.to_string(), profile.to_string());
    if !entries.contains_key(&key) {
        return Err(invalid("profile", 0, format!("no profile {app}/{profile}")));
    }
    let dir = profile_dir(base, app, profile);
    if purge {
        // Validate the same anchored directory chain the real purge checks.
        let _ = profile_purge::Guard::capture(base, app, profile)?;
    }
    let mut lines = vec![
        format!("catalog: {app}/{profile}"),
        format!("profile: {}", dir.display()),
    ];
    if purge {
        lines.push(format!("data: {}", dir.join("data").display()));
    }
    lines.extend(platform::removal_preview(base, &dir, app, profile));
    Ok(lines)
}

pub fn remove_profile(base: &Path, app: &str, profile: &str, purge: bool) -> Result<(), Failure> {
    let store = StoreLock::acquire(base)?;
    // A store selected by an alias is fine. Resolve it once using the actual
    // catalog lease, never by interpreting a redirected `profiles` as the root.
    let base = store.root();
    let previous = catalog::load_locked(&store)?;
    let key = (app.to_string(), profile.to_string());
    if !previous.contains_key(&key) {
        return Err(invalid("profile", 0, format!("no profile {app}/{profile}")));
    }
    let _lifecycle = profile_lifecycle_lock(base, app, profile)?;
    let dir = profile_dir(base, app, profile);
    let checked = profile_purge::Guard::capture(base, app, profile);
    let checked = if purge { Some(checked?) } else { checked.ok() };
    if purge && checked.as_ref().is_some_and(profile_purge::Guard::present) {
        let pids = runtime_marker::live_pids(base, &profile_dir(base, app, profile))?;
        if !pids.is_empty() {
            return Err(Failure::ProfileLocked { profile: dir, pids });
        }
    }
    let mut next = previous.clone();
    next.remove(&key);
    save_store(base, &next)?;
    if let Some(checked) = checked {
        if let Err(f) = checked.revalidate() {
            save_store(base, &previous)?;
            return Err(f);
        }
        if purge {
            match checked.erase(|quarantined| {
                // Cleanup reads the moved profile's ownership receipt. A
                // failure before quarantine leaves its launcher byte-for-byte
                // intact, so restoring the catalog also restores usability.
                platform::remove_launcher(base, quarantined, app, profile);
            }) {
                Ok(()) => (),
                Err(profile_purge::EraseError::Unchanged(f)) => {
                    save_store(base, &previous)?;
                    return Err(f);
                }
                Err(profile_purge::EraseError::Quarantined(f)) => return Err(f),
            }
        } else if checked.present() {
            platform::remove_launcher(base, &dir, app, profile);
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
    pub working_dir: Option<PathBuf>,
}

fn absolute_launch_path(path: &Path) -> Result<PathBuf, Failure> {
    std::path::absolute(path).map_err(|error| Failure::EnvUnsupported {
        missing: format!("cannot resolve launch path {}: {error}", path.display()),
        fix: "check the current directory and use an absolute executable or profile path".into(),
    })
}

/// Finds the app binary: an explicit override first (must be a file), then the
/// recipe's candidates for this OS (absolute paths directly, bare names on
/// PATH). Returns an absolute path so spawn uses the same candidate we checked.
pub fn resolve_executable(
    recipe: &Recipe,
    override_path: Option<&Path>,
) -> Result<PathBuf, Failure> {
    let selected = if let Some(path) = override_path {
        let absolute = absolute_launch_path(path)?;
        if !absolute.is_file() {
            return Err(Failure::BinaryNotFound {
                app: recipe.id.clone(),
                checked: vec![path.to_path_buf()],
            });
        }
        absolute
    } else {
        let (found, checked) = platform::resolve(recipe);
        let found = found.ok_or_else(|| Failure::BinaryNotFound {
            app: recipe.id.clone(),
            checked,
        })?;
        absolute_launch_path(&found)?
    };
    platform::check_supported(&selected)?;
    if recipe.id == "vscode" {
        vscode::check_profile_data_override(Some(&selected))?;
    }
    Ok(selected)
}

struct PreparedCommand {
    spec: CommandSpec,
    bwrap: Option<PathBuf>,
    #[cfg(target_os = "linux")]
    dbus_source: Option<usize>,
}

pub fn build_command(
    recipe: &Recipe,
    base: &Path,
    profile: &str,
    sandbox: bool,
    binary_path: Option<&Path>,
) -> Result<CommandSpec, Failure> {
    build_launch_command(recipe, base, profile, sandbox, binary_path, None)
        .map(|prepared| prepared.spec)
}

fn build_launch_command(
    recipe: &Recipe,
    base: &Path,
    profile: &str,
    sandbox: bool,
    binary_path: Option<&Path>,
    profile_proxy: Option<&str>,
) -> Result<PreparedCommand, Failure> {
    if recipe.status == Status::Unsupported {
        return Err(Failure::AppUnsupported {
            app: recipe.id.clone(),
            reason: recipe.reason.clone(),
        });
    }
    // Previews resolve an installed candidate for consistency with `run`.
    // An explicit path still resolves against the caller's directory and may
    // name an executable that is not installed yet.
    let explicit = binary_path.map(absolute_launch_path).transpose()?;
    let selected = match explicit {
        Some(path) => Some(path),
        None => platform::resolve(recipe)
            .0
            .and_then(|found| absolute_launch_path(&found).ok()),
    };
    if recipe.id == "vscode" {
        vscode::check_profile_data_override(selected.as_deref())?;
    }
    let mut dir = profile_dir(base, &recipe.id, profile).join("data");
    // Linux Telegram's legacy importer reads and removes files relative to
    // the initial working directory even when -workdir sets its data root.
    let needs_private_cwd = cfg!(target_os = "linux")
        && (recipe.id == "telegram" || profile_template::has_profile_workdir(&recipe.args));
    let working_dir = if needs_private_cwd {
        dir = absolute_launch_path(&dir)?;
        Some(dir.clone())
    } else {
        None
    };
    let exe = match selected {
        // The bubblewrap plan uses UTF-8 arguments for its read-only bind and
        // target. Refuse rather than rendering a different filesystem path.
        Some(path) if sandbox => {
            path.into_os_string()
                .into_string()
                .map_err(|_| Failure::EnvUnsupported {
                    missing: "the sandboxed executable path is not valid Unicode".into(),
                    fix: "choose a Unicode path for the sandboxed executable".into(),
                })?
        }
        Some(path) => path.to_string_lossy().into_owned(),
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
    let mut args: Vec<String> = recipe
        .args
        .iter()
        .map(|arg| profile_template::expand_arg(arg, &dir))
        .collect::<Result<_, _>>()?;
    if recipe.args.iter().any(|a| a.starts_with("--user-data-dir")) {
        args.push(format!("--class=separately-{}-{}", recipe.id, profile));
    }
    let mut env: Vec<(String, String)> = recipe
        .env
        .iter()
        .map(|(k, v)| (k.clone(), fill(v)))
        .collect();
    if let Some(proxy) = profile_proxy {
        // Resolve the profile preference before rendering either a normal
        // process environment or bwrap's inner environment. Duplicate keys
        // would otherwise let recipe order or an inherited alias win.
        const PROXY_KEYS: [&str; 2] = ["HTTP_PROXY", "HTTPS_PROXY"];
        env.retain(|(key, _)| !PROXY_KEYS.iter().any(|name| key.eq_ignore_ascii_case(name)));
        for key in PROXY_KEYS {
            env.push((key.into(), proxy.into()));
            // Windows environment key matching is case insensitive.
            // Other systems need both spellings for clients such as curl.
            #[cfg(not(windows))]
            env.push((key.to_ascii_lowercase(), proxy.into()));
        }
        env.sort_unstable();
    }
    if sandbox {
        let bwrap = platform::verified_bwrap()?;
        // A plan can name a profile before it exists; only an actual launch
        // may provision its bind source after acquiring the profile guard.
        let home = dir.join("home");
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
        // Bubblewrap inherits the command environment (we do not use
        // --clearenv). Keep potentially authenticated proxy URLs out of
        // its argument vector; launch_profile still supplies the raw env.
        let sandbox_args_env = env
            .iter()
            .filter(|(key, _)| !proxy::is_endpoint_variable(key))
            .cloned()
            .collect();
        let (bargs, _dbus_source) = platform::bwrap_plan(
            recipe,
            &dir,
            &home,
            &exe,
            args,
            extra_binds,
            sandbox_args_env,
        );
        return Ok(PreparedCommand {
            spec: CommandSpec {
                program: "bwrap".into(),
                args: bargs,
                env,
                working_dir,
            },
            bwrap: Some(bwrap),
            #[cfg(target_os = "linux")]
            dbus_source: _dbus_source,
        });
    }
    Ok(PreparedCommand {
        spec: CommandSpec {
            program: exe,
            args,
            env,
            working_dir,
        },
        bwrap: None,
        #[cfg(target_os = "linux")]
        dbus_source: None,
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
    render_desktop_entry(recipe, profile, icon, executable, None)
}

#[cfg(target_os = "linux")]
pub(crate) fn owned_desktop_entry(
    recipe: &Recipe,
    profile: &str,
    icon: &Path,
    executable: &Path,
    store: &Path,
    recipes: &Path,
) -> std::io::Result<String> {
    render_desktop_entry(recipe, profile, icon, executable, Some((store, recipes)))
}

fn render_desktop_entry(
    recipe: &Recipe,
    profile: &str,
    icon: &Path,
    executable: &Path,
    roots: Option<(&Path, &Path)>,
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
    let command = if let Some((store, recipes)) = roots {
        let path_arg = |p: &Path| {
            p.to_str()
                .filter(|text| p.is_absolute() && !text.chars().any(char::is_control))
                .map(desktop_exec_argument)
                .ok_or_else(|| std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "desktop store and recipe roots must be absolute UTF-8 without control characters",
                ))
        };
        let script = desktop_exec_argument(
            r#"export SEPARATELY_HOME="$1" SEPARATELY_RECIPES_DIR="$2"; shift 2; exec "$@""#,
        );
        format!(
            "/bin/sh -c {script} separately-launcher {} {} {argument}",
            path_arg(store)?,
            path_arg(recipes)?,
        )
    } else if binary.contains(['%', '=']) {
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
        desktop_value(&recipe.name),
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

/// Refreshes a registered desktop launcher without recreating the profile
/// or adopting an unowned legacy entry.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub fn refresh_profile_launcher(base: &Path, app: &str, profile: &str) -> Result<PathBuf, Failure> {
    slug_profile(app)?;
    slug_profile(profile)?;
    let missing = || invalid("profile", 0, format!("no profile {app}/{profile}"));
    let key = (app.to_owned(), profile.to_owned());
    // Do not create a store lock in an unregistered or mistyped store. The
    // second read after the lock protects against a concurrent removal.
    if !load_store(base)?.contains_key(&key) {
        return Err(missing());
    }
    let lock = StoreLock::acquire(base)?;
    let entry = catalog::load_locked(&lock)?
        .remove(&key)
        .ok_or_else(missing)?;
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
    let pids = runtime_marker::live_pids(base, &profile_dir(base, app, profile))?;
    if !pids.is_empty() {
        return Err(Failure::ProfileLocked { profile: dir, pids });
    }
    let badge = entry
        .badge
        .as_deref()
        .and_then(badge_colour)
        .unwrap_or(DEFAULT_BADGE);
    #[cfg(target_os = "macos")]
    {
        platform::refresh_wrapper(base, &dir, &recipe, profile, badge)
    }
    #[cfg(target_os = "linux")]
    platform::refresh_menu(base, &dir, &recipe, profile, badge)
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn refresh_profile_launcher(
    _base: &Path,
    app: &str,
    _profile: &str,
) -> Result<PathBuf, Failure> {
    Err(Failure::AppUnsupported {
        app: app.to_owned(),
        reason: "wrapper-refresh is available on Linux and macOS".into(),
    })
}

pub fn write_launcher(
    base: &Path,
    recipe: &Recipe,
    profile: &str,
    badge: Option<&str>,
) -> Result<PathBuf, Failure> {
    let dir = profile_dir(base, &recipe.id, profile);
    write_launcher_icons(&dir, recipe, badge).map_err(|error| Failure::PartialSetupRolledBack {
        step: "launcher icons".into(),
        source: error.to_string(),
    })?;
    platform::after_commit(base, &dir, recipe, profile)?;
    platform::launcher_path(base, &dir, &recipe.id, profile).ok_or_else(|| {
        Failure::PartialSetupRolledBack {
            step: "read launcher registration".into(),
            source: "launcher registration is missing".into(),
        }
    })
}

fn write_launcher_icons(dir: &Path, recipe: &Recipe, badge: Option<&str>) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    fs::write(
        dir.join("icon.svg"),
        badged_svg(&recipe.name, badge.unwrap_or("#e11d48")),
    )?;
    let rgb = badge.and_then(badge_colour).unwrap_or(DEFAULT_BADGE);
    fs::write(dir.join("icon.ico"), badged_ico(rgb))?;
    #[cfg(target_os = "macos")]
    fs::write(dir.join("icon.icns"), badged_icns(rgb))?;
    #[cfg(target_os = "linux")]
    fs::write(dir.join("icon.png"), badged_png(rgb, 128))?;
    Ok(())
}

fn check_store(base: &Path) -> Result<usize, String> {
    catalog::snapshot(base).map(|entries| entries.len())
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
    let entries = catalog::snapshot(base).ok()?;
    entries
        .get(&(app.to_string(), profile.to_string()))
        .cloned()
}

/// User-visible launch plan. Proxy endpoints are useful for diagnostics;
/// authentication details are not. The actual launch keeps the raw env.
pub fn plan_spec(
    recipe: &Recipe,
    base: &Path,
    profile: &str,
    sandbox: bool,
    binary_path: Option<&Path>,
) -> Result<CommandSpec, Failure> {
    let mut spec = plan_launch_spec(recipe, base, profile, sandbox, binary_path)?.spec;
    for (key, value) in &mut spec.env {
        if proxy::is_endpoint_variable(key) {
            *value = proxy::display_endpoint(value);
        }
    }
    Ok(spec)
}

fn plan_launch_spec(
    recipe: &Recipe,
    base: &Path,
    profile: &str,
    sandbox: bool,
    binary_path: Option<&Path>,
) -> Result<PreparedCommand, Failure> {
    let proxy = peek_entry(base, &recipe.id, profile).and_then(|entry| entry.proxy);
    build_launch_command(
        recipe,
        base,
        profile,
        sandbox,
        binary_path,
        proxy.as_deref(),
    )
}

pub fn plan_json(
    recipe: &Recipe,
    base: &Path,
    profile: &str,
    sandbox: bool,
    binary_path: Option<&Path>,
) -> Result<String, Failure> {
    let spec = plan_spec(recipe, base, profile, sandbox, binary_path)?;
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
    #[cfg(any(target_os = "linux", target_os = "macos"))]
    let wrapper = {
        let dir = profile_dir(base, &recipe.id, profile);
        let field = if cfg!(target_os = "macos") {
            "wrapper"
        } else {
            "launcher"
        };
        match platform::launcher_path(base, &dir, &recipe.id, profile) {
            Some(path) => format!(",\"{field}\":\"{}\"", json_escape(&path.to_string_lossy())),
            None => format!(",\"{field}\":null"),
        }
    };
    #[cfg(target_os = "windows")]
    let wrapper = String::new();
    let working_dir = spec.working_dir.as_ref().map_or_else(String::new, |path| {
        format!(
            ",\"working_dir\":\"{}\"",
            json_escape(&path.to_string_lossy())
        )
    });
    Ok(format!(
        "{{\"app\":\"{}\",\"args\":[{}],\"binary\":\"{}\",\"data_dir\":\"{}\",\"env\":[{}],\"isolation_mode\":\"{}\",\"oauth_guidance\":\"{}\",\"oauth_mode\":\"{}\",\"profile\":\"{}\"{}{}}}\n",
        json_escape(&recipe.id),
        args.join(","),
        json_escape(&spec.program),
        json_escape(&data_dir.to_string_lossy()),
        env.join(","),
        isolation_mode,
        json_escape(&oauth_guidance(recipe)),
        oauth,
        json_escape(profile),
        wrapper,
        working_dir,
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

pub fn oauth_acknowledged(base: &Path, app: &str, profile: &str) -> bool {
    peek_entry(base, app, profile)
        .map(|e| e.oauth_acknowledged)
        .unwrap_or(false)
}

pub fn running_profiles(base: &Path, app: &str) -> Vec<String> {
    let mut out = vec![];
    let Ok(entries) = catalog::snapshot(base) else {
        return out;
    };
    for (a, p) in entries.keys() {
        if a == app && matches!(profile_is_running(base, a, p), Ok(true)) {
            out.push(p.clone());
        }
    }
    out
}

pub fn ack_oauth(base: &Path, app: &str, profile: &str) -> Result<(), Failure> {
    let lock = StoreLock::acquire(base)?;
    let previous = catalog::load_locked(&lock)?;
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
/// Maps a launched app's raw exit status out of Separately's own failure-code
/// range so scripts can tell an app exit from a Separately failure. See
/// docs/failure-model.md ("Child exit codes").
pub fn app_exit_code(status: i32) -> i32 {
    if status == 2 || (10..=33).contains(&status) {
        status + 64
    } else {
        status
    }
}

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
    let prepared = plan_launch_spec(&recipe, base, profile, opts.sandbox, Some(&exe))?;
    let PreparedCommand {
        spec,
        bwrap,
        #[cfg(target_os = "linux")]
        dbus_source,
    } = prepared;
    let data = profile_dir(base, &recipe.id, profile).join("data");
    profile_template::prepare_private_recipe_dirs(base, &data, &recipe.env)?;
    #[cfg(target_os = "linux")]
    if opts.sandbox {
        profile_template::prepare_sandbox_home(base, &data)?;
    }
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
    let (spec, dbus_proxy) = match dbus_source {
        Some(index) => {
            let addr =
                std::env::var("DBUS_SESSION_BUS_ADDRESS").map_err(|_| Failure::EnvUnsupported {
                    missing: "D-Bus session address disappeared before launch".into(),
                    fix: "start Separately from an active desktop session".into(),
                })?;
            let proxy = platform::start_private_dbus_proxy(&addr)?;
            let mut spec = spec;
            spec.args[index] = proxy.socket().to_string_lossy().into_owned();
            (spec, Some(proxy))
        }
        None => (spec, None),
    };
    // The display plan is text; execute the validated native path directly,
    // without searching PATH again or replacing non-Unicode bytes.
    let mut cmd = Command::new(bwrap.as_deref().unwrap_or(exe.as_path()));
    if let Some(path) = &spec.working_dir {
        // Recheck before selecting the directory, rather than trusting stale
        // launcher output or following a redirected profile root.
        config_link::verify_data_directory(base, &data)?;
        cmd.current_dir(path);
    }
    cmd.args(&spec.args);
    for (k, v) in &spec.env {
        cmd.env(k, v);
    }
    #[cfg(target_os = "linux")]
    let track_desktop_group = platform::prepare_desktop_group(&mut cmd, opts.sandbox)?;
    #[cfg(target_os = "linux")]
    let _worker_lease = if track_desktop_group {
        Some(platform::lend_desktop_worker_lease(
            &mut cmd, base, recipe_id, profile,
        )?)
    } else {
        None
    };
    let mut child = cmd.spawn().map_err(|e| Failure::EnvUnsupported {
        missing: format!("could not launch {}: {e}", exe.display()),
        fix: "check that the file is executable for this user".into(),
    })?;
    let _ = job.assign(child.id());
    #[cfg(target_os = "linux")]
    let leader = child.id();
    #[cfg(target_os = "windows")]
    let stamping = recipe.window_stamp || opts.stamp_windows;
    #[cfg(target_os = "windows")]
    let window_watch = if stamping {
        let dir = profile_dir(base, &recipe.id, profile);
        platform::registered_app_id(base, &dir, &recipe.id, profile)
            .and_then(|id| job.watch_windows(&id, &dir.join("icon.ico")))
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
    #[cfg(target_os = "linux")]
    if track_desktop_group {
        platform::wait_for_desktop_group(leader);
    }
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
        "local state",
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
    let lock = StoreLock::acquire(base)?;
    let mut next = catalog::load_locked(&lock)?;
    let key = (app.to_string(), profile.to_string());
    let entry = next
        .get(&key)
        .ok_or_else(|| invalid("profile", 0, format!("no profile {app}/{profile}")))?;
    let _lifecycle = profile_lifecycle_lock(base, app, profile)?;
    let pids = runtime_marker::live_pids(base, &profile_dir(base, app, profile))?;
    if !pids.is_empty() {
        return Err(Failure::ProfileLocked {
            profile: profile_dir(base, app, profile),
            pids,
        });
    }
    let names = if opts.names.is_empty() {
        recipe.shareable_paths.clone()
    } else {
        opts.names.to_vec()
    };
    if names.is_empty() {
        return Err(invalid("share", 0, "no shareable paths to link"));
    }
    let source_root = opts
        .source
        .map(Path::to_path_buf)
        .unwrap_or_else(|| base.join("shared").join(app));
    let source_root = fs::canonicalize(&source_root)
        .ok()
        .filter(|p| p.is_dir())
        .ok_or_else(|| {
            invalid(
                "source",
                0,
                format!("{} is not a readable directory", source_root.display()),
            )
        })?;
    let data = profile_dir(base, app, profile).join("data");
    config_link::verify_data_directory(base, &data)?;
    let mut edits = Vec::new();
    for name in &names {
        let rel = clean_rel(name)
            .ok_or_else(|| config_unlink::refuse(&data.join(name), "not a safe relative path"))?;
        let target = data.join(&rel);
        if !opts.unsafe_allow_auth && is_auth_path(&recipe, name) {
            return Err(config_unlink::refuse(
                &target,
                "auth or session path (--unsafe-allow-auth)",
            ));
        }
        let source = fs::canonicalize(source_root.join(&rel)).map_err(|e| {
            invalid(
                "share",
                0,
                format!("{}: {e}", source_root.join(&rel).display()),
            )
        })?;
        let source_rel = source
            .strip_prefix(&source_root)
            .map_err(|_| config_unlink::refuse(&source, "resolves outside the source directory"))?;
        if !opts.unsafe_allow_auth
            && (is_auth_path(&recipe, name) || is_auth_path(&recipe, &source_rel.to_string_lossy()))
        {
            return Err(config_unlink::refuse(
                &target,
                "auth or session path (--unsafe-allow-auth)",
            ));
        }
        edits.push(config_link::Edit::plan(
            base,
            target,
            source,
            entry.links.get(name).map(Path::new),
            opts.replace,
            name,
        )?);
    }
    config_link::validate_relationships(&edits, &data)?;
    let hardlink = config_link::apply(base, &mut edits, |edits| {
        let entry = next.get_mut(&key).expect("validated catalog entry");
        for (name, edit) in names.iter().zip(edits) {
            entry
                .links
                .insert(name.clone(), edit.source().to_string_lossy().into_owned());
        }
        if edits.iter().any(config_link::Edit::is_hardlink) {
            entry.link_mode = Some("hardlink".into());
        } else if entry.link_mode.is_none() {
            entry.link_mode = Some("symlink".into());
        }
        save_store(base, &next)
    })?;
    Ok((names, hardlink))
}

pub fn unlink_profile(
    base: &Path,
    app: &str,
    profile: &str,
    names: &[String],
    copy: bool,
) -> Result<Vec<String>, Failure> {
    let lock = StoreLock::acquire(base)?;
    let previous = catalog::load_locked(&lock)?;
    let key = (app.to_string(), profile.to_string());
    let Some(entry) = previous.get(&key) else {
        return Err(invalid("profile", 0, format!("no profile {app}/{profile}")));
    };
    let _lifecycle = profile_lifecycle_lock(base, app, profile)?;
    let pids = runtime_marker::live_pids(base, &profile_dir(base, app, profile))?;
    if !pids.is_empty() {
        return Err(Failure::ProfileLocked {
            profile: profile_dir(base, app, profile),
            pids,
        });
    }
    let wanted: Vec<String> = if names.is_empty() {
        entry.links.keys().cloned().collect()
    } else {
        names.to_vec()
    };
    let profile_root = profile_dir(base, app, profile);
    let data = profile_root.join("data");
    let mut next = previous.clone();
    let mut paths = std::collections::BTreeSet::new();
    let mut edits = Vec::new();
    let mut done = Vec::new();
    for name in &wanted {
        let path = data.join(name);
        let rel = clean_rel(name)
            .ok_or_else(|| config_unlink::refuse(&path, "not a safe relative path"))?;
        let target = data.join(&rel);
        let source = entry
            .links
            .get(name)
            .ok_or_else(|| config_unlink::refuse(&target, "not a registered shared path"))?;
        let normalized = if cfg!(windows) {
            target.to_string_lossy().to_ascii_lowercase()
        } else {
            target.to_string_lossy().into_owned()
        };
        if !paths.insert(normalized) {
            return Err(config_unlink::refuse(&target, "duplicate requested path"));
        }
        let source = PathBuf::from(source);
        if config_unlink::present_owned(base, &target, &source, copy)? {
            edits.push(config_unlink::Edit::new(target, source));
            done.push(name.clone());
        }
        if let Some(e) = next.get_mut(&key) {
            e.links.remove(name);
        }
    }
    if let Some(e) = next.get_mut(&key).filter(|e| e.links.is_empty()) {
        e.link_mode = None;
    }
    config_unlink::apply(base, &mut edits, copy, || save_store(base, &next))?;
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
    for name in &names {
        let Some(relative) = clean_rel(name) else {
            continue;
        };
        let registered = entry.links.get(name).map(Path::new);
        let default_source = source_root.join(&relative);
        drift::secret_check(
            base,
            name,
            &data.join(&relative),
            registered.unwrap_or(&default_source),
            registered.is_some(),
        )?;
    }
    let rows: Vec<_> = names
        .iter()
        .map(|name| {
            let inspected = match clean_rel(name) {
                None => drift::Drift::skipped("unverified_path"),
                Some(relative) => {
                    let registered = entry.links.get(name).map(Path::new);
                    let default_source = source_root.join(&relative);
                    drift::inspect(
                        base,
                        &data.join(relative),
                        registered.unwrap_or(&default_source),
                        registered.is_some(),
                    )
                }
            };
            (name, inspected)
        })
        .collect();
    if json {
        let items: Vec<String> = rows
            .iter()
            .map(|(name, result)| {
                let reason = result
                    .reason
                    .map(|reason| format!(",\"reason\":\"{reason}\""))
                    .unwrap_or_default();
                format!(
                    "{{\"class\":\"{}\",\"name\":\"{}\",\"sha256_profile\":\"{}\",\"sha256_source\":\"{}\",\"size_delta\":{}{reason}}}",
                    result.class,
                    json_escape(name),
                    result.profile_hash,
                    result.source_hash,
                    result.size_delta
                )
            })
            .collect();
        Ok(format!("{{\"entries\":[{}]}}\n", items.join(",")))
    } else {
        let mut out = String::new();
        for (name, result) in &rows {
            if let Some(reason) = result.reason {
                out.push_str(&format!("{name}: {} ({reason})\n", result.class));
            } else if result.class == "diverged" {
                out.push_str(&format!(
                    "{name}: diverged ({:+} bytes)\n",
                    result.size_delta
                ));
            } else {
                out.push_str(&format!("{name}: {}\n", result.class));
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod catalog_installation_tests {
    use super::*;
    use std::sync::mpsc;
    use std::time::Duration;

    #[test]
    fn late_catalog_conflict_cleans_only_its_own_prepared_profile() {
        let base = std::env::temp_dir().join(format!(
            "separately-catalog-conflict-{}",
            std::process::id()
        ));
        fs::create_dir(&base).unwrap();
        let mut competing = BTreeMap::new();
        let result = add_profile_with(
            &base,
            "cursor",
            "unregistered",
            None,
            None,
            |base, _, _, _| {
                // Simulate an older catalog-only writer that doesn't use the
                // current profile lease. Adding must not overwrite its entry.
                let _lease = StoreLock::acquire(base)?;
                let entry = Entry {
                    app: "cursor".into(),
                    profile: "unregistered".into(),
                    badge: Some("green".into()),
                    proxy: None,
                    links: Default::default(),
                    link_mode: None,
                    oauth_acknowledged: true,
                    status: Status::Untested,
                };
                competing.insert(("cursor".into(), "unregistered".into()), entry);
                save_store(base, &competing)
            },
        );
        assert!(matches!(result, Err(Failure::InvalidInput { .. })));
        let final_state = load_store(&base).unwrap();
        assert!(final_state[&("cursor".into(), "unregistered".into())].oauth_acknowledged);
        assert!(!profile_dir(&base, "cursor", "unregistered").exists());
        fs::remove_dir_all(base).unwrap();
    }

    #[test]
    fn another_profile_can_commit_before_a_blocked_launcher_install_finishes() {
        let base = std::env::temp_dir().join(format!(
            "separately-launcher-contention-{}",
            std::process::id()
        ));
        fs::create_dir(&base).unwrap();
        let (ready_tx, ready_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let other_base = base.clone();
        let slow = std::thread::spawn(move || {
            add_profile_with(&other_base, "cursor", "slow", None, None, |_, _, _, _| {
                ready_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
                Ok(())
            })
        });
        ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let lock = fs::File::options()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(base.join("store.lease"))
            .unwrap();
        let catalog_was_available = lock.try_lock().is_ok();
        let fast = if catalog_was_available {
            lock.unlock().unwrap();
            Some(add_profile_with(
                &base,
                "cursor",
                "fast",
                None,
                None,
                |_, _, _, _| Ok(()),
            ))
        } else {
            None
        };
        let during = load_store(&base).unwrap();
        let early_launch = ProfileRun::acquire(&base, "cursor", "slow").err();
        release_tx.send(()).unwrap();
        let slow = slow.join().unwrap();
        let entries = load_store(&base).unwrap();
        fs::remove_dir_all(&base).unwrap();

        assert!(slow.is_ok(), "{slow:?}");
        assert!(
            catalog_was_available,
            "a slow per-profile launcher installation held the global catalog lease"
        );
        assert!(fast.is_some_and(|result| result.is_ok()));
        assert!(during.contains_key(&("cursor".into(), "fast".into())));
        assert!(!during.contains_key(&("cursor".into(), "slow".into())));
        assert!(matches!(early_launch, Some(Failure::ProfileLocked { .. })));
        assert!(entries.contains_key(&("cursor".into(), "fast".into())));
        assert!(entries.contains_key(&("cursor".into(), "slow".into())));
    }
}
