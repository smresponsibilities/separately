use super::{ProbeFingerprint, VerifyAttempt};
use crate::{json_escape, Failure};
use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::env;
use std::fs;
use std::io::Read;
use std::path::Path;
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

pub struct ReportData<'a> {
    pub fingerprint: &'a ProbeFingerprint,
    pub attempts: &'a [VerifyAttempt],
    pub failure: Option<&'a Failure>,
    pub exit_code: i32,
    pub emitted_yaml: Option<&'a str>,
    pub recipe_id: Option<&'a str>,
}

struct Redactor {
    replacements: Vec<(String, String)>,
}

impl Redactor {
    fn new() -> Redactor {
        let mut replacements: Vec<(String, String)> = vec![];
        for name in ["HOME", "USERPROFILE"] {
            let Ok(value) = env::var(name) else {
                continue;
            };
            if value.is_empty() {
                continue;
            }
            replacements.push((value, "<HOME>".into()));
        }
        for (key, value) in env::vars() {
            let upper = key.to_ascii_uppercase();
            let secret = ["TOKEN", "KEY", "SECRET", "PASS"]
                .iter()
                .any(|needle| upper.contains(needle));
            if secret && value.len() >= 3 {
                replacements.push((value, "<REDACTED>".into()));
            }
        }
        replacements.sort_by_key(|(from, _)| Reverse(from.len()));
        Redactor { replacements }
    }

    fn apply(&self, text: &str) -> String {
        let mut out = text.to_string();
        for (from, to) in &self.replacements {
            if !from.is_empty() && out.contains(from) {
                out = out.replace(from, to);
            }
        }
        out
    }
}

fn os_version() -> String {
    if cfg!(target_os = "linux") {
        let release = fs::read_to_string("/proc/sys/kernel/osrelease")
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        let name = fs::read_to_string("/etc/os-release")
            .ok()
            .and_then(|text| {
                text.lines().find_map(|line| {
                    line.strip_prefix("PRETTY_NAME=")
                        .map(|v| v.trim().trim_matches('"').to_string())
                })
            })
            .unwrap_or_else(|| "Linux".into());
        if release.is_empty() {
            format!("{name} ({})", env::consts::ARCH)
        } else {
            format!("{name} ({release}, {})", env::consts::ARCH)
        }
    } else if cfg!(target_os = "macos") {
        let version = Command::new("sw_vers")
            .arg("-productVersion")
            .output()
            .ok()
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
            .unwrap_or_default();
        if version.is_empty() {
            format!("macOS ({})", env::consts::ARCH)
        } else {
            format!("macOS {version} ({})", env::consts::ARCH)
        }
    } else if cfg!(target_os = "windows") {
        let version = Command::new("cmd")
            .args(["/C", "ver"])
            .output()
            .ok()
            .map(|out| String::from_utf8_lossy(&out.stdout).trim().to_string())
            .unwrap_or_default();
        if version.is_empty() {
            format!("Windows ({})", env::consts::ARCH)
        } else {
            format!("{version} ({})", env::consts::ARCH)
        }
    } else {
        format!("{} ({})", env::consts::OS, env::consts::ARCH)
    }
}

struct Sha256 {
    state: [u32; 8],
    buffer: Vec<u8>,
    length: u64,
}

const SHA256_K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

