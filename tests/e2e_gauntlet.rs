use separately::{parse_recipe, VerificationTier};
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::{Duration, Instant, UNIX_EPOCH};

struct AppSpec {
    id: &'static str,
    name: &'static str,
    env_bin: &'static str,
    env_version: &'static str,
}

const APPS: &[AppSpec] = &[
    AppSpec {
        id: "firefox",
        name: "Firefox",
        env_bin: "SEPARATELY_GAUNTLET_FIREFOX_BIN",
        env_version: "SEPARATELY_GAUNTLET_FIREFOX_VERSION",
    },
    AppSpec {
        id: "telegram",
        name: "Telegram Desktop",
        env_bin: "SEPARATELY_GAUNTLET_TELEGRAM_BIN",
        env_version: "SEPARATELY_GAUNTLET_TELEGRAM_VERSION",
    },
    AppSpec {
        id: "keepassxc",
        name: "KeePassXC",
        env_bin: "SEPARATELY_GAUNTLET_KEEPASSXC_BIN",
        env_version: "SEPARATELY_GAUNTLET_KEEPASSXC_VERSION",
    },
    AppSpec {
        id: "libreoffice",
        name: "LibreOffice",
        env_bin: "SEPARATELY_GAUNTLET_LIBREOFFICE_BIN",
        env_version: "SEPARATELY_GAUNTLET_LIBREOFFICE_VERSION",
    },
    AppSpec {
        id: "obsidian",
        name: "Obsidian",
        env_bin: "SEPARATELY_GAUNTLET_OBSIDIAN_BIN",
        env_version: "SEPARATELY_GAUNTLET_OBSIDIAN_VERSION",
    },
];

fn os_name() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

fn expected_pass(id: &str) -> bool {
    if matches!(id, "firefox" | "obsidian" | "keepassxc") {
        return true;
    }
    (id == "telegram" && cfg!(any(target_os = "linux", windows)))
        || (id == "libreoffice" && cfg!(windows))
}

#[derive(Debug, Clone, PartialEq)]
enum Json {
    Null,
    Bool(bool),
    Number(String),
    String(String),
    Array(Vec<Json>),
    Object(BTreeMap<String, Json>),
}

impl Json {
    fn get(&self, key: &str) -> Option<&Json> {
        match self {
            Json::Object(map) => map.get(key),
            _ => None,
        }
    }

    fn as_str(&self) -> Option<&str> {
        match self {
            Json::String(value) => Some(value),
            _ => None,
        }
    }

    fn as_i64(&self) -> Option<i64> {
        match self {
            Json::Number(value) => value.parse::<i64>().ok(),
            _ => None,
        }
    }

    fn as_array(&self) -> Option<&[Json]> {
        match self {
            Json::Array(values) => Some(values),
            _ => None,
        }
    }

    fn is_null(&self) -> bool {
        matches!(self, Json::Null)
    }
}

struct JsonParser {
    chars: Vec<char>,
    pos: usize,
}

impl JsonParser {
    fn parse(text: &str) -> Result<Json, String> {
        let mut parser = JsonParser {
            chars: text.chars().collect(),
            pos: 0,
        };
        let value = parser.value()?;
        parser.skip_ws();
        if parser.pos != parser.chars.len() {
            return Err(format!("trailing JSON input at char {}", parser.pos));
        }
        Ok(value)
    }

