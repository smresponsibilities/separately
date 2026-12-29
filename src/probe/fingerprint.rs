use crate::{json_escape, os_key, Failure};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Framework {
    VscodeFork,
    Electron,
    ChromiumCef,
    WebView2,
    Gecko,
    LibreOffice,
    TelegramDesktop,
    KeePassXC,
    Qt,
    Gtk,
    Unknown,
}

impl Framework {
    pub fn as_str(self) -> &'static str {
        match self {
            Framework::VscodeFork => "vscode_fork",
            Framework::Electron => "electron",
            Framework::ChromiumCef => "chromium_cef",
            Framework::WebView2 => "webview2",
            Framework::Gecko => "gecko",
            Framework::LibreOffice => "libreoffice",
            Framework::TelegramDesktop => "telegram_desktop",
            Framework::KeePassXC => "keepassxc",
            Framework::Qt => "qt",
            Framework::Gtk => "gtk",
            Framework::Unknown => "unknown",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Confidence {
    High,
    Medium,
    Low,
}

impl Confidence {
    pub fn as_str(self) -> &'static str {
        match self {
            Confidence::High => "high",
            Confidence::Medium => "medium",
            Confidence::Low => "low",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateStrategy {
    pub tier: u8,
    pub name: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub window_stamp: bool,
    pub caveats: Vec<String>,
}

impl CandidateStrategy {
    fn to_json_fragment(&self) -> String {
        let args: Vec<String> = self
            .args
            .iter()
            .map(|a| format!("\"{}\"", json_escape(a)))
            .collect();
        let env: Vec<String> = self
            .env
            .iter()
            .map(|(k, v)| format!("\"{}\":\"{}\"", json_escape(k), json_escape(v)))
            .collect();
        let caveats: Vec<String> = self
            .caveats
            .iter()
            .map(|c| format!("\"{}\"", json_escape(c)))
            .collect();
        format!(
            "{{\"tier\":{},\"name\":\"{}\",\"args\":[{}],\"env\":{{{}}},\"window_stamp\":{},\"caveats\":[{}]}}",
            self.tier,
            json_escape(&self.name),
            args.join(","),
            env.join(","),
            self.window_stamp,
            caveats.join(",")
        )
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProbeFingerprint {
    pub resolved_binary: PathBuf,
    pub framework: Framework,
    pub confidence: Confidence,
    pub container_flags: Vec<String>,
    pub detected_oauth_schemes: Vec<String>,
    pub candidate_strategies: Vec<CandidateStrategy>,
    pub matched_markers: Vec<PathBuf>,
    pub warnings: Vec<String>,
    pub requires_verify: bool,
}

impl ProbeFingerprint {
    pub fn summary_line(&self) -> String {
        let schemes: Vec<String> = self
            .detected_oauth_schemes
            .iter()
            .map(|s| format!("{s}://"))
            .collect();
        format!(
            "[1/1] fingerprint: resolved={} framework={} confidence={} schemes=[{}] candidates={}",
            self.resolved_binary.display(),
            self.framework.as_str(),
            self.confidence.as_str(),
            schemes.join(","),
            self.candidate_strategies.len()
        )
    }

    pub fn to_json(&self) -> String {
        let flags: Vec<String> = self
            .container_flags
            .iter()
            .map(|f| format!("\"{}\"", json_escape(f)))
            .collect();
        let schemes: Vec<String> = self
            .detected_oauth_schemes
            .iter()
            .map(|s| format!("\"{}\"", json_escape(s)))
            .collect();
        let candidates: Vec<String> = self
            .candidate_strategies
            .iter()
            .map(CandidateStrategy::to_json_fragment)
            .collect();
        let markers: Vec<String> = self
            .matched_markers
            .iter()
            .map(|m| format!("\"{}\"", json_escape(&m.to_string_lossy())))
            .collect();
        let warnings: Vec<String> = self
            .warnings
            .iter()
            .map(|w| format!("\"{}\"", json_escape(w)))
            .collect();
        format!(
            "{{\"schema\":1,\"resolved_binary\":\"{}\",\"framework\":\"{}\",\"confidence\":\"{}\",\"requires_verify\":{},\"container_flags\":[{}],\"detected_oauth_schemes\":[{}],\"candidate_strategies\":[{}],\"matched_markers\":[{}],\"warnings\":[{}]}}\n",
            json_escape(&self.resolved_binary.to_string_lossy()),
            self.framework.as_str(),
            self.confidence.as_str(),
            self.requires_verify,
            flags.join(","),
            schemes.join(","),
            candidates.join(","),
            markers.join(","),
            warnings.join(",")
        )
    }

    pub fn to_text(&self) -> String {
        let mut out = self.summary_line();
        out.push('\n');
        out.push_str(&format!(
            "container_flags: [{}]\n",
            self.container_flags.join(",")
        ));
        out.push_str(&format!("requires_verify: {}\n", self.requires_verify));
        for marker in &self.matched_markers {
            out.push_str(&format!("matched_marker: {}\n", marker.display()));
        }
        for warning in &self.warnings {
            out.push_str(&format!("warning: {warning}\n"));
        }
        for (index, candidate) in self.candidate_strategies.iter().enumerate() {
            out.push_str(&format!(
                "candidate {}/{} (tier {}, {}):\n",
                index + 1,
                self.candidate_strategies.len(),
                candidate.tier,
                candidate.name
            ));
            if !candidate.args.is_empty() {
                out.push_str(&format!("  args: {}\n", candidate.args.join(" ")));
            }
            for (key, value) in &candidate.env {
                out.push_str(&format!("  env {key}={value}\n"));
            }
            if candidate.window_stamp {
                out.push_str("  window_stamp: true\n");
            }
            for caveat in &candidate.caveats {
                out.push_str(&format!("  caveat: {caveat}\n"));
            }
        }
        out
    }
}

struct Target {
    resolved_binary: PathBuf,
    bundle_root: Option<PathBuf>,
    info_plist: Option<PathBuf>,
    exe_dir: PathBuf,
    root_dirs: Vec<PathBuf>,
    is_directory: bool,
    appimage: bool,
    squirrel_marker: Option<PathBuf>,
    lnk_marker: Option<PathBuf>,
}

fn is_lnk(path: &Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("lnk"))
}

fn resolve_lnk(path: &Path) -> Option<PathBuf> {
    let data = fs::read(path).ok()?;
    if data.len() < 0x4c {
        return None;
    }
    let header_size = u32::from_le_bytes([data[0], data[1], data[2], data[3]]);
    if header_size != 0x4c {
        return None;
    }
    let flags = u32::from_le_bytes([data[20], data[21], data[22], data[23]]);
    let mut off: usize = 0x4c;
    if flags & 0x1 != 0 {
        if off + 2 > data.len() {
            return None;
        }
        let id_list_size = u16::from_le_bytes([data[off], data[off + 1]]) as usize;
        off = off.checked_add(2 + id_list_size)?;
    }
    if flags & 0x2 == 0 || off + 0x1c > data.len() {
        return None;
    }
    let link_info_size =
        u32::from_le_bytes([data[off], data[off + 1], data[off + 2], data[off + 3]]) as usize;
    if link_info_size < 0x1c {
        return None;
    }
    let link_info_end = off.saturating_add(link_info_size).min(data.len());
    let link_info_flags =
        u32::from_le_bytes([data[off + 8], data[off + 9], data[off + 10], data[off + 11]]);
    if link_info_flags & 0x1 == 0 {
        return None;
    }
    let local_base_offset = u32::from_le_bytes([
        data[off + 16],
        data[off + 17],
        data[off + 18],
        data[off + 19],
    ]) as usize;
    if local_base_offset == 0 || off + local_base_offset >= data.len() {
        return None;
    }
    let base_start = off + local_base_offset;
    let base_end = data[base_start..link_info_end]
        .iter()
        .position(|&b| b == 0)
        .map(|i| base_start + i)
        .unwrap_or(link_info_end);
    let base = String::from_utf8_lossy(&data[base_start..base_end]).to_string();
    let common_suffix_offset = u32::from_le_bytes([
        data[off + 24],
        data[off + 25],
        data[off + 26],
        data[off + 27],
    ]) as usize;
    let suffix = if common_suffix_offset > 0 && off + common_suffix_offset < data.len() {
        let start = off + common_suffix_offset;
        let end = data[start..]
            .iter()
            .position(|&b| b == 0)
            .map(|i| start + i)
            .unwrap_or(data.len());
        String::from_utf8_lossy(&data[start..end]).to_string()
    } else {
        String::new()
    };
    let full = format!("{base}{suffix}");
    if full.is_empty() {
        return None;
    }
    let target = PathBuf::from(full);
    if target.is_absolute() {
        Some(target)
    } else {
        Some(path.parent().unwrap_or_else(|| Path::new(".")).join(target))
    }
}

fn app_bundle_root(path: &Path) -> Option<PathBuf> {
    let is_app = |p: &Path| {
        p.is_dir()
            && p.extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("app"))
    };
    if is_app(path) {
        return Some(path.to_path_buf());
    }
    for ancestor in path.ancestors().skip(1) {
        if is_app(ancestor) {
            return Some(ancestor.to_path_buf());
        }
    }
    None
}

fn read_prefix(path: &Path, limit: usize) -> Vec<u8> {
    use std::io::Read;
    let Ok(file) = fs::File::open(path) else {
        return Vec::new();
    };
    let mut buf = Vec::new();
    let mut limited = file.take(limit as u64);
    let _ = limited.read_to_end(&mut buf);
    buf
}

pub(super) fn file_contains_any(path: &Path, needles: &[&[u8]]) -> Option<Vec<u8>> {
    use std::io::Read;
    let Ok(mut file) = fs::File::open(path) else {
        return None;
    };
    let max_len = needles.iter().map(|n| n.len()).max().unwrap_or(1);
    let mut carry: Vec<u8> = Vec::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let Ok(n) = file.read(&mut buf) else {
            return None;
        };
        if n == 0 {
            return None;
        }
        let mut hay = Vec::with_capacity(carry.len() + n);
        hay.extend_from_slice(&carry);
        hay.extend_from_slice(&buf[..n]);
        for needle in needles {
            if !needle.is_empty() && hay.windows(needle.len()).any(|w| w == *needle) {
                return Some(needle.to_vec());
            }
        }
        let keep = max_len.saturating_sub(1).min(hay.len());
        carry = hay[hay.len() - keep..].to_vec();
    }
}

fn find_squirrel_app_exe(parent: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(parent).ok()?;
    let mut dirs: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_dir()
                && path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .is_some_and(|name| name.starts_with("app-"))
        })
        .collect();
    dirs.sort();
    for dir in dirs.into_iter().rev() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut exes: Vec<PathBuf> = entries
            .flatten()
            .map(|entry| entry.path())
            .filter(|path| {
                path.is_file()
                    && path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
                    && !path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n.eq_ignore_ascii_case("Update.exe"))
            })
            .collect();
        exes.sort();
        if let Some(first) = exes.into_iter().next() {
            return Some(first);
        }
    }
    None
}