fn sha256_compress(state: &mut [u32; 8], chunk: &[u8]) {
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
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *state;
    for i in 0..64 {
        let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
        let ch = (e & f) ^ (!e & g);
        let t1 = hh
            .wrapping_add(s1)
            .wrapping_add(ch)
            .wrapping_add(SHA256_K[i])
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
    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
    state[4] = state[4].wrapping_add(e);
    state[5] = state[5].wrapping_add(f);
    state[6] = state[6].wrapping_add(g);
    state[7] = state[7].wrapping_add(hh);
}

impl Sha256 {
    fn new() -> Sha256 {
        Sha256 {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
            buffer: vec![],
            length: 0,
        }
    }

    fn update(&mut self, data: &[u8]) {
        self.length = self.length.wrapping_add(data.len() as u64);
        self.buffer.extend_from_slice(data);
        while self.buffer.len() >= 64 {
            let block: Vec<u8> = self.buffer.drain(..64).collect();
            sha256_compress(&mut self.state, &block);
        }
    }

    fn finish(mut self) -> String {
        let bit_len = self.length.wrapping_mul(8);
        self.buffer.push(0x80);
        while self.buffer.len() % 64 != 56 {
            self.buffer.push(0);
        }
        self.buffer.extend_from_slice(&bit_len.to_be_bytes());
        let buffer = std::mem::take(&mut self.buffer);
        for block in buffer.chunks(64) {
            sha256_compress(&mut self.state, block);
        }
        self.state.iter().map(|x| format!("{x:08x}")).collect()
    }
}

fn binary_sha256_prefix(path: &Path) -> String {
    let Ok(mut file) = fs::File::open(path) else {
        return "unavailable".into();
    };
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => hasher.update(&buf[..n]),
            Err(_) => return "unavailable".into(),
        }
    }
    hasher.finish().chars().take(12).collect()
}

fn json_array(items: &[String]) -> String {
    format!(
        "[{}]",
        items
            .iter()
            .map(|item| format!("\"{}\"", json_escape(item)))
            .collect::<Vec<_>>()
            .join(",")
    )
}

fn json_string_map(map: &BTreeMap<String, String>) -> String {
    let entries: Vec<String> = map
        .iter()
        .map(|(k, v)| format!("\"{}\":\"{}\"", json_escape(k), json_escape(v)))
        .collect();
    format!("{{{}}}", entries.join(","))
}

fn json_nullable(value: Option<&str>) -> String {
    match value {
        Some(text) => format!("\"{}\"", json_escape(text)),
        None => "null".into(),
    }
}

fn failing_phase_for(attempts: &[VerifyAttempt], exit_code: i32) -> Option<u8> {
    attempts
        .iter()
        .rev()
        .find(|attempt| attempt.exit_code == exit_code)
        .and_then(|attempt| attempt.failing_phase)
}

fn collect_os_checks(attempts: &[VerifyAttempt]) -> BTreeMap<String, String> {
    let mut checks = BTreeMap::new();
    for attempt in attempts {
        for (name, status) in &attempt.os_checks {
            checks.insert(name.clone(), status.clone());
        }
    }
    checks
}

fn collect_warnings(fingerprint: &ProbeFingerprint, attempts: &[VerifyAttempt]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = vec![];
    for warning in fingerprint
        .warnings
        .iter()
        .chain(attempts.iter().flat_map(|a| a.warnings.iter()))
    {
        if seen.insert(warning.clone()) {
            out.push(warning.clone());
        }
    }
    out
}

fn attempt_json(redactor: &Redactor, index: usize, attempt: &VerifyAttempt) -> String {
    let leaked: Vec<String> = attempt
        .leaked_paths
        .iter()
        .map(|leak| redactor.apply(&leak.rel_path))
        .collect();
    let failure = attempt
        .failure
        .as_ref()
        .map(|f| redactor.apply(&f.to_string()));
    format!(
        "{{\"candidate\":{},\"strategy_name\":\"{}\",\"tier\":{},\"status\":\"{}\",\"exit_code\":{},\"duration_ms\":{},\"dual_instance\":\"{}\",\"files_a\":{},\"files_b\":{},\"leaked_paths\":{},\"failure\":{}}}",
        index + 1,
        json_escape(&redactor.apply(&attempt.strategy_name)),
        attempt.tier,
        if attempt.passed { "passed" } else { "failed" },
        attempt.exit_code,
        attempt.duration_ms,
        json_escape(&attempt.dual_instance),
        attempt.files_a,
        attempt.files_b,
        json_array(&leaked),
        json_nullable(failure.as_deref())
    )
}