    fn skip_ws(&mut self) {
        while let Some(ch) = self.chars.get(self.pos) {
            if ch.is_whitespace() {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn expect(&mut self, expected: char) -> Result<(), String> {
        self.skip_ws();
        if self.peek() == Some(expected) {
            self.pos += 1;
            Ok(())
        } else {
            Err(format!("expected '{expected}' at char {}", self.pos))
        }
    }

    fn literal(&mut self, word: &str, value: Json) -> Result<Json, String> {
        for expected in word.chars() {
            if self.peek() != Some(expected) {
                return Err(format!("invalid literal at char {}", self.pos));
            }
            self.pos += 1;
        }
        Ok(value)
    }

    fn value(&mut self) -> Result<Json, String> {
        self.skip_ws();
        match self.peek() {
            Some('{') => self.object(),
            Some('[') => self.array(),
            Some('"') => Ok(Json::String(self.string()?)),
            Some('t') => self.literal("true", Json::Bool(true)),
            Some('f') => self.literal("false", Json::Bool(false)),
            Some('n') => self.literal("null", Json::Null),
            Some(ch) if ch == '-' || ch.is_ascii_digit() => self.number(),
            Some(ch) => Err(format!("unexpected '{ch}' at char {}", self.pos)),
            None => Err("unexpected end of JSON".into()),
        }
    }

    fn object(&mut self) -> Result<Json, String> {
        self.expect('{')?;
        let mut map = BTreeMap::new();
        self.skip_ws();
        if self.peek() == Some('}') {
            self.pos += 1;
            return Ok(Json::Object(map));
        }
        loop {
            self.skip_ws();
            let key = self.string()?;
            self.expect(':')?;
            let value = self.value()?;
            map.insert(key, value);
            self.skip_ws();
            match self.peek() {
                Some(',') => self.pos += 1,
                Some('}') => {
                    self.pos += 1;
                    return Ok(Json::Object(map));
                }
                _ => return Err(format!("expected ',' or '}}' at char {}", self.pos)),
            }
        }
    }

    fn array(&mut self) -> Result<Json, String> {
        self.expect('[')?;
        let mut values = Vec::new();
        self.skip_ws();
        if self.peek() == Some(']') {
            self.pos += 1;
            return Ok(Json::Array(values));
        }
        loop {
            values.push(self.value()?);
            self.skip_ws();
            match self.peek() {
                Some(',') => self.pos += 1,
                Some(']') => {
                    self.pos += 1;
                    return Ok(Json::Array(values));
                }
                _ => return Err(format!("expected ',' or ']' at char {}", self.pos)),
            }
        }
    }

    fn string(&mut self) -> Result<String, String> {
        self.skip_ws();
        if self.peek() != Some('"') {
            return Err(format!("expected string at char {}", self.pos));
        }
        self.pos += 1;
        let mut out = String::new();
        while let Some(ch) = self.peek() {
            self.pos += 1;
            match ch {
                '"' => return Ok(out),
                '\\' => {
                    let escape = self
                        .peek()
                        .ok_or_else(|| "unterminated string escape".to_string())?;
                    self.pos += 1;
                    match escape {
                        '"' => out.push('"'),
                        '\\' => out.push('\\'),
                        '/' => out.push('/'),
                        'b' => out.push('\u{0008}'),
                        'f' => out.push('\u{000c}'),
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => {
                            let high = self.hex4()?;
                            let code = if (0xD800..=0xDBFF).contains(&high) {
                                if self.peek() == Some('\\') {
                                    self.pos += 1;
                                    if self.peek() != Some('u') {
                                        return Err("invalid surrogate pair".into());
                                    }
                                    self.pos += 1;
                                    let low = self.hex4()?;
                                    if !(0xDC00..=0xDFFF).contains(&low) {
                                        return Err("invalid surrogate pair".into());
                                    }
                                    0x10000 + ((high - 0xD800) << 10) + (low - 0xDC00)
                                } else {
                                    return Err("unpaired surrogate".into());
                                }
                            } else {
                                high
                            };
                            let decoded = char::from_u32(code)
                                .ok_or_else(|| "invalid unicode escape".to_string())?;
                            out.push(decoded);
                        }
                        other => return Err(format!("invalid escape '\\{other}'")),
                    }
                }
                ch if (ch as u32) < 0x20 => return Err("control character in string".into()),
                other => out.push(other),
            }
        }
        Err("unterminated string".into())
    }

    fn hex4(&mut self) -> Result<u32, String> {
        let mut value = 0u32;
        for _ in 0..4 {
            let ch = self
                .peek()
                .ok_or_else(|| "truncated unicode escape".to_string())?;
            self.pos += 1;
            let digit = ch
                .to_digit(16)
                .ok_or_else(|| "invalid unicode escape".to_string())?;
            value = (value << 4) | digit;
        }
        Ok(value)
    }

    fn number(&mut self) -> Result<Json, String> {
        let start = self.pos;
        while let Some(ch) = self.peek() {
            if ch.is_ascii_digit() || matches!(ch, '-' | '+' | '.' | 'e' | 'E') {
                self.pos += 1;
            } else {
                break;
            }
        }
        if self.pos == start {
            return Err("invalid number".into());
        }
        let text: String = self.chars[start..self.pos].iter().collect();
        Ok(Json::Number(text))
    }
}

fn parse_json(text: &str) -> Result<Json, String> {
    JsonParser::parse(text)
}

fn json_string<'a>(value: &'a Json, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Json::as_str)
}

fn json_i64(value: &Json, key: &str) -> Option<i64> {
    value.get(key).and_then(Json::as_i64)
}

fn json_string_array(value: &Json, key: &str) -> Vec<String> {
    value
        .get(key)
        .and_then(Json::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Json::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

fn extract_pid(message: &str, label: &str) -> Option<u32> {
    let needle = format!("{label} pid=");
    let start = message.find(&needle)? + needle.len();
    let digits: String = message[start..]
        .chars()
        .take_while(char::is_ascii_digit)
        .collect();
    digits.parse().ok()
}

fn progress_phase2_pids(events: &[Json]) -> Option<(u32, u32)> {
    for event in events {
        if json_string(event, "event") == Some("phase_progress") {
            if let Some(message) = json_string(event, "message") {
                if let (Some(a), Some(b)) = (
                    extract_pid(message, "probe-a"),
                    extract_pid(message, "probe-b"),
                ) {
                    return Some((a, b));
                }
            }
        }
    }
    None
}

fn validate_progress(stderr: &str, exit_code: i32) -> Result<Vec<Json>, String> {
    let mut events = Vec::new();
    for (index, line) in stderr.lines().enumerate() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let value = parse_json(trimmed).map_err(|err| {
            format!(
                "stderr line {} is not valid JSON ({err}): {trimmed}",
                index + 1
            )
        })?;
        if !matches!(value, Json::Object(_)) {
            return Err(format!("stderr line {} is not a JSON object", index + 1));
        }
        if json_i64(&value, "schema") != Some(1) {
            return Err(format!("stderr line {} has no schema 1", index + 1));
        }
        if json_string(&value, "event").is_none() {
            return Err(format!("stderr line {} has no event name", index + 1));
        }
        if json_i64(&value, "timestamp_ms").is_none() {
            return Err(format!("stderr line {} has no timestamp_ms", index + 1));
        }
        events.push(value);
    }
    if events.is_empty() {
        return Err("no NDJSON progress events were written to stderr".into());
    }
    let last = events.last().expect("events is non-empty");
    if json_string(last, "event") != Some("probe_complete") {
        return Err("the last progress event is not probe_complete".into());
    }
    if json_i64(last, "exit_code") != Some(i64::from(exit_code)) {
        return Err(format!(
            "probe_complete exit_code does not match process exit {exit_code}"
        ));
    }
    let expected_status = if exit_code == 0 { "passed" } else { "failed" };
    if json_string(last, "status") != Some(expected_status) {
        return Err(format!("probe_complete status is not {expected_status}"));
    }
    Ok(events)
}

type FsSnapshot = BTreeMap<String, (u8, u64, u128)>;

fn host_roots() -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = ["HOME", "USERPROFILE", "APPDATA"]
        .iter()
        .filter_map(|name| env::var(name).ok())
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_dir())
        .map(|path| fs::canonicalize(&path).unwrap_or(path))
        .collect();
    roots.sort_by_key(|path| path.components().count());
    let mut kept: Vec<PathBuf> = Vec::new();
    for root in roots {
        if kept.iter().any(|ancestor| root.starts_with(ancestor)) {
            continue;
        }
        kept.push(root);
    }
    kept
}