fn wrapper_runs_flatpak_or_snap(text: &str) -> bool {
    for line in text.lines().skip(1) {
        let code = line.split('#').next().unwrap_or("");
        for token in code.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')) {
            if token == "flatpak" || token == "snap" {
                return true;
            }
        }
    }
    false
}

fn normalize_target(input: &Path) -> Result<Target, Failure> {
    let mut canonical = fs::canonicalize(input).map_err(|_| Failure::BinaryNotFound {
        app: input.display().to_string(),
        checked: vec![input.to_path_buf()],
    })?;

    let mut lnk_marker = None;
    if canonical.is_file() && is_lnk(&canonical) {
        let resolved = resolve_lnk(&canonical).and_then(|target| fs::canonicalize(target).ok());
        let Some(resolved) = resolved else {
            return Err(Failure::InvalidInput {
                field: "path".into(),
                line: 0,
                message: format!(
                    "could not resolve Windows shortcut: {}",
                    canonical.display()
                ),
            });
        };
        if !resolved.exists() {
            return Err(Failure::BinaryNotFound {
                app: canonical.display().to_string(),
                checked: vec![resolved],
            });
        }
        lnk_marker = Some(canonical.clone());
        canonical = resolved;
    }

    let bundle_root = app_bundle_root(&canonical);
    if let Some(bundle) = &bundle_root {
        let receipt = bundle.join("Contents").join("_MASReceipt").join("receipt");
        if fs::symlink_metadata(&receipt).is_ok() {
            return Err(Failure::AppUnsupported {
                app: receipt.display().to_string(),
                reason: "Mac App Store bundle (Contents/_MASReceipt/receipt) ignores an isolated data dir".into(),
            });
        }
    }

    let normalized = canonical
        .to_string_lossy()
        .replace('\\', "/")
        .to_ascii_lowercase();
    if normalized.contains("/var/lib/flatpak/")
        || normalized.contains("/.local/share/flatpak/")
        || normalized.contains("/snap/")
    {
        return Err(Failure::AppUnsupported {
            app: canonical.display().to_string(),
            reason: "Flatpak/Snap container path conflicts with nested isolation; use a native tarball or .deb".into(),
        });
    }

    if canonical.is_file() {
        let prefix = read_prefix(&canonical, 64 * 1024);
        if prefix.starts_with(b"#!") {
            let text = String::from_utf8_lossy(&prefix);
            if wrapper_runs_flatpak_or_snap(&text) {
                return Err(Failure::AppUnsupported {
                    app: canonical.display().to_string(),
                    reason: "Flatpak/Snap wrapper script; use a native tarball or .deb".into(),
                });
            }
        }
    }

    let is_directory = canonical.is_dir();
    let mut appimage = false;
    let mut squirrel_marker = None;
    let mut resolved_binary = canonical.clone();
    let mut info_plist = None;
    let mut exe_dir;

    if is_directory {
        if let Some(bundle) = &bundle_root {
            let plist = bundle.join("Contents").join("Info.plist");
            let mut declared = None;
            if plist.is_file() {
                if let Ok(text) = fs::read_to_string(&plist) {
                    declared = plist_string_after_key(&text, "CFBundleExecutable");
                }
                info_plist = Some(plist);
            }
            let macos_dir = bundle.join("Contents").join("MacOS");
            let mut exe = None;
            if let Some(name) = declared {
                let candidate = macos_dir.join(name);
                if candidate.is_file() {
                    exe = Some(candidate);
                }
            }
            if exe.is_none() {
                if let Ok(entries) = fs::read_dir(&macos_dir) {
                    let mut files: Vec<PathBuf> = entries
                        .flatten()
                        .map(|entry| entry.path())
                        .filter(|path| path.is_file())
                        .collect();
                    files.sort();
                    exe = files.into_iter().next();
                }
            }
            let Some(exe) = exe else {
                return Err(Failure::BinaryNotFound {
                    app: bundle.display().to_string(),
                    checked: vec![macos_dir],
                });
            };
            resolved_binary = exe;
            exe_dir = macos_dir;
        } else {
            exe_dir = canonical.clone();
        }
    } else {
        if !canonical.is_file() {
            return Err(Failure::InvalidInput {
                field: "path".into(),
                line: 0,
                message: format!(
                    "target is not an executable or .app bundle: {}",
                    canonical.display()
                ),
            });
        }
        let header = read_prefix(&canonical, 16);
        if header.len() >= 12 && &header[8..11] == b"AI\x02" {
            appimage = true;
        }
        if !appimage {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = fs::metadata(&canonical)
                    .map(|metadata| metadata.permissions().mode())
                    .unwrap_or(0);
                if mode & 0o111 == 0 {
                    return Err(Failure::InvalidInput {
                        field: "path".into(),
                        line: 0,
                        message: format!("target is not executable: {}", canonical.display()),
                    });
                }
            }
        }
        exe_dir = canonical
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        if canonical
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("Update.exe"))
        {
            if let Some(parent) = canonical.parent() {
                if let Some(app_exe) = find_squirrel_app_exe(parent) {
                    squirrel_marker = Some(canonical.clone());
                    resolved_binary = app_exe.clone();
                    exe_dir = app_exe.parent().unwrap_or(parent).to_path_buf();
                }
            }
        }
    }

    let mut root_dirs = Vec::new();
    if let Some(bundle) = &bundle_root {
        root_dirs.push(exe_dir.clone());
        root_dirs.push(bundle.join("Contents"));
        root_dirs.push(bundle.join("Contents").join("Resources"));
        root_dirs.push(bundle.clone());
    } else if is_directory {
        root_dirs.push(canonical.clone());
    } else {
        root_dirs.push(exe_dir.clone());
        if exe_dir
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.eq_ignore_ascii_case("bin"))
        {
            if let Some(parent) = exe_dir.parent() {
                root_dirs.push(parent.to_path_buf());
            }
        }
    }
    let mut seen = BTreeSet::new();
    root_dirs.retain(|path| seen.insert(path.clone()));

    Ok(Target {
        resolved_binary,
        bundle_root,
        info_plist,
        exe_dir,
        root_dirs,
        is_directory,
        appimage,
        squirrel_marker,
        lnk_marker,
    })
}

