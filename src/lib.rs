use std::collections::BTreeMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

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
            Failure::IsolationBreachRisk { .. } => 21,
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
            Failure::ProfileLocked { .. } => {
                "close the running profile, or remove its stale lockfile, and re-run".into()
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

#[derive(Debug, Clone)]
pub struct Recipe {
    pub schema: u32,
    pub id: String,
    pub name: String,
    pub status: Status,
    pub oauth_mode: OauthMode,
    pub reason: String,
    pub detect: BTreeMap<String, Vec<String>>,
    pub executables: BTreeMap<String, Vec<String>>,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub shareable_paths: Vec<String>,
    pub caveats: Vec<String>,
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

/// Parses the documented recipe YAML subset (schema v1): scalar keys,
/// inline lists, and indented maps under executables/env. Every rejection
/// names the field and the line it came from.
pub fn parse_recipe(text: &str) -> Result<Recipe, Failure> {
    let mut r = Recipe {
        schema: 0,
        id: String::new(),
        name: String::new(),
        status: Status::Untested,
        oauth_mode: OauthMode::None,
        reason: String::new(),
        detect: BTreeMap::new(),
        executables: BTreeMap::new(),
        args: vec![],
        env: BTreeMap::new(),
        shareable_paths: vec![],
        caveats: vec![],
    };
    let mut at: BTreeMap<String, usize> = BTreeMap::new();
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
            "caveats" => r.caveats = inline_list(v),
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
    Ok(recipes.len())
}

pub fn find_recipe(id: &str) -> Result<Recipe, Failure> {
    builtin_recipes()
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
        out.push_str(&format!(
            "{{\"app\":\"{}\",\"profile\":\"{}\",\"badge\":{},\"status\":\"{}\"}}",
            json_escape(&e.app),
            json_escape(&e.profile),
            badge,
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
) -> Result<PathBuf, Failure> {
    slug_profile(profile)?;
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
    if dir.exists() {
        if let Err(e) = fs::remove_dir_all(&dir) {
            let _ = save_store(base, &previous);
            let _ = fs::remove_dir_all(&stage);
            return Err(Failure::PartialSetupRolledBack {
                step: "commit".into(),
                source: e.to_string(),
            });
        }
    }
    if let Err(e) = fs::rename(&stage, &dir) {
        let _ = save_store(base, &previous);
        let _ = fs::remove_dir_all(&stage);
        return Err(Failure::PartialSetupRolledBack {
            step: "commit".into(),
            source: e.to_string(),
        });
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
    let dir = profile_dir(base, app, profile);
    if purge {
        purge_guard(base, &dir)?;
    }
    let mut next = previous.clone();
    next.remove(&key);
    save_store(base, &next)?;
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
            return Ok(p.to_path_buf());
        }
        return Err(Failure::BinaryNotFound {
            app: recipe.id.clone(),
            checked: vec![p.to_path_buf()],
        });
    }
    let mut checked = vec![];
    for candidate in recipe.executables.get(os_key()).into_iter().flatten() {
        let p = PathBuf::from(candidate);
        if p.is_absolute() {
            checked.push(p.clone());
            if p.is_file() {
                return Ok(p);
            }
        } else if let Some(paths) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&paths) {
                let full = dir.join(&p);
                checked.push(full.clone());
                if full.is_file() {
                    return Ok(full);
                }
            }
        }
    }
    Err(Failure::BinaryNotFound {
        app: recipe.id.clone(),
        checked,
    })
}

pub fn build_command(
    recipe: &Recipe,
    base: &Path,
    profile: &str,
    sandbox: bool,
) -> Result<CommandSpec, Failure> {
    if recipe.status == Status::Unsupported {
        return Err(Failure::AppUnsupported {
            app: recipe.id.clone(),
            reason: recipe.reason.clone(),
        });
    }
    let dir = profile_dir(base, &recipe.id, profile).join("data");
    let exe = recipe
        .executables
        .get(os_key())
        .and_then(|v| v.first())
        .cloned()
        .ok_or_else(|| Failure::BinaryNotFound {
            app: recipe.id.clone(),
            checked: vec![],
        })?;
    let fill = |s: &str| s.replace("{profile_dir}", &dir.to_string_lossy());
    let args: Vec<String> = recipe.args.iter().map(|a| fill(a)).collect();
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
        let mut bargs = vec![
            "--ro-bind".into(),
            "/".into(),
            "/".into(),
            "--dev".into(),
            "/dev".into(),
            "--proc".into(),
            "/proc".into(),
            "--bind".into(),
            dir.to_string_lossy().into_owned(),
            dir.to_string_lossy().into_owned(),
            "--".into(),
            exe,
        ];
        bargs.extend(args);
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

pub fn desktop_entry(recipe: &Recipe, profile: &str, icon: &Path) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName={} ({})\nExec=separately run {} {}\nIcon={}\nStartupWMClass=separately-{}-{}\nCategories=Utility;\n",
        recipe.name,
        profile,
        recipe.id,
        profile,
        icon.display(),
        recipe.id,
        profile
    )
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

pub fn write_launcher(
    base: &Path,
    recipe: &Recipe,
    profile: &str,
    badge: Option<&str>,
) -> Result<PathBuf, Failure> {
    let dir = profile_dir(base, &recipe.id, profile);
    write_launcher_into(&dir, recipe, profile, badge).map_err(|e| Failure::PartialSetupRolledBack {
        step: "launcher".into(),
        source: e.to_string(),
    })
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
    #[cfg(target_os = "linux")]
    {
        let p = dir.join(format!("separately-{}-{}.desktop", recipe.id, profile));
        fs::write(&p, desktop_entry(recipe, profile, &icon))?;
        return Ok(p);
    }
    #[cfg(target_os = "macos")]
    {
        let app = dir.join(format!("{} ({}).app", recipe.name, profile));
        fs::create_dir_all(app.join("Contents/MacOS"))?;
        fs::write(
            app.join("Contents/Info.plist"),
            macos_plist(recipe, profile),
        )?;
        fs::write(
            app.join("Contents/MacOS/launch"),
            format!("#!/bin/sh\nexec separately run {} {}\n", recipe.id, profile),
        )?;
        return Ok(app);
    }
    #[cfg(target_os = "windows")]
    {
        let p = dir.join(format!("{}-{}.bat", recipe.id, profile));
        fs::write(&p, windows_launcher(recipe, profile))?;
        return Ok(p);
    }
    #[allow(unreachable_code)]
    Ok(icon)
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
}

/// Extracts the parts of recipe-v1.schema.json that the Rust validator
/// enforces: the required keys, the closed key set and the two enums.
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
    let enum_of = |name: &str| -> Vec<String> {
        match props.get(name) {
            Some(Json::Obj(prop)) => prop.get("enum").map(list).unwrap_or_default(),
            _ => vec![],
        }
    };
    Ok(SchemaFacts {
        required,
        properties: props.keys().cloned().collect(),
        status: enum_of("status"),
        oauth_mode: enum_of("oauth_mode"),
    })
}