fn ignored_host_path(path: &Path) -> bool {
    #[cfg(windows)]
    {
        let text = path
            .to_string_lossy()
            .replace('\\', "/")
            .to_ascii_lowercase();
        let padded = format!("{text}/");
        let file = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        // Only OS-managed caches and registry hives. Third-party app paths
        // remain part of the strict host-home delta.
        for marker in [
            "/appdata/local/microsoft/vsapplicationinsights/",
            "/appdata/local/microsoft/windows/notifications/",
            "/appdata/local/microsoft/windows/webcache/",
            "/appdata/local/microsoft/tokenbroker/cache/",
            "/appdata/locallow/microsoft/cryptneturlcache/",
            "/appdata/roaming/microsoft/spelling/",
        ] {
            if padded.contains(marker) {
                return true;
            }
        }
        if file.starts_with("ntuser.dat") || file.starts_with("usrclass.dat") {
            return true;
        }
    }
    #[cfg(target_os = "macos")]
    {
        let text = format!("{}/", path.to_string_lossy());
        // Explicit OS-managed daemon stores and caches. Third-party app paths
        // (for example Application Support/<App> or Preferences/<bundle>) stay
        // part of the strict host-home delta.
        for marker in [
            "/Library/Accounts/",
            "/Library/Application Support/AddressBook/",
            "/Library/Application Support/CloudDocs/",
            "/Library/Application Support/Knowledge/",
            "/Library/Application Support/networkserviceproxy/",
            "/Library/AppleMediaServices/",
            "/Library/Assistant/",
            "/Library/Biome/",
            "/Library/Caches/CloudKit/",
            "/Library/Calendars/",
            "/Library/CallHistoryDB/",
            "/Library/Contacts/",
            "/Library/Daemon Containers/",
            "/Library/DoNotDisturb/",
            "/Library/DuetExpertCenter/",
            "/Library/HomeKit/",
            "/Library/IdentityServices/",
            "/Library/IntelligencePlatform/",
            "/Library/Keychains/",
            "/Library/Logs/CrashReporter/",
            "/Library/Logs/hca.log",
            "/Library/Metadata/",
            "/Library/PersonalizationPortrait/",
            "/Library/Preferences/ContextStoreAgent.plist",
            "/Library/Safari/",
            "/Library/Shortcuts/",
            "/Library/Suggestions/",
            "/Library/Trial/",
            "/Library/Weather/",
            "/Movies/TV/",
            "/Pictures/Photos Library.photoslibrary/",
        ] {
            if text.contains(marker) {
                return true;
            }
        }
        let parts: Vec<String> = path
            .components()
            .map(|component| component.as_os_str().to_string_lossy().into_owned())
            .collect();
        for (index, part) in parts.iter().enumerate() {
            if part.starts_with("com.apple.") {
                return true;
            }
            if index > 0
                && parts[index - 1] == "Group Containers"
                && (part.contains("com.apple.") || part == "group.is.workflow.my.app")
            {
                return true;
            }
        }
    }
    let _ = path;
    false
}

fn walk_snapshot(path: &Path, excludes: &[PathBuf], snapshot: &mut FsSnapshot) {
    if ignored_host_path(path)
        || excludes
            .iter()
            .any(|exclude| path == exclude || path.starts_with(exclude))
    {
        return;
    }
    let Ok(metadata) = fs::symlink_metadata(path) else {
        return;
    };
    let file_type = metadata.file_type();
    let kind = if file_type.is_symlink() {
        2u8
    } else if file_type.is_dir() {
        1u8
    } else if file_type.is_file() {
        0u8
    } else {
        3u8
    };
    let mtime = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let len = if kind == 1 { 0 } else { metadata.len() };
    snapshot.insert(
        path.to_string_lossy().into_owned(),
        (kind, len, if kind == 1 { 0 } else { mtime }),
    );
    if file_type.is_dir() {
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                walk_snapshot(&entry.path(), excludes, snapshot);
            }
        }
    }
}

fn host_snapshot(excludes: &[PathBuf]) -> Result<FsSnapshot, String> {
    let mut snapshot = FsSnapshot::new();
    let roots = host_roots();
    if roots.is_empty() {
        return Err("no host HOME/USERPROFILE/APPDATA directory found".into());
    }
    for root in roots {
        walk_snapshot(&root, excludes, &mut snapshot);
    }
    Ok(snapshot)
}

fn snapshot_diff(before: &FsSnapshot, after: &FsSnapshot) -> Vec<String> {
    let mut diffs = Vec::new();
    for (path, value) in after {
        match before.get(path) {
            Some(old) if old == value => {}
            Some(_) => diffs.push(format!("changed {path}")),
            None => diffs.push(format!("added {path}")),
        }
    }
    for path in before.keys() {
        if !after.contains_key(path) {
            diffs.push(format!("removed {path}"));
        }
    }
    diffs.sort();
    diffs
}

/// Keep the existing zero-mutation rule, but separate pre-launch/app/cleanup
/// intervals so the report doesn't attribute an observer action to the next
/// executable. Never ignore a path or discard changes between attempts.
fn checkpoint_host_writes(
    phase: &str,
    baseline: &mut FsSnapshot,
    excludes: &[PathBuf],
    failures: &mut Vec<String>,
) {
    match host_snapshot(excludes) {
        Ok(snapshot) => checkpoint_snapshot(phase, baseline, snapshot, failures),
        Err(error) => failures.push(format!("{phase}: cannot snapshot host: {error}")),
    }
}

fn checkpoint_snapshot(
    phase: &str,
    baseline: &mut FsSnapshot,
    observed: FsSnapshot,
    failures: &mut Vec<String>,
) {
    let diffs = snapshot_diff(baseline, &observed);
    if !diffs.is_empty() {
        failures.push(format!(
            "{phase}: host HOME/APPDATA/USERPROFILE changed: {}",
            diffs
                .iter()
                .take(12)
                .cloned()
                .collect::<Vec<_>>()
                .join("; ")
        ));
    }
    *baseline = observed;
}

#[test]
fn strict_host_checkpoints_keep_teardown_and_app_writes_separate_without_waivers() {
    let mut baseline = FsSnapshot::new();
    let mut failures = Vec::new();
    let mut observed = FsSnapshot::from([("StartupProfileData-NonInteractive".into(), (0, 1, 1))]);
    checkpoint_snapshot(
        "observer baseline",
        &mut baseline,
        observed.clone(),
        &mut failures,
    );
    checkpoint_snapshot(
        "before Firefox",
        &mut baseline,
        observed.clone(),
        &mut failures,
    );
    observed.insert("app-profile-state".into(), (0, 2, 2));
    checkpoint_snapshot(
        "Firefox running probe",
        &mut baseline,
        observed.clone(),
        &mut failures,
    );
    observed.insert("ntuser.dat.LOG1".into(), (0, 3, 3));
    checkpoint_snapshot(
        "Firefox process observation and cleanup",
        &mut baseline,
        observed.clone(),
        &mut failures,
    );
    checkpoint_snapshot("before Telegram", &mut baseline, observed, &mut failures);
    assert_eq!(failures.len(), 3);
    assert!(failures[0].starts_with("observer baseline:"));
    assert!(failures[0].ends_with("added StartupProfileData-NonInteractive"));
    assert!(failures[1].starts_with("Firefox running probe:"));
    assert!(failures[1].ends_with("added app-profile-state"));
    assert!(failures[2].starts_with("Firefox process observation and cleanup:"));
    assert!(failures[2].ends_with("added ntuser.dat.LOG1"));
}