fn xml_unescape(text: &str) -> String {
    text.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&apos;", "'")
}

pub(super) fn plist_string_after_key(text: &str, key: &str) -> Option<String> {
    let tag = format!("<key>{key}</key>");
    let start = text.find(&tag)? + tag.len();
    let rest = &text[start..];
    let open = rest.find("<string>")? + "<string>".len();
    let close = rest[open..].find("</string>")? + open;
    Some(xml_unescape(rest[open..close].trim()))
}

pub(super) fn plist_array_strings_after_key(text: &str, key: &str) -> Vec<String> {
    let tag = format!("<key>{key}</key>");
    let Some(pos) = text.find(&tag) else {
        return vec![];
    };
    let rest = &text[pos + tag.len()..];
    let Some(array_open) = rest.find("<array>") else {
        return vec![];
    };
    let after_open = &rest[array_open + "<array>".len()..];
    let Some(array_close) = after_open.find("</array>") else {
        return vec![];
    };
    let section = &after_open[..array_close];
    let mut out = vec![];
    let mut search = section;
    while let Some(open) = search.find("<string>") {
        let after = &search[open + "<string>".len()..];
        let Some(close) = after.find("</string>") else {
            break;
        };
        out.push(xml_unescape(after[..close].trim()));
        search = &after[close + "</string>".len()..];
    }
    out
}

fn normalize_scheme(raw: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches("://").trim_end_matches(':');
    if trimmed.is_empty() {
        return None;
    }
    let scheme = trimmed.to_ascii_lowercase();
    if scheme
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
    {
        Some(scheme)
    } else {
        None
    }
}