pub fn render_report(data: &ReportData<'_>) -> String {
    let redactor = Redactor::new();
    let leaked_paths: Vec<String> = if data.exit_code == 0 {
        vec![]
    } else {
        let matching: Vec<&VerifyAttempt> = data
            .attempts
            .iter()
            .filter(|attempt| attempt.exit_code == data.exit_code)
            .collect();
        let source: Vec<&VerifyAttempt> = if matching.is_empty() {
            data.attempts.iter().collect()
        } else {
            matching
        };
        let mut paths = BTreeSet::new();
        for attempt in source {
            for leak in &attempt.leaked_paths {
                paths.insert(leak.rel_path.clone());
            }
        }
        paths
            .into_iter()
            .map(|path| redactor.apply(&path))
            .collect()
    };
    let os_checks = collect_os_checks(data.attempts);
    let warnings: Vec<String> = collect_warnings(data.fingerprint, data.attempts)
        .into_iter()
        .map(|warning| redactor.apply(&warning))
        .collect();
    let failing_phase = if data.exit_code == 0 {
        None
    } else {
        failing_phase_for(data.attempts, data.exit_code)
    };
    let remediation = data
        .failure
        .map(|failure| redactor.apply(&failure.remediation()));
    let binary_path = redactor.apply(&super::emit::clean_path(&data.fingerprint.resolved_binary));
    let markers: Vec<String> = data
        .fingerprint
        .matched_markers
        .iter()
        .map(|marker| redactor.apply(&marker.to_string_lossy()))
        .collect();
    let flags: Vec<String> = data
        .fingerprint
        .container_flags
        .iter()
        .map(|flag| redactor.apply(flag))
        .collect();
    let schemes: Vec<String> = data
        .fingerprint
        .detected_oauth_schemes
        .iter()
        .map(|scheme| redactor.apply(scheme))
        .collect();
    let attempts: Vec<String> = data
        .attempts
        .iter()
        .enumerate()
        .map(|(index, attempt)| attempt_json(&redactor, index, attempt))
        .collect();
    let emitted_yaml = data.emitted_yaml.map(|yaml| redactor.apply(yaml));
    format!(
        "{{\"schema\":1,\"os\":\"{}\",\"os_version\":\"{}\",\"binary_path\":\"{}\",\"binary_sha256_prefix\":\"{}\",\"status\":\"{}\",\"exit_code\":{},\"failing_phase\":{},\"leaked_paths\":{},\"os_checks\":{},\"warnings\":{},\"fingerprint\":{{\"framework\":\"{}\",\"confidence\":\"{}\",\"requires_verify\":{},\"container_flags\":{},\"detected_oauth_schemes\":{},\"matched_markers\":{}}},\"candidate_attempts\":[{}],\"recipe_id\":{},\"emitted_yaml\":{},\"remediation_hint\":{}}}\n",
        json_escape(env::consts::OS),
        json_escape(&redactor.apply(&os_version())),
        json_escape(&binary_path),
        json_escape(&binary_sha256_prefix(&data.fingerprint.resolved_binary)),
        if data.exit_code == 0 { "passed" } else { "failed" },
        data.exit_code,
        match failing_phase {
            Some(phase) => phase.to_string(),
            None => "null".into(),
        },
        json_array(&leaked_paths),
        json_string_map(&os_checks),
        json_array(&warnings),
        data.fingerprint.framework.as_str(),
        data.fingerprint.confidence.as_str(),
        data.fingerprint.requires_verify,
        json_array(&flags),
        json_array(&schemes),
        json_array(&markers),
        attempts.join(","),
        json_nullable(data.recipe_id.map(|id| redactor.apply(id)).as_deref()),
        json_nullable(emitted_yaml.as_deref()),
        json_nullable(remediation.as_deref())
    )
}

pub fn write_report_atomic(path: &Path, json: &str) -> Result<(), Failure> {
    if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).map_err(|e| Failure::PartialSetupRolledBack {
            step: "report dir".into(),
            source: e.to_string(),
        })?;
    }
    let file_name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "probe-report.json".into());
    let tmp = path.with_file_name(format!(".{file_name}.tmp-{}", std::process::id()));
    fs::write(&tmp, json).map_err(|e| Failure::PartialSetupRolledBack {
        step: "report write".into(),
        source: e.to_string(),
    })?;
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(Failure::PartialSetupRolledBack {
            step: "report write".into(),
            source: e.to_string(),
        });
    }
    Ok(())
}

pub struct ProgressStream {
    last_ms: u64,
}

impl ProgressStream {
    pub fn new() -> ProgressStream {
        ProgressStream { last_ms: 0 }
    }