#[cfg(any(target_os = "linux", target_os = "windows"))]
fn find_on_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
}

pub struct Report {
    pub lines: Vec<String>,
    pub code: i32,
}

#[cfg(target_os = "linux")]
fn platform_checks(lines: &mut Vec<String>) -> bool {
    let mut missing = false;
    if let Some(p) = find_on_path("bwrap") {
        lines.push(format!("ok   bwrap: {}", p.display()));
    } else {
        missing = true;
        lines.push("fail bwrap: not found on PATH (hint: install bubblewrap)".to_string());
    }
    if let Some(p) = find_on_path("xdg-dbus-proxy") {
        lines.push(format!("ok   dbus-proxy: {}", p.display()));
    } else {
        missing = true;
        lines.push(
            "fail dbus-proxy: xdg-dbus-proxy not found on PATH (hint: install xdg-dbus-proxy)"
                .to_string(),
        );
    }
    match fs::read_to_string("/proc/sys/user/max_user_namespaces") {
        Ok(v) if v.trim() == "0" => {
            missing = true;
            lines.push(
                "fail userns: user namespaces are disabled (hint: enable CONFIG_USER_NS)"
                    .to_string(),
            );
        }
        Ok(_) => lines.push("ok   userns: user namespaces are available".to_string()),
        Err(_) => {
            lines.push("warn userns: cannot read /proc/sys/user/max_user_namespaces".to_string());
        }
    }
    match fs::read_to_string("/proc/sys/kernel/apparmor_restrict_unprivileged_userns") {
        Ok(v) if v.trim() == "1" => lines.push(
            "warn apparmor: unprivileged user namespaces are restricted (hint: set kernel.apparmor_restrict_unprivileged_userns=0)".to_string(),
        ),
        _ => {}
    }
    missing
}

#[cfg(target_os = "windows")]
fn platform_checks(lines: &mut Vec<String>) -> bool {
    let mut missing = false;
    match std::env::var("ComSpec") {
        Ok(shell) if Path::new(&shell).is_file() => lines.push(format!("ok   shell: {shell}")),
        Ok(shell) => {
            missing = true;
            lines.push(format!("fail shell: {shell} does not exist"));
        }
        Err(_) => {
            missing = true;
            lines.push(
                "fail shell: ComSpec is not set (hint: cmd.exe is needed for .bat launchers)"
                    .to_string(),
            );
        }
    }
    if let Some(p) = find_on_path("powershell.exe") {
        lines.push(format!("ok   powershell: {}", p.display()));
    } else {
        lines.push("warn powershell: not found on PATH".to_string());
    }
    missing
}

#[cfg(target_os = "macos")]
fn platform_checks(lines: &mut Vec<String>) -> bool {
    if Path::new("/Applications").is_dir() {
        lines.push("ok   bundles: /Applications is present".to_string());
    } else {
        lines.push(
            "warn bundles: /Applications is not readable; wrapper apps live in the profile directory"
                .to_string(),
        );
    }
    false
}

#[cfg(not(any(target_os = "linux", target_os = "windows", target_os = "macos")))]
fn platform_checks(lines: &mut Vec<String>) -> bool {
    lines.push("warn platform: no platform checks for this OS".to_string());
    false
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
    match check_recipes() {
        Ok(n) => lines.push(format!("ok   recipes: {n} valid")),
        Err(f) => {
            recipes_broken = true;
            lines.push(format!("fail recipes: {f}"));
        }
    }
    let isolation_missing = platform_checks(&mut lines);
    let code = if isolation_missing {
        11
    } else if recipes_broken {
        12
    } else if store_broken {
        13
    } else {
        0
    };
    Report { lines, code }
}

pub fn plan_json(
    recipe: &Recipe,
    base: &Path,
    profile: &str,
    sandbox: bool,
    binary_path: Option<&Path>,
) -> Result<String, Failure> {
    let spec = build_command(recipe, base, profile, sandbox)?;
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
    Ok(format!(
        "{{\"app\":\"{}\",\"args\":[{}],\"binary\":\"{}\",\"data_dir\":\"{}\",\"env\":[{}],\"isolation_mode\":\"{}\",\"oauth_mode\":\"{}\",\"profile\":\"{}\"}}\n",
        json_escape(&recipe.id),
        args.join(","),
        json_escape(&binary),
        json_escape(&data_dir.to_string_lossy()),
        env.join(","),
        isolation_mode,
        oauth,
        json_escape(profile),
    ))
}