fn json_string_field(text: &str, key: &str) -> Option<String> {
    let needle = format!("\"{key}\"");
    let start = text.find(&needle)? + needle.len();
    let rest = &text[start..];
    let colon = rest.find(':')?;
    let rest = rest[colon + 1..].trim_start();
    let rest = rest.strip_prefix('"')?;
    let mut out = String::new();
    let mut chars = rest.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => {
                if let Some(esc) = chars.next() {
                    match esc {
                        'n' => out.push('\n'),
                        'r' => out.push('\r'),
                        't' => out.push('\t'),
                        'u' => {
                            let hex: String = chars.by_ref().take(4).collect();
                            if let Ok(code) = u32::from_str_radix(&hex, 16) {
                                if let Some(ch) = char::from_u32(code) {
                                    out.push(ch);
                                }
                            }
                        }
                        other => out.push(other),
                    }
                }
            }
            other => out.push(other),
        }
    }
    None
}

fn read_limited_text(path: &Path, limit: usize) -> String {
    String::from_utf8_lossy(&read_prefix(path, limit)).into_owned()
}

fn join_rel(root: &Path, rel: &str) -> PathBuf {
    rel.split('/')
        .fold(root.to_path_buf(), |path, part| path.join(part))
}

fn find_named_recursive(root: &Path, name: &str, max_depth: usize) -> Option<PathBuf> {
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut files = Vec::new();
        let mut subdirs = Vec::new();
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(kind) = entry.file_type() else {
                continue;
            };
            if kind.is_file() {
                files.push(path);
            } else if kind.is_dir() && depth < max_depth {
                subdirs.push(path);
            }
        }
        files.sort();
        for path in files {
            if path
                .file_name()
                .and_then(|file_name| file_name.to_str())
                .is_some_and(|file_name| file_name.eq_ignore_ascii_case(name))
            {
                return Some(path);
            }
        }
        subdirs.sort();
        for subdir in subdirs.into_iter().rev() {
            stack.push((subdir, depth + 1));
        }
    }
    None
}

fn find_product_json(root_dirs: &[PathBuf]) -> Option<(PathBuf, String)> {
    let rels = [
        "resources/app/product.json",
        "Resources/app/product.json",
        "Contents/Resources/app/product.json",
        "app/product.json",
        "product.json",
    ];
    for root in root_dirs {
        for rel in rels.iter() {
            let path = join_rel(root, rel);
            if path.is_file() {
                let text = read_limited_text(&path, 1024 * 1024);
                return Some((path, text));
            }
        }
    }
    for root in root_dirs {
        if let Some(path) = find_named_recursive(root, "product.json", 4) {
            let text = read_limited_text(&path, 1024 * 1024);
            return Some((path, text));
        }
    }
    None
}

fn find_asar(root_dirs: &[PathBuf]) -> Option<(PathBuf, String)> {
    let rels = [
        "resources/app.asar",
        "Resources/app.asar",
        "Contents/Resources/app.asar",
        "app.asar",
        "resources/electron.asar",
        "Resources/electron.asar",
    ];
    for root in root_dirs {
        for rel in rels.iter() {
            let path = join_rel(root, rel);
            if path.is_file() {
                let text = read_limited_text(&path, 2 * 1024 * 1024);
                return Some((path, text));
            }
        }
    }
    for root in root_dirs {
        for name in ["app.asar", "electron.asar"] {
            if let Some(path) = find_named_recursive(root, name, 4) {
                let text = read_limited_text(&path, 2 * 1024 * 1024);
                return Some((path, text));
            }
        }
    }
    None
}

fn find_marker_rels(root_dirs: &[PathBuf], rels: &[&str]) -> Option<PathBuf> {
    for root in root_dirs {
        for rel in rels.iter() {
            let path = join_rel(root, rel);
            if path.exists() {
                return Some(path);
            }
        }
    }
    None
}

fn is_telegram_desktop(target: &Target) -> bool {
    let binary = &target.resolved_binary;
    let Some(name) = binary.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    // An embedded WebView does not own Telegram's application profile or
    // single-instance socket. Require both product and CLI evidence before
    // choosing the native recipe; a filename alone is not sufficient.
    ["telegram", "telegram.exe", "telegram-desktop"]
        .iter()
        .any(|expected| name.eq_ignore_ascii_case(expected))
        && file_contains_any(binary, &[b"Telegram Desktop", b"TelegramDesktop"]).is_some()
        && file_contains_any(binary, &[b"-workdir"]).is_some()
}

fn is_keepassxc(target: &Target) -> bool {
    let binary = &target.resolved_binary;
    let Some(name) = binary.file_name().and_then(|name| name.to_str()) else {
        return false;
    };
    // Require vendor identity and evidence of the split configuration API
    // in the actual executable, not just a Qt dependency or filename.
    ["keepassxc", "keepassxc.exe"]
        .iter()
        .any(|expected| name.eq_ignore_ascii_case(expected))
        && file_contains_any(binary, &[b"org.keepassxc.KeePassXC"]).is_some()
        && file_contains_any(binary, &[b"KPXC_CONFIG_LOCAL"]).is_some()
        && file_contains_any(binary, &[b"localconfig"]).is_some()
}

fn libreoffice_bootstrap(target: &Target) -> Option<PathBuf> {
    let name = target.resolved_binary.file_name()?.to_str()?;
    if !["soffice", "soffice.exe", "soffice.com"]
        .iter()
        .any(|supported| name.eq_ignore_ascii_case(supported))
    {
        return None;
    }
    let locations = [
        Some(target.exe_dir.join("bootstrap.ini")),
        Some(target.exe_dir.join("bootstraprc")),
        target
            .bundle_root
            .as_ref()
            .map(|bundle| bundle.join("Contents/Resources/bootstraprc")),
    ];
    locations.into_iter().flatten().find(|path| {
        read_limited_text(path, 4096).lines().any(|line| {
            line.trim()
                .strip_prefix("ProductKey=")
                .is_some_and(|value| {
                    matches!(
                        value.split_whitespace().next(),
                        Some("LibreOffice" | "LibreOfficeDev")
                    )
                })
        })
    })
}

fn find_marker_name(root_dirs: &[PathBuf], name: &str) -> Option<PathBuf> {
    for root in root_dirs {
        let path = root.join(name);
        if path.exists() {
            return Some(path);
        }
    }
    None
}

fn desktop_schemes(exe: &Path) -> Vec<String> {
    let Some(dir) = exe.parent() else {
        return vec![];
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return vec![];
    };
    let mut out = BTreeSet::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("desktop"))
        {
            let Ok(text) = fs::read_to_string(&path) else {
                continue;
            };
            for line in text.lines() {
                if let Some(rest) = line.strip_prefix("MimeType=") {
                    for item in rest.split(';') {
                        if let Some(raw) = item.trim().strip_prefix("x-scheme-handler/") {
                            if let Some(scheme) = normalize_scheme(raw) {
                                out.insert(scheme);
                            }
                        }
                    }
                }
            }
        }
    }
    out.into_iter().collect()
}