    fn next_timestamp(&mut self) -> u64 {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0);
        if now <= self.last_ms {
            self.last_ms += 1;
        } else {
            self.last_ms = now;
        }
        self.last_ms
    }

    fn event(&mut self, kind: &str, fields: &str) -> String {
        let ts = self.next_timestamp();
        format!(
            "{{\"schema\":1,\"event\":\"{}\",\"timestamp_ms\":{}{}}}",
            json_escape(kind),
            ts,
            fields
        )
    }

    pub fn from_progress_line(&mut self, line: &str) -> Vec<String> {
        if let Some((phase, total, detail)) = parse_phase_line(line) {
            let phase_name = match phase {
                1 => "bootstrap",
                2 => "dual_instance",
                3 => "teardown",
                4 => "leak_diff",
                _ => "probe",
            };
            let start = self.event(
                "phase_start",
                &format!(
                    ",\"phase\":{phase},\"phase_total\":{total},\"phase_name\":\"{phase_name}\""
                ),
            );
            let progress = self.event(
                "phase_progress",
                &format!(
                    ",\"phase\":{phase},\"phase_total\":{total},\"phase_name\":\"{phase_name}\",\"status\":\"complete\",\"message\":\"{}\"",
                    json_escape(detail)
                ),
            );
            return vec![start, progress];
        }
        if let Some((index, total, name, status, exit_code, message)) =
            parse_candidate_progress(line)
        {
            return vec![self.event(
                "candidate_result",
                &format!(
                    ",\"candidate\":{index},\"candidate_total\":{total},\"strategy_name\":\"{}\",\"status\":\"{status}\",\"exit_code\":{exit_code},\"message\":\"{}\"",
                    json_escape(&name),
                    json_escape(&message)
                ),
            )];
        }
        vec![self.event(
            "phase_progress",
            &format!(",\"message\":\"{}\"", json_escape(line)),
        )]
    }

    pub fn probe_complete(
        &mut self,
        status: &str,
        exit_code: i32,
        failing_phase: Option<u8>,
        leaked_paths: usize,
    ) -> String {
        let phase = match failing_phase {
            Some(phase) => phase.to_string(),
            None => "null".into(),
        };
        self.event(
            "probe_complete",
            &format!(
                ",\"status\":\"{}\",\"exit_code\":{},\"failing_phase\":{},\"leaked_paths\":{}",
                json_escape(status),
                exit_code,
                phase,
                leaked_paths
            ),
        )
    }
}

impl Default for ProgressStream {
    fn default() -> Self {
        Self::new()
    }
}

fn parse_phase_line(line: &str) -> Option<(u8, u8, &str)> {
    let rest = line.strip_prefix("[probe] phase ")?;
    let (head, detail) = rest.split_once(':')?;
    let (phase_s, total_s) = head.split_once('/')?;
    let phase = phase_s.trim().parse::<u8>().ok()?;
    let total = total_s.trim().parse::<u8>().ok()?;
    Some((phase, total, detail.trim()))
}

fn parse_candidate_progress(line: &str) -> Option<(usize, usize, String, String, i32, String)> {
    let rest = line
        .strip_prefix("candidate ")
        .or_else(|| line.strip_prefix("[probe] verified candidate "))?;
    let (index_total, after_index) = rest.split_once(' ')?;
    let (index_s, total_s) = index_total.split_once('/')?;
    let index = index_s.parse::<usize>().ok()?;
    let total = total_s.parse::<usize>().ok()?;
    let after_name = after_index.trim_start().strip_prefix('(')?;
    let (name, after_name) = after_name.split_once(')')?;
    let detail = after_name.trim_start().strip_prefix(':')?.trim_start();
    let (status, exit_code) = if detail.starts_with("PASS") {
        ("passed", 0)
    } else if detail.starts_with("FAIL") {
        let code = detail
            .strip_prefix("FAIL (exit ")
            .and_then(|rest| rest.split([':', ' ']).next())
            .and_then(|value| value.parse::<i32>().ok())
            .unwrap_or(24);
        ("failed", code)
    } else {
        return None;
    };
    Some((
        index,
        total,
        name.to_string(),
        status.to_string(),
        exit_code,
        detail.to_string(),
    ))
}