#[test]
fn host_ignore_table_keeps_third_party_paths_strict() {
    #[cfg(windows)]
    {
        for ignored in [
            r"C:\Users\runneradmin\ntuser.dat.LOG1",
            r"C:\Users\runneradmin\AppData\Local\Microsoft\Windows\WebCache\foo",
            r"C:\Users\runneradmin\AppData\Local\Microsoft\VSApplicationInsights\vste\x.trn",
            r"C:\Users\runneradmin\AppData\LocalLow\Microsoft\CryptnetUrlCache\Content\x",
            r"C:\Users\runneradmin\AppData\Roaming\Microsoft\Spelling\en-US\x",
        ] {
            assert!(ignored_host_path(Path::new(ignored)), "{ignored}");
        }
        for strict in [
            r"C:\Users\runneradmin\AppData\Local\Mozilla\Firefox\Background Tasks Profiles\x",
            r"C:\Users\runneradmin\AppData\Roaming\Telegram Desktop\tdata",
            r"C:\Users\runneradmin\AppData\Roaming\Mozilla\Firefox\Crash Reports\x",
        ] {
            assert!(!ignored_host_path(Path::new(strict)), "{strict}");
        }
    }
    #[cfg(target_os = "macos")]
    {
        for ignored in [
            "/Users/runner/Library/Metadata/CoreSpotlight/Priority/x",
            "/Users/runner/Library/Daemon Containers/x/data",
            "/Users/runner/Library/Group Containers/group.com.apple.shortcuts/x",
            "/Users/runner/Library/Group Containers/group.is.workflow.my.app/x",
            "/Users/runner/Library/Preferences/com.apple.finder.plist",
            "/Users/runner/Library/Keychains/login.keychain-db",
            "/Users/runner/Library/HomeKit/core-local.sqlite-wal",
            "/Users/runner/Library/Shortcuts/ToolKit/Tools-active",
            "/Users/runner/Library/Weather/weather-data.db-wal",
            "/Users/runner/Library/Logs/hca.log",
            "/Users/runner/Library/Biome/x",
            "/Users/runner/Movies/TV/TV Library.tvlibrary/Library.tvdb",
            "/Users/runner/Pictures/Photos Library.photoslibrary/resources/caches/x",
        ] {
            assert!(ignored_host_path(Path::new(ignored)), "{ignored}");
        }
        for strict in [
            "/Users/runner/Library/Application Support/Telegram Desktop/tdata",
            "/Users/runner/Library/Group Containers/group.com.tdesktop.shared/x",
            "/Users/runner/Library/Preferences/com.tdesktop.Telegram.plist",
            "/Users/runner/Library/Caches/obsidian-updater/x",
            "/Users/runner/Library/Logs/Slack/app.log",
        ] {
            assert!(!ignored_host_path(Path::new(strict)), "{strict}");
        }
    }
}

// Intentional pre-existing Firefox roots, independent of the broader host
// snapshot. A real app probe must not inherit these unrelated destinations.
struct AmbientFirefoxRoots {
    dir: PathBuf,
    before: FsSnapshot,
}

impl AmbientFirefoxRoots {
    fn configure(command: &mut Command, out_dir: &Path) -> std::io::Result<Self> {
        // The Linux probe masks the runner home but keeps /tmp writable.
        // Place the controls where the uncorrected app really can write.
        let parent = if cfg!(target_os = "linux") {
            Path::new("/tmp")
        } else {
            out_dir
        };
        let dir = parent.join(format!("separately-firefox-ambient-{}", std::process::id()));
        fs::create_dir(&dir)?;
        let mut roots = Self {
            dir,
            before: BTreeMap::new(),
        };
        for (key, child) in [("MOZ_APP_DATA", "roaming"), ("MOZ_LOCAL_APP_DATA", "local")] {
            let path = roots.dir.join(child);
            fs::create_dir(&path)?;
            fs::write(
                path.join("existing-profile.txt"),
                b"foreign Firefox fixture",
            )?;
            command.env(key, path);
        }
        walk_snapshot(&roots.dir, &[], &mut roots.before);
        Ok(roots)
    }

    fn compare(&self) -> Vec<String> {
        let mut after = BTreeMap::new();
        walk_snapshot(&self.dir, &[], &mut after);
        snapshot_diff(&self.before, &after)
            .into_iter()
            .map(|diff| diff.replace(self.dir.to_string_lossy().as_ref(), "<foreign-gecko>"))
            .collect()
    }
}

impl Drop for AmbientFirefoxRoots {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

struct ProcEntry {
    pid: u32,
    command: String,
}

#[cfg(target_os = "linux")]
fn process_list() -> Result<Vec<ProcEntry>, String> {
    let mut entries = Vec::new();
    let dir = fs::read_dir("/proc").map_err(|err| format!("cannot read /proc: {err}"))?;
    for entry in dir.flatten() {
        let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        let path = entry.path();
        let cmdline = fs::read(path.join("cmdline")).unwrap_or_default();
        let mut command = String::new();
        for part in cmdline.split(|byte| *byte == 0) {
            if part.is_empty() {
                continue;
            }
            if !command.is_empty() {
                command.push(' ');
            }
            command.push_str(&String::from_utf8_lossy(part));
        }
        if command.is_empty() {
            if let Ok(comm) = fs::read_to_string(path.join("comm")) {
                command = comm.trim().to_string();
            }
        }
        entries.push(ProcEntry { pid, command });
    }
    Ok(entries)
}

#[cfg(target_os = "macos")]
fn process_list() -> Result<Vec<ProcEntry>, String> {
    let output = Command::new("ps")
        .args(["-axww", "-o", "pid=,command="])
        .output()
        .map_err(|err| format!("cannot run ps: {err}"))?;
    if !output.status.success() {
        return Err("ps failed while listing processes".into());
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut entries = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim_start();
        let mut parts = trimmed.splitn(2, char::is_whitespace);
        let Some(pid) = parts.next().and_then(|value| value.parse::<u32>().ok()) else {
            continue;
        };
        let command = parts.next().unwrap_or("").trim().to_string();
        entries.push(ProcEntry { pid, command });
    }
    Ok(entries)
}

#[cfg(windows)]
fn process_list() -> Result<Vec<ProcEntry>, String> {
    use windows::core::{w, BSTR, HRESULT, PCWSTR, VARIANT};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoSetProxyBlanket, CoUninitialize, CLSCTX_INPROC_SERVER,
        COINIT_MULTITHREADED, EOAC_NONE, RPC_C_AUTHN_LEVEL_CALL, RPC_C_IMP_LEVEL_IMPERSONATE,
    };
    use windows::Win32::System::Rpc::{RPC_C_AUTHN_WINNT, RPC_C_AUTHZ_NONE};
    use windows::Win32::System::Wmi::{
        IWbemClassObject, IWbemLocator, WbemLocator, WBEM_FLAG_CONNECT_USE_MAX_WAIT,
        WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY, WBEM_S_FALSE, WBEM_S_TIMEDOUT,
    };