fn detect_msix(target: &Target) -> Option<PathBuf> {
    for component in target.resolved_binary.components() {
        if let std::path::Component::Normal(name) = component {
            if name.to_string_lossy().eq_ignore_ascii_case("windowsapps") {
                return Some(target.resolved_binary.clone());
            }
        }
    }
    let base = if target.is_directory {
        &target.resolved_binary
    } else {
        &target.exe_dir
    };
    let manifest = base.join("AppxManifest.xml");
    if manifest.is_file() {
        return Some(manifest);
    }
    if let Some(parent) = base.parent() {
        let parent_manifest = parent.join("AppxManifest.xml");
        if parent_manifest.is_file() {
            return Some(parent_manifest);
        }
    }
    None
}

fn env_map(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
    pairs
        .iter()
        .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
        .collect()
}

fn os_env_map(target_os: &str) -> BTreeMap<String, String> {
    let mut map = env_map(&[("SEPARATELY_PROFILE_DIR", "{profile_dir}")]);
    match target_os {
        "windows" => {
            map.insert("APPDATA".into(), "{profile_dir}/appdata".into());
            map.insert("LOCALAPPDATA".into(), "{profile_dir}/localappdata".into());
            map.insert("HOME".into(), "{profile_dir}/home".into());
            map.insert("USERPROFILE".into(), "{profile_dir}/home".into());
            map.insert("TEMP".into(), "{profile_dir}/temp".into());
            map.insert("TMP".into(), "{profile_dir}/temp".into());
            map.insert("TMPDIR".into(), "{profile_dir}/temp".into());
        }
        "macos" => {
            map.insert("HOME".into(), "{profile_dir}/home".into());
            map.insert("CFFIXED_USER_HOME".into(), "{profile_dir}/home".into());
            map.insert("XDG_CONFIG_HOME".into(), "{profile_dir}/config".into());
            map.insert("XDG_DATA_HOME".into(), "{profile_dir}/share".into());
            map.insert("XDG_CACHE_HOME".into(), "{profile_dir}/cache".into());
            map.insert("XDG_STATE_HOME".into(), "{profile_dir}/state".into());
            map.insert("TMPDIR".into(), "{profile_dir}/tmp".into());
            map.insert("TMP".into(), "{profile_dir}/tmp".into());
            map.insert("TEMP".into(), "{profile_dir}/tmp".into());
        }
        _ => {
            map.insert("HOME".into(), "{profile_dir}/home".into());
            map.insert("XDG_CONFIG_HOME".into(), "{profile_dir}/config".into());
            map.insert("XDG_DATA_HOME".into(), "{profile_dir}/share".into());
            map.insert("XDG_CACHE_HOME".into(), "{profile_dir}/cache".into());
            map.insert("XDG_STATE_HOME".into(), "{profile_dir}/state".into());
            map.insert("TMPDIR".into(), "{profile_dir}/tmp".into());
            map.insert("TMP".into(), "{profile_dir}/tmp".into());
            map.insert("TEMP".into(), "{profile_dir}/tmp".into());
        }
    }
    map
}

fn with_os_env(mut env: BTreeMap<String, String>, target_os: &str) -> BTreeMap<String, String> {
    env.extend(os_env_map(target_os));
    env
}

fn apply_flags(strategies: &mut [CandidateStrategy], flags: &BTreeSet<String>) {
    for strategy in strategies {
        if flags.contains("msix_container") {
            strategy.window_stamp = true;
            strategy.caveats.push(
                "msix_container: WinRT ApplicationData virtualization and Job Object breakout risk; verify HWND stamping"
                    .into(),
            );
        }
        if flags.contains("appimage_fuse") {
            strategy.caveats.push(
                "appimage_fuse: FUSE mount may fail inside bwrap; run --appimage-extract first"
                    .into(),
            );
        }
        if flags.contains("app_sandbox") {
            strategy.caveats.push(
                "app_sandbox_warning: cfprefsd/container isolation bypass risk; requires --verify"
                    .into(),
            );
        }
    }
}

fn build_candidates(
    framework: Framework,
    flags: &BTreeSet<String>,
    target_os: &str,
) -> Vec<CandidateStrategy> {
    let mut out = Vec::new();
    match framework {
        Framework::VscodeFork => {
            let args = vec![
                "--user-data-dir={profile_dir}".to_string(),
                "--extensions-dir={profile_dir}/extensions".to_string(),
                "--disable-gpu".to_string(),
            ];
            let base_env = env_map(&[
                ("SEPARATELY_PROFILE_DIR", "{profile_dir}"),
                ("VSCODE_CLI_DATA_DIR", "{profile_dir}/cli"),
            ]);
            let caveats = vec![
                "argv.json stays outside the profile (microsoft/vscode#84808)".to_string(),
                "Linux Electron windows share WM_CLASS (dock grouping not claimed)".to_string(),
            ];
            out.push(CandidateStrategy {
                tier: 1,
                name: "vscode_flags".into(),
                args: args.clone(),
                env: base_env.clone(),
                window_stamp: false,
                caveats: caveats.clone(),
            });
            out.push(CandidateStrategy {
                tier: 2,
                name: "vscode_flags_plus_env_isolation".into(),
                args,
                env: with_os_env(base_env, target_os),
                window_stamp: false,
                caveats: caveats.clone(),
            });
            out.push(CandidateStrategy {
                tier: 3,
                name: "os_isolation_only".into(),
                args: vec![],
                env: os_env_map(target_os),
                window_stamp: false,
                caveats,
            });
        }
        Framework::Electron => {
            let args = vec!["--user-data-dir={profile_dir}".to_string()];
            let base_env = env_map(&[("SEPARATELY_PROFILE_DIR", "{profile_dir}")]);
            let caveats =
                vec!["Check single-instance lock and any Update.exe Squirrel layout".to_string()];
            out.push(CandidateStrategy {
                tier: 1,
                name: "electron_flags".into(),
                args: args.clone(),
                env: base_env.clone(),
                window_stamp: false,
                caveats: caveats.clone(),
            });
            out.push(CandidateStrategy {
                tier: 2,
                name: "electron_flags_plus_env_isolation".into(),
                args,
                env: with_os_env(base_env, target_os),
                window_stamp: false,
                caveats: caveats.clone(),
            });
            out.push(CandidateStrategy {
                tier: 3,
                name: "os_isolation_only".into(),
                args: vec![],
                env: os_env_map(target_os),
                window_stamp: false,
                caveats,
            });
        }
        Framework::ChromiumCef => {
            let args = vec!["--user-data-dir={profile_dir}".to_string()];
            let base_env = env_map(&[("SEPARATELY_PROFILE_DIR", "{profile_dir}")]);
            let caveats = vec!["Chromium single-instance lock applies".to_string()];
            out.push(CandidateStrategy {
                tier: 1,
                name: "chromium_flags".into(),
                args: args.clone(),
                env: base_env.clone(),
                window_stamp: false,
                caveats: caveats.clone(),
            });
            out.push(CandidateStrategy {
                tier: 2,
                name: "chromium_flags_plus_env_isolation".into(),
                args,
                env: with_os_env(base_env, target_os),
                window_stamp: false,
                caveats: caveats.clone(),
            });
            out.push(CandidateStrategy {
                tier: 3,
                name: "os_isolation_only".into(),
                args: vec![],
                env: os_env_map(target_os),
                window_stamp: false,
                caveats,
            });
        }
        Framework::WebView2 => {
            let base_env = env_map(&[
                ("SEPARATELY_PROFILE_DIR", "{profile_dir}"),
                ("WEBVIEW2_USER_DATA_FOLDER", "{profile_dir}"),
            ]);
            let env = with_os_env(base_env, target_os);
            let caveats = vec!["HKCU\\Software registry state may be shared".to_string()];
            out.push(CandidateStrategy {
                tier: 1,
                name: "webview2_env".into(),
                args: vec![],
                env: env.clone(),
                window_stamp: false,
                caveats: caveats.clone(),
            });
            out.push(CandidateStrategy {
                tier: 2,
                name: "webview2_env_plus_isolated_dirs".into(),
                args: vec![],
                env: env.clone(),
                window_stamp: false,
                caveats: caveats.clone(),
            });
            out.push(CandidateStrategy {
                tier: 3,
                name: "os_isolation_only".into(),
                args: vec![],
                env: os_env_map(target_os),
                window_stamp: false,
                caveats,
            });
        }
        Framework::Gecko => {
            let mut args = vec![
                "--profile".to_string(),
                "{profile_dir}".to_string(),
                "--no-remote".to_string(),
            ];
            // --profile selects the browsing profile, not Gecko's application
            // roots. Inherited MOZ_*_APP_DATA can otherwise send crash reports
            // and global settings into a different Firefox installation.
            let base_env = env_map(&[
                ("SEPARATELY_PROFILE_DIR", "{profile_dir}"),
                ("MOZ_APP_DATA", "{profile_dir}/firefox-roaming"),
                ("MOZ_LOCAL_APP_DATA", "{profile_dir}/firefox-local"),
                ("MOZ_NO_REMOTE", "1"),
                // The Windows crash helper ignores MOZ_APP_DATA and writes a
                // log under the real user profile; disable it for the probe.
                ("MOZ_CRASHREPORTER_DISABLE", "1"),
            ]);
            let caveats = vec!["Profile manager lockfile applies".to_string()];
            let mut profile_caveats = caveats.clone();
            if target_os == "windows" {
                // Firefox's launcher would otherwise report a successful
                // handoff as process exit before the browser closes. Ask it
                // to wait; do not disable the launcher or relax liveness.
                args.push("--wait-for-browser".into());
                profile_caveats.push("Windows Gecko launcher waits for the browser process".into());
            }
            out.push(CandidateStrategy {
                tier: 1,
                name: "gecko_profile".into(),
                args: args.clone(),
                env: base_env.clone(),
                window_stamp: false,
                caveats: profile_caveats.clone(),
            });
            out.push(CandidateStrategy {
                tier: 2,
                name: "gecko_profile_plus_env_isolation".into(),
                args,
                env: with_os_env(base_env.clone(), target_os),
                window_stamp: false,
                caveats: profile_caveats.clone(),
            });
            out.push(CandidateStrategy {
                tier: 3,
                name: "os_isolation_only".into(),
                args: vec![],
                env: with_os_env(base_env, target_os),
                window_stamp: false,
                caveats,
            });
        }
        Framework::TelegramDesktop => {
            let args = vec!["-workdir".into(), "{profile_dir}".into()];
            let mut env = env_map(&[("SEPARATELY_PROFILE_DIR", "{profile_dir}")]);
            if target_os == "windows" {
                // Preserve a separate data folder for embedded WebViews too.
                env.insert(
                    "WEBVIEW2_USER_DATA_FOLDER".into(),
                    "{profile_dir}/webview2".into(),
                );
            }
            let caveats = vec![
                "Works only with verified native Telegram workdir binding; system services may still write outside it".into(),
            ];
            out.push(CandidateStrategy {
                tier: 1,
                name: "telegram_workdir".into(),
                args: args.clone(),
                env: env.clone(),
                window_stamp: false,
                caveats: caveats.clone(),
            });
            out.push(CandidateStrategy {
                tier: 2,
                name: "telegram_workdir_plus_env_isolation".into(),
                args,
                env: with_os_env(env, target_os),
                window_stamp: false,
                caveats,
            });
        }
        Framework::LibreOffice => {
            let mut env = os_env_map(target_os);
            let mut caveats = vec![
                "LibreOffice uses a dedicated file URL for its user profile; requires --verify"
                    .into(),
            ];
            if target_os == "windows" {
                // LibreOffice 26.8 asks the Windows shell to create its default
                // Documents folder even with UserInstallation supplied (tdf#174139).
                // Keep the process-local home in the existing owned profile. This
                // is not a registry redirect and cannot override every configured
                // Known Folder; the verify gate still catches writes elsewhere.
                env.insert("USERPROFILE".into(), "{profile_dir}".into());
                caveats.push(
                    "Windows default Documents use a private process home; redirected Known Folders still require verification".into(),
                );
            }
            out.push(CandidateStrategy {
                tier: 2,
                name: "libreoffice_profile_url_plus_env".into(),
                args: vec![crate::profile_template::LIBREOFFICE_PROFILE_ARG.into()],
                env,
                window_stamp: false,
                caveats,
            });
        }
        Framework::KeePassXC => {
            // Qt can locate roaming/local settings outside an overridden
            // HOME on macOS. Bind both native paths explicitly. Private
            // temp/cache directories also scope the single-instance lock
            // and Linux's legacy local-settings migration.
            out.push(CandidateStrategy {
                tier: 2,
                name: "keepassxc_profile_configs_plus_env".into(),
                args: [
                    "--config",
                    "{profile_dir}/keepassxc.ini",
                    "--localconfig",
                    "{profile_dir}/keepassxc-local.ini",
                ]
                .map(str::to_string)
                .to_vec(),
                env: os_env_map(target_os),
                window_stamp: target_os == "windows",
                caveats: vec![
                    "Both KeePassXC settings files are profile-local; OS preferences and browser integration still require verification".into(),
                ],
            });
        }
        Framework::Qt | Framework::Gtk | Framework::Unknown => {
            let args = vec!["--user-data-dir={profile_dir}".to_string()];
            let base_env = env_map(&[("SEPARATELY_PROFILE_DIR", "{profile_dir}")]);
            out.push(CandidateStrategy {
                tier: 1,
                name: "app_flags".into(),
                args: args.clone(),
                env: base_env.clone(),
                window_stamp: false,
                caveats: vec!["Generic isolation strategy; requires --verify".into()],
            });
            let env = with_os_env(base_env, target_os);
            let (tier2_name, tier2_caveat) = if target_os == "windows" {
                (
                    "windows_appdata_env",
                    "APPDATA/LOCALAPPDATA isolation requires --verify",
                )
            } else if target_os == "linux" {
                (
                    "bwrap_fake_home",
                    "HOME + XDG_* isolation requires --verify",
                )
            } else {
                (
                    "home_override_requires_verify",
                    "HOME override requires --verify; macOS cfprefsd may bypass HOME",
                )
            };
            out.push(CandidateStrategy {
                tier: 2,
                name: tier2_name.into(),
                args: args.clone(),
                env: env.clone(),
                window_stamp: false,
                caveats: vec![tier2_caveat.into()],
            });
            if target_os == "windows" {
                out.push(CandidateStrategy {
                    tier: 3,
                    name: "os_isolation_with_stamp".into(),
                    args: vec![],
                    env,
                    window_stamp: true,
                    caveats: vec!["registry state (HKCU) may remain shared".into()],
                });
            } else {
                out.push(CandidateStrategy {
                    tier: 3,
                    name: "os_isolation_only".into(),
                    args: vec![],
                    env,
                    window_stamp: false,
                    caveats: vec!["pure OS isolation requires --verify".into()],
                });
            }
        }
    }
    if target_os == "macos" {
        for strategy in &mut out {
            strategy
                .env
                .entry("CFFIXED_USER_HOME".to_string())
                .or_insert_with(|| "{profile_dir}/home".to_string());
        }
    }
    apply_flags(&mut out, flags);
    out
}