    struct Com;
    impl Drop for Com {
        fn drop(&mut self) {
            // Balance CoInitializeEx on this thread after dropping WMI objects.
            unsafe { CoUninitialize() };
        }
    }

    // Query the same local provider directly. Do not launch a PowerShell
    // process inside the filesystem-observation window.
    unsafe {
        CoInitializeEx(None, COINIT_MULTITHREADED)
            .ok()
            .map_err(|e| format!("cannot initialize COM for local WMI: {e}"))?;
        let _com = Com;
        let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("cannot create local WMI locator: {e}"))?;
        let services = locator
            .ConnectServer(
                &BSTR::from(r"ROOT\CIMV2"),
                &BSTR::new(),
                &BSTR::new(),
                &BSTR::new(),
                WBEM_FLAG_CONNECT_USE_MAX_WAIT.0,
                &BSTR::new(),
                None,
            )
            .map_err(|e| format!("cannot connect to local WMI: {e}"))?;
        CoSetProxyBlanket(
            &services,
            RPC_C_AUTHN_WINNT,
            RPC_C_AUTHZ_NONE,
            PCWSTR::null(),
            RPC_C_AUTHN_LEVEL_CALL,
            RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            EOAC_NONE,
        )
        .map_err(|e| format!("cannot authenticate local WMI query: {e}"))?;
        let enumerator = services
            .ExecQuery(
                &BSTR::from("WQL"),
                &BSTR::from("SELECT ProcessId, CommandLine FROM Win32_Process"),
                WBEM_FLAG_RETURN_IMMEDIATELY | WBEM_FLAG_FORWARD_ONLY,
                None,
            )
            .map_err(|e| format!("cannot query local Win32_Process: {e}"))?;
        let mut entries = Vec::new();
        let started = Instant::now();
        loop {
            if started.elapsed() >= Duration::from_secs(10) {
                return Err("local Win32_Process enumeration timed out".into());
            }
            let mut batch: [Option<IWbemClassObject>; 32] = std::array::from_fn(|_| None);
            let mut returned = 0;
            let status = enumerator.Next(1000, &mut batch, &mut returned);
            status
                .ok()
                .map_err(|e| format!("cannot read local Win32_Process rows: {e}"))?;
            for row in batch.into_iter().take(returned as usize) {
                let row = row.ok_or("local WMI returned an empty process row")?;
                let mut pid = VARIANT::default();
                row.Get(w!("ProcessId"), 0, &mut pid, None, None)
                    .map_err(|e| format!("cannot read local WMI process ID: {e}"))?;
                let pid = u32::try_from(&pid)
                    .map_err(|e| format!("invalid local WMI process ID: {e}"))?;
                let mut command = VARIANT::default();
                row.Get(w!("CommandLine"), 0, &mut command, None, None)
                    .map_err(|e| format!("cannot read local WMI command field: {e}"))?;
                // Protected/vanished processes can return a null command line,
                // as they did through Get-CimInstance. No raw command lines
                // are returned from the observer's self-check.
                let command = BSTR::try_from(&command)
                    .map(|value| value.to_string())
                    .unwrap_or_default();
                entries.push(ProcEntry { pid, command });
            }
            match status {
                s if s == HRESULT(WBEM_S_FALSE.0) => break,
                s if s == HRESULT(WBEM_S_TIMEDOUT.0) => continue,
                HRESULT(0) => {
                    if returned == 0 {
                        return Err("local WMI returned no rows without an end marker".into());
                    }
                }
                _ => return Err(format!("unexpected local WMI enumeration status: {status}")),
            }
        }
        if entries.is_empty() {
            return Err("local WMI returned an empty process snapshot".into());
        }
        Ok(entries)
    }
}

#[cfg(windows)]
#[test]
fn process_observer_reports_current_pid_and_command_line() {
    let entries = process_list().expect("query local Win32_Process without PowerShell");
    let current = entries
        .iter()
        .find(|entry| entry.pid == std::process::id())
        .expect("snapshot must contain the caller");
    let this = env::current_exe().unwrap();
    let expected = this.file_name().unwrap().to_string_lossy().to_lowercase();
    assert!(current.command.to_lowercase().contains(&expected));
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn process_list() -> Result<Vec<ProcEntry>, String> {
    Ok(Vec::new())
}

fn proxy_pids(processes: &[ProcEntry]) -> BTreeSet<u32> {
    processes
        .iter()
        .filter(|entry| entry.command.contains("xdg-dbus-proxy"))
        .map(|entry| entry.pid)
        .collect()
}

fn find_orphans(
    processes: &[ProcEntry],
    binary: &Path,
    baseline_proxy: &BTreeSet<u32>,
) -> Vec<(u32, String)> {
    let binary_text = binary.to_string_lossy().replace('\\', "/");
    let parent_text = binary
        .parent()
        .map(|path| path.to_string_lossy().replace('\\', "/"))
        .unwrap_or_default();
    let parent_marker = if parent_text.len() > 6
        && !matches!(
            parent_text.as_str(),
            "/usr/bin" | "/bin" | "/usr/sbin" | "/sbin" | "/usr/local/bin"
        ) {
        Some(parent_text)
    } else {
        None
    };
    let self_pid = std::process::id();
    let mut found = Vec::new();
    for entry in processes {
        if entry.pid == self_pid {
            continue;
        }
        let normalized = entry.command.replace('\\', "/");
        let app_process = normalized.contains("sv-probe-")
            || normalized.contains(&binary_text)
            || parent_marker
                .as_ref()
                .is_some_and(|marker| normalized.contains(marker));
        let proxy_process =
            normalized.contains("xdg-dbus-proxy") && !baseline_proxy.contains(&entry.pid);
        if app_process || proxy_process {
            found.push((entry.pid, entry.command.clone()));
        }
    }
    found
}

fn wait_for_orphans(
    binary: &Path,
    baseline_proxy: &BTreeSet<u32>,
) -> Result<Vec<(u32, String)>, String> {
    let delays = [200u64, 500, 1000];
    let mut last = Vec::new();
    for (index, delay) in delays.iter().enumerate() {
        thread::sleep(Duration::from_millis(*delay));
        let processes = process_list()?;
        last = find_orphans(&processes, binary, baseline_proxy);
        if last.is_empty() || index + 1 == delays.len() {
            break;
        }
    }
    Ok(last)
}

fn kill_orphan(pid: u32) {
    #[cfg(unix)]
    {
        let _ = Command::new("kill").args(["-9", &pid.to_string()]).status();
    }
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .status();
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = pid;
    }
}