pub fn probe_path(input: &Path) -> Result<ProbeFingerprint, Failure> {
    let target = normalize_target(input)?;
    let mut matched = BTreeSet::new();
    let mut flags = BTreeSet::new();
    let mut warnings = Vec::new();
    let mut schemes = BTreeSet::new();

    if let Some(marker) = &target.lnk_marker {
        matched.insert(marker.clone());
    }
    if let Some(marker) = &target.squirrel_marker {
        matched.insert(marker.clone());
        warnings.push("Squirrel Update.exe versioned folder detected; verify updates do not share profile data".to_string());
    }
    if target.appimage {
        flags.insert("appimage_fuse".to_string());
        matched.insert(target.resolved_binary.clone());
        warnings.push("FUSE mount may fail inside bwrap; run --appimage-extract first".to_string());
    }

    if let Some(plist) = &target.info_plist {
        if let Ok(text) = fs::read_to_string(plist) {
            let raw_schemes = plist_array_strings_after_key(&text, "CFBundleURLSchemes");
            if !raw_schemes.is_empty() {
                matched.insert(plist.clone());
            }
            for raw in raw_schemes {
                if let Some(scheme) = normalize_scheme(&raw) {
                    schemes.insert(scheme);
                }
            }
        }
    }

    if let Some(bundle) = &target.bundle_root {
        let mut sandbox = file_contains_any(
            &target.resolved_binary,
            &[b"com.apple.security.app-sandbox"],
        )
        .is_some();
        if let Ok(entries) = fs::read_dir(bundle.join("Contents")) {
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
                    matched.insert(path);
                    sandbox = true;
                }
            }
        }
        if sandbox {
            flags.insert("app_sandbox".to_string());
            matched.insert(target.resolved_binary.clone());
            warnings.push("macOS App Sandbox entitlement detected; cfprefsd/container isolation bypass risk; require --verify".to_string());
        }
    }

    let mut framework = if is_telegram_desktop(&target) {
        matched.insert(target.resolved_binary.clone());
        Some((Framework::TelegramDesktop, Confidence::High))
    } else if is_keepassxc(&target) {
        matched.insert(target.resolved_binary.clone());
        Some((Framework::KeePassXC, Confidence::High))
    } else {
        libreoffice_bootstrap(&target).map(|bootstrap| {
            matched.insert(bootstrap);
            (Framework::LibreOffice, Confidence::High)
        })
    };

    if let Some((path, text)) = framework
        .is_none()
        .then(|| find_product_json(&target.root_dirs))
        .flatten()
    {
        matched.insert(path);
        if let Some(proto) = json_string_field(&text, "urlProtocol") {
            if let Some(scheme) = normalize_scheme(&proto) {
                schemes.insert(scheme);
            }
        }
        framework = Some((Framework::VscodeFork, Confidence::High));
    }

    if framework.is_none() {
        if let Some((path, text)) = find_asar(&target.root_dirs) {
            matched.insert(path);
            let proto = json_string_field(&text, "urlProtocol");
            if let Some(raw) = &proto {
                if let Some(scheme) = normalize_scheme(raw) {
                    schemes.insert(scheme);
                }
            }
            let is_vscode =
                text.contains("\"dataFolderName\"") || text.contains("\"product.json\"");
            framework = Some((
                if is_vscode {
                    Framework::VscodeFork
                } else {
                    Framework::Electron
                },
                Confidence::High,
            ));
        }
    }

    if framework.is_none() {
        if let Some(path) = find_marker_rels(
            &target.root_dirs,
            &[
                "Contents/Frameworks/Electron Framework.framework",
                "Frameworks/Electron Framework.framework",
                "Electron Framework.framework",
            ],
        ) {
            matched.insert(path);
            framework = Some((Framework::Electron, Confidence::High));
        }
    }

    if framework.is_none() {
        if let Some(path) = find_marker_name(&target.root_dirs, "WebView2Loader.dll") {
            matched.insert(path);
            framework = Some((Framework::WebView2, Confidence::High));
        }
    }

    if framework.is_none() && os_key() == "windows" {
        if let Some(hit) = file_contains_any(
            &target.resolved_binary,
            &[b"WebView2Loader.dll", b"WebView2"],
        ) {
            matched.insert(target.resolved_binary.clone());
            let confidence = if hit.as_slice() == &b"WebView2Loader.dll"[..] {
                Confidence::High
            } else {
                Confidence::Medium
            };
            framework = Some((Framework::WebView2, confidence));
        }
    }

    if framework.is_none() {
        if let Some(path) = find_marker_rels(
            &target.root_dirs,
            &[
                "chrome_100_percent.pak",
                "resources/chrome_100_percent.pak",
                "Contents/Resources/chrome_100_percent.pak",
                "libcef.so",
                "resources/libcef.so",
                "chrome.dll",
                "resources/chrome.dll",
                "libcef.dll",
            ],
        ) {
            matched.insert(path);
            framework = Some((Framework::ChromiumCef, Confidence::High));
        }
    }

    if framework.is_none() {
        if let Some(omni) = find_marker_name(&target.root_dirs, "omni.ja") {
            matched.insert(omni);
            let lib = find_marker_name(&target.root_dirs, "xul.dll")
                .or_else(|| find_marker_name(&target.root_dirs, "libxul.so"))
                .or_else(|| find_marker_name(&target.root_dirs, "libxul.dylib"));
            if let Some(lib) = lib {
                matched.insert(lib);
                framework = Some((Framework::Gecko, Confidence::High));
            } else {
                framework = Some((Framework::Gecko, Confidence::Medium));
            }
        }
    }

    if framework.is_none()
        && file_contains_any(
            &target.resolved_binary,
            &[b"libQt", b"Qt5Core", b"Qt6Core", b"QtCore"],
        )
        .is_some()
    {
        matched.insert(target.resolved_binary.clone());
        framework = Some((Framework::Qt, Confidence::Medium));
    }

    if framework.is_none()
        && file_contains_any(
            &target.resolved_binary,
            &[b"libgtk", b"libwebkit", b"webkit2gtk", b"gtk-3", b"gtk4"],
        )
        .is_some()
    {
        matched.insert(target.resolved_binary.clone());
        framework = Some((Framework::Gtk, Confidence::Medium));
    }

    for scheme in desktop_schemes(&target.resolved_binary) {
        schemes.insert(scheme);
    }

    if let Some(marker) = detect_msix(&target) {
        flags.insert("msix_container".to_string());
        matched.insert(marker);
        warnings.push("MSIX/WindowsApps container detected; WinRT ApplicationData virtualization and Job Object breakout risk".to_string());
    }

    let (framework, confidence) = framework.unwrap_or((Framework::Unknown, Confidence::Low));
    let requires_verify = matches!(
        framework,
        Framework::LibreOffice | Framework::TelegramDesktop | Framework::KeePassXC
    ) || confidence == Confidence::Low
        || flags.contains("app_sandbox")
        || flags.contains("appimage_fuse");
    let candidate_strategies = build_candidates(framework, &flags, os_key());

    Ok(ProbeFingerprint {
        resolved_binary: target.resolved_binary,
        framework,
        confidence,
        container_flags: flags.into_iter().collect(),
        detected_oauth_schemes: schemes.into_iter().collect(),
        candidate_strategies,
        matched_markers: matched.into_iter().collect(),
        warnings,
        requires_verify,
    })
}

#[cfg(test)]
mod candidate_tests {
    use super::*;

    #[test]
    fn only_windows_libreoffice_pins_documents_to_the_managed_profile() {
        let flags = BTreeSet::new();
        for os in ["windows", "linux", "macos"] {
            let candidates = build_candidates(Framework::LibreOffice, &flags, os);
            assert_eq!(candidates.len(), 1);
            let candidate = &candidates[0];
            assert_eq!(
                candidate.args,
                [crate::profile_template::LIBREOFFICE_PROFILE_ARG]
            );
            assert_eq!(
                candidate.env.get("USERPROFILE").map(String::as_str),
                (os == "windows").then_some("{profile_dir}"),
                "{os} must not use the account's Documents directory for this recipe"
            );
            for framework in [
                Framework::Gecko,
                Framework::TelegramDesktop,
                Framework::Electron,
            ] {
                // Only LibreOffice pins USERPROFILE directly to {profile_dir};
                // other strategies may inherit os_env_map's profile home.
                for candidate in build_candidates(framework, &flags, os) {
                    let profile = candidate.env.get("USERPROFILE").map(String::as_str);
                    assert!(
                        profile.is_none_or(|value| value == "{profile_dir}/home"),
                        "{os}: {framework:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn only_profile_bound_windows_gecko_candidates_keep_native_launcher_alive() {
        let flags = BTreeSet::new();
        for (os, windows) in [("windows", true), ("macos", false), ("linux", false)] {
            let candidates = build_candidates(Framework::Gecko, &flags, os);
            assert_eq!(candidates.len(), 3);
            for candidate in &candidates[..2] {
                let mut exact = vec!["--profile", "{profile_dir}", "--no-remote"];
                if windows {
                    exact.push("--wait-for-browser");
                }
                assert_eq!(candidate.args, exact, "{os}: {}", candidate.name);
            }
            assert!(candidates[2].args.is_empty(), "{os}");
            assert!(
                candidates[2].caveats.iter().all(|c| !c.contains("waits")),
                "the fallback takes no launcher option: {os}"
            );
            for candidate in candidates {
                assert_eq!(
                    candidate.env["MOZ_APP_DATA"],
                    "{profile_dir}/firefox-roaming"
                );
                assert_eq!(
                    candidate.env["MOZ_LOCAL_APP_DATA"],
                    "{profile_dir}/firefox-local"
                );
                assert_eq!(candidate.env["MOZ_NO_REMOTE"], "1");
                assert_eq!(candidate.env["MOZ_CRASHREPORTER_DISABLE"], "1");
            }
            let electron = build_candidates(Framework::Electron, &flags, os);
            assert!(electron
                .iter()
                .all(|c| !c.args.iter().any(|a| a == "--wait-for-browser")));
        }
    }
}