fn report_secret_free(text: &str, host_values: &[String], secret: &str) -> Vec<String> {
    let mut issues = Vec::new();
    if !secret.is_empty() && text.contains(secret) {
        issues.push("report contains the injected secret value".into());
    }
    for value in host_values {
        let trimmed = value.trim_end_matches(['/', '\\']);
        if trimmed.len() < 2 {
            continue;
        }
        let escaped = trimmed.replace('\\', "\\\\").replace('"', "\\\"");
        if text.contains(trimmed) || text.contains(&escaped) {
            issues.push(format!("report contains unredacted host path {trimmed}"));
        }
    }
    issues
}

struct SummaryRow {
    app: String,
    os: String,
    version: String,
    verdict: String,
    detail: String,
    duration: String,
}

fn markdown_cell(text: &str) -> String {
    text.replace('|', "\\|")
        .replace(['\n', '\r'], " ")
        .trim()
        .to_string()
}

fn render_summary(os: &str, rows: &[SummaryRow], failures: &[String]) -> String {
    let mut out = format!("# Adversarial probe gauntlet — {os}\n\n");
    out.push_str("| App | OS | Version | Verdict / Exit Code | Winning Strategy or Caught Leak | Duration |\n");
    out.push_str("| --- | --- | --- | --- | --- | --- |\n");
    for row in rows {
        out.push_str(&format!(
            "| {} | {} | {} | {} | {} | {} |\n",
            markdown_cell(&row.app),
            markdown_cell(&row.os),
            markdown_cell(&row.version),
            markdown_cell(&row.verdict),
            markdown_cell(&row.detail),
            markdown_cell(&row.duration),
        ));
    }
    if !failures.is_empty() {
        out.push_str("\n## Invariant failures\n\n");
        for failure in failures {
            out.push_str(&format!("- {}\n", markdown_cell(failure)));
        }
    }
    out
}

fn winning_strategy(report: &Json) -> String {
    if let Some(attempts) = report.get("candidate_attempts").and_then(Json::as_array) {
        for attempt in attempts.iter().rev() {
            if json_string(attempt, "status") == Some("passed") {
                return json_string(attempt, "strategy_name")
                    .unwrap_or("unknown")
                    .to_string();
            }
        }
    }
    "unknown".into()
}

fn caught_detail(report: &Json) -> String {
    let leaks = json_string_array(report, "leaked_paths");
    if !leaks.is_empty() {
        return format!("leaked {}", leaks.join(", "));
    }
    if let Some(attempts) = report.get("candidate_attempts").and_then(Json::as_array) {
        for attempt in attempts.iter().rev() {
            if let Some(failure) = json_string(attempt, "failure") {
                return failure.to_string();
            }
        }
    }
    json_string(report, "remediation_hint")
        .unwrap_or("probe failed closed")
        .to_string()
}

#[test]
fn parses_report_json_and_extracts_progress_pids() {
    let value = parse_json(
        r#"{"schema":1,"event":"phase_progress","message":"probe-a pid=12, probe-b pid=34","ok":true,"nil":null}"#,
    )
    .expect("valid JSON");
    assert_eq!(json_i64(&value, "schema"), Some(1));
    assert_eq!(
        json_string(&value, "message"),
        Some("probe-a pid=12, probe-b pid=34")
    );
    assert_eq!(progress_phase2_pids(&[value]), Some((12, 34)));
    assert!(parse_json("{not json").is_err());
}

#[test]
#[ignore = "downloads and probes real adversarial desktop apps; run only in the gauntlet workflow"]
fn adversarial_probe_gauntlet() {
    let os = os_name();
    let out_dir = env::var("SEPARATELY_GAUNTLET_OUT")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("gauntlet-out"));
    let out_dir = if out_dir.is_absolute() {
        out_dir
    } else {
        env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(out_dir)
    };
    if let Err(error) = fs::create_dir_all(&out_dir) {
        panic!("cannot create gauntlet output directory: {error}");
    }
    let mut excludes = vec![fs::canonicalize(&out_dir).unwrap_or(out_dir.clone())];
    for name in ["GITHUB_WORKSPACE", "CARGO_TARGET_DIR", "RUNNER_TEMP"] {
        if let Ok(value) = env::var(name) {
            if !value.is_empty() {
                let path = PathBuf::from(value);
                excludes.push(fs::canonicalize(&path).unwrap_or(path));
            }
        }
    }
    if let Ok(home) = env::var("HOME") {
        let runner_dir = PathBuf::from(home).join("actions-runner");
        if runner_dir.is_dir() {
            excludes.push(fs::canonicalize(&runner_dir).unwrap_or(runner_dir));
        }
    }
    let host_values: Vec<String> = ["HOME", "USERPROFILE", "APPDATA"]
        .iter()
        .filter_map(|name| env::var(name).ok())
        .filter(|value| !value.is_empty())
        .collect();

    let mut host_before = match host_snapshot(&excludes) {
        Ok(snapshot) => snapshot,
        Err(error) => panic!("cannot snapshot host directories: {error}"),
    };
    let baseline_processes = match process_list() {
        Ok(processes) => processes,
        Err(error) => panic!("cannot snapshot baseline processes: {error}"),
    };
    let baseline_proxy = proxy_pids(&baseline_processes);
    let mut rows: Vec<SummaryRow> = Vec::new();
    let mut failures: Vec<String> = Vec::new();
    checkpoint_host_writes(
        "process observer baseline",
        &mut host_before,
        &excludes,
        &mut failures,
    );

    for spec in APPS {
        let os = os.to_string();
        let version = env::var(spec.env_version).unwrap_or_else(|_| "unknown".into());
        let binary = match env::var(spec.env_bin)
            .ok()
            .filter(|value| !value.is_empty())
        {
            Some(value) => PathBuf::from(value),
            None => {
                failures.push(format!(
                    "{} on {os}: {} is not set",
                    spec.name, spec.env_bin
                ));
                rows.push(SummaryRow {
                    app: spec.name.into(),
                    os,
                    version,
                    verdict: "NOT CONFIGURED".into(),
                    detail: format!("{} is not set", spec.env_bin),
                    duration: "0.0s".into(),
                });
                continue;
            }
        };
        if !binary.exists() {
            failures.push(format!(
                "{} on {os}: executable does not exist: {}",
                spec.name,
                binary.display()
            ));
            rows.push(SummaryRow {
                app: spec.name.into(),
                os,
                version,
                verdict: "MISSING BINARY".into(),
                detail: binary.display().to_string(),
                duration: "0.0s".into(),
            });
            continue;
        }

        let report_path = out_dir.join(format!("{}-{os}.json", spec.id));
        let _ = fs::remove_file(&report_path);
        let recipes_dir = out_dir.join(format!("recipes-{}-{os}", spec.id));
        let _ = fs::remove_dir_all(&recipes_dir);
        if let Err(error) = fs::create_dir_all(&recipes_dir) {
            failures.push(format!(
                "{} on {os}: cannot create recipes dir: {error}",
                spec.name
            ));
        }
        let secret = format!("gauntlet-secret-{}-{}-{}", spec.id, os, std::process::id());
        let mut command = Command::new(env!("CARGO_BIN_EXE_separately"));
        command
            .arg("probe")
            .arg(&binary)
            .args([
                "--verify",
                "--try-strategies",
                "--timeout",
                "25",
                "--report",
            ])
            .arg(&report_path)
            .args([
                "--progress-json",
                "--write",
                "--id",
                &format!("gauntlet-{}-{os}", spec.id),
            ])
            .env("SEPARATELY_RECIPES_DIR", &recipes_dir)
            .env("SEPARATELY_GAUNTLET_API_KEY", &secret);
        let ambient_firefox_roots = if spec.id == "firefox" {
            Some(
                AmbientFirefoxRoots::configure(&mut command, &out_dir)
                    .expect("prepare disposable pre-existing Firefox roots"),
            )
        } else {
            None
        };
        checkpoint_host_writes(
            &format!("before {} on {os} (between probes)", spec.name),
            &mut host_before,
            &excludes,
            &mut failures,
        );
        let started = Instant::now();
        let output = match command.output() {
            Ok(output) => output,
            Err(error) => {
                failures.push(format!(
                    "{} on {os}: failed to launch probe: {error}",
                    spec.name
                ));
                rows.push(SummaryRow {
                    app: spec.name.into(),
                    os,
                    version,
                    verdict: "SPAWN FAILED".into(),
                    detail: error.to_string(),
                    duration: format!("{:.1}s", started.elapsed().as_secs_f64()),
                });
                continue;
            }
        };
        let duration = started.elapsed().as_secs_f64();

        checkpoint_host_writes(
            &format!("{} on {os} (running probe)", spec.name),
            &mut host_before,
            &excludes,
            &mut failures,
        );

        let stdout_text = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr_text = String::from_utf8_lossy(&output.stderr).into_owned();
        let _ = fs::write(
            out_dir.join(format!("{}-{os}.stdout.txt", spec.id)),
            &stdout_text,
        );
        let _ = fs::write(
            out_dir.join(format!("{}-{os}.stderr.ndjson", spec.id)),
            &stderr_text,
        );

        let code = output.status.code().unwrap_or(-1);
        let mut app_failures: Vec<String> = Vec::new();

        match wait_for_orphans(
            &fs::canonicalize(&binary).unwrap_or_else(|_| binary.clone()),
            &baseline_proxy,
        ) {
            Ok(orphans) if !orphans.is_empty() => {
                let labels: Vec<String> = orphans
                    .iter()
                    .map(|(pid, command)| format!("pid {pid}: {command}"))
                    .collect();
                app_failures.push(format!(
                    "orphan processes survived probe exit: {}",
                    labels.join(" | ")
                ));
                for (pid, _) in &orphans {
                    kill_orphan(*pid);
                }
            }
            Ok(_) => {}
            Err(error) => app_failures.push(format!("cannot verify process teardown: {error}")),
        }

        checkpoint_host_writes(
            &format!("{} on {os} (process observation and cleanup)", spec.name),
            &mut host_before,
            &excludes,
            &mut failures,
        );

        if let Some(roots) = ambient_firefox_roots {
            let diffs = roots.compare();
            if !diffs.is_empty() {
                app_failures.push(format!(
                    "Firefox modified pre-existing Gecko app-data roots: {}",
                    diffs.join("; ")
                ));
            }
        }

        let events = match validate_progress(&stderr_text, code) {
            Ok(events) => events,
            Err(error) => {
                app_failures.push(format!("invalid --progress-json stream: {error}"));
                Vec::new()
            }
        };

        let report_text = match fs::read_to_string(&report_path) {
            Ok(text) => Some(text),
            Err(error) => {
                app_failures.push(format!(
                    "report {} was not written: {error}",
                    report_path.display()
                ));
                None
            }
        };
        let report = match report_text.as_deref() {
            Some(text) => match parse_json(text) {
                Ok(value) => Some(value),
                Err(error) => {
                    app_failures.push(format!("report is not valid JSON: {error}"));
                    None
                }
            },
            None => None,
        };
        if let Some(text) = report_text.as_deref() {
            app_failures.extend(report_secret_free(text, &host_values, &secret));
        }
        if let Some(report) = report.as_ref() {
            if json_i64(report, "schema") != Some(1) {
                app_failures.push("report schema is not 1".into());
            }
            let expected_status = if code == 0 { "passed" } else { "failed" };
            if json_string(report, "status") != Some(expected_status) {
                app_failures.push(format!("report status is not {expected_status}"));
            }
            if json_i64(report, "exit_code") != Some(i64::from(code)) {
                app_failures.push("report exit_code does not match process exit".into());
            }
        }

        let verdict: String;
        let detail: String;
        if code == 0 {
            verdict = "PASS (exit 0)".into();
            detail = report
                .as_ref()
                .map(winning_strategy)
                .unwrap_or_else(|| "unknown".into());
            if spec.id == "telegram"
                && !matches!(
                    detail.as_str(),
                    "telegram_workdir" | "telegram_workdir_plus_env_isolation"
                )
            {
                app_failures.push("Telegram did not verify a native per-profile workdir".into());
            }
            if spec.id == "keepassxc" && detail != "keepassxc_profile_configs_plus_env" {
                app_failures.push("KeePassXC did not verify both native settings paths".into());
            }
            if spec.id == "libreoffice"
                && cfg!(windows)
                && detail != "libreoffice_profile_url_plus_env"
            {
                app_failures
                    .push("LibreOffice did not verify the native profile URL strategy".into());
            }
            if let Some(report) = report.as_ref() {
                let leaks = json_string_array(report, "leaked_paths");
                if !leaks.is_empty() {
                    app_failures.push(format!("passing report has leaked_paths: {leaks:?}"));
                }
                if let Some(attempts) = report.get("candidate_attempts").and_then(Json::as_array) {
                    if let Some(last) = attempts.last() {
                        if json_string(last, "dual_instance") != Some("passed") {
                            app_failures
                                .push("passing attempt did not record dual_instance passed".into());
                        }
                        if json_i64(last, "files_a").unwrap_or(0) <= 0
                            || json_i64(last, "files_b").unwrap_or(0) <= 0
                        {
                            app_failures
                                .push("passing attempt has empty profile files_a/files_b".into());
                        }
                    } else {
                        app_failures.push("passing report has no candidate attempts".into());
                    }
                } else {
                    app_failures.push("passing report has no candidate_attempts array".into());
                }
                match progress_phase2_pids(&events) {
                    Some((a, b)) if a > 0 && b > 0 && a != b => {}
                    Some((a, b)) => app_failures.push(format!(
                        "dual PIDs were not distinct and live: probe-a={a}, probe-b={b}"
                    )),
                    None => app_failures.push(
                        "progress stream did not record concurrent probe-a/probe-b PIDs".into(),
                    ),
                }
                match json_string(report, "emitted_yaml") {
                    Some(yaml) => match parse_recipe(yaml) {
                        Ok(recipe) => {
                            if recipe.verification.tier != VerificationTier::Untested {
                                app_failures.push(format!(
                                    "emitted recipe tier is {:?}, expected untested",
                                    recipe.verification.tier
                                ));
                            }
                            if spec.id == "keepassxc"
                                && recipe.args
                                    != [
                                        "--config",
                                        "{profile_dir}/keepassxc.ini",
                                        "--localconfig",
                                        "{profile_dir}/keepassxc-local.ini",
                                    ]
                            {
                                app_failures.push(
                                    "KeePassXC recipe did not retain both private settings paths"
                                        .into(),
                                );
                            }
                            if spec.id == "libreoffice"
                                && cfg!(windows)
                                && recipe.env.get("USERPROFILE").map(String::as_str)
                                    != Some("{profile_dir}")
                            {
                                app_failures.push(
                                    "LibreOffice recipe did not retain the private Windows home"
                                        .into(),
                                );
                            }
                            if !recipe.shareable_paths.is_empty() {
                                app_failures
                                    .push("emitted recipe has non-empty shareable_paths".into());
                            }
                        }
                        Err(error) => {
                            app_failures
                                .push(format!("emitted YAML failed recipe-v1 validation: {error}"));
                        }
                    },
                    None => app_failures.push("passing report has no emitted_yaml".into()),
                }
                if json_i64(report, "failing_phase").is_some() {
                    app_failures.push("passing report has a failing_phase".into());
                }
            }
        } else if matches!(code, 22..=24) {
            verdict = format!("FAIL-CLOSED (exit {code})");
            detail = report
                .as_ref()
                .map(caught_detail)
                .unwrap_or_else(|| "probe failed closed".into());
            if expected_pass(spec.id) {
                app_failures.push(format!(
                    "{} is expected to pass out of the box on {os}, got exit {code}: {detail}",
                    spec.name
                ));
            }
            if let Some(report) = report.as_ref() {
                if json_i64(report, "failing_phase").is_none() {
                    app_failures.push("failed report has null failing_phase".into());
                }
                match json_string(report, "remediation_hint") {
                    Some(hint) if !hint.trim().is_empty() => {}
                    _ => app_failures.push("failed report has empty remediation_hint".into()),
                }
                match report.get("emitted_yaml") {
                    Some(value) if value.is_null() => {}
                    _ => app_failures.push("failed report has non-null emitted_yaml".into()),
                }
                if code == 22 && json_string_array(report, "leaked_paths").is_empty() {
                    app_failures.push("exit 22 report has empty leaked_paths".into());
                }
            }
            if let Ok(entries) = fs::read_dir(&recipes_dir) {
                let recipes: Vec<String> = entries
                    .flatten()
                    .map(|entry| entry.file_name().to_string_lossy().into_owned())
                    .filter(|name| name.ends_with(".yaml") || name.ends_with(".yml"))
                    .collect();
                if !recipes.is_empty() {
                    app_failures.push(format!(
                        "fail-closed probe wrote recipe file(s): {recipes:?}"
                    ));
                }
            }
        } else {
            verdict = format!("UNEXPECTED EXIT {code}");
            detail = format!("unexpected exit code {code}");
            app_failures.push(format!(
                "{} exited {code}; expected 0 or a typed probe code 22/23/24",
                spec.name
            ));
        }

        rows.push(SummaryRow {
            app: spec.name.into(),
            os: os.clone(),
            version,
            verdict,
            detail,
            duration: format!("{duration:.1}s"),
        });
        for failure in &app_failures {
            failures.push(format!("{} on {os}: {failure}", spec.name));
        }
    }

    let summary = render_summary(os, &rows, &failures);
    print!("{summary}");
    let summary_path = out_dir.join(format!("summary-{os}.md"));
    if let Err(error) = fs::write(&summary_path, &summary) {
        failures.push(format!("cannot write {}: {error}", summary_path.display()));
    }
    if !failures.is_empty() {
        panic!(
            "adversarial probe gauntlet invariant failures:\n{}",
            failures.join("\n")
        );
    }
}
