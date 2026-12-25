use super::CandidateStrategy;
use crate::Failure;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub const DEFAULT_PROBE_TIMEOUT_SECS: u64 = 15;
pub const STABILIZATION_MILLIS: u64 = 4000;

static PROBE_WORKDIR_SEQ: AtomicU64 = AtomicU64::new(0);

type Snapshot = BTreeMap<String, (u64, u128)>;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct LeakEntry {
    pub rel_path: String,
    pub size: u64,
}

impl LeakEntry {
    pub fn label(&self) -> String {
        format!("{} ({} bytes)", self.rel_path, self.size)
    }
}

#[derive(Debug, Clone)]
pub struct VerifyAttempt {
    pub strategy_name: String,
    pub tier: u8,
    pub passed: bool,
    pub exit_code: i32,
    pub failure: Option<Failure>,
    pub leaked_paths: Vec<LeakEntry>,
    pub dual_instance: String,
    pub duration_ms: u64,
    pub files_a: usize,
    pub files_b: usize,
    pub probe_a_pid: Option<u32>,
    pub probe_b_pid: Option<u32>,
}

struct AttemptState<'a> {
    strategy: &'a CandidateStrategy,
    start: Instant,
    files_a: usize,
    files_b: usize,
    probe_a_pid: Option<u32>,
    probe_b_pid: Option<u32>,
}

impl AttemptState<'_> {
    fn fail(
        self,
        failure: Failure,
        leaked_paths: Vec<LeakEntry>,
        dual_instance: &str,
        exit_code: i32,
    ) -> VerifyAttempt {
        VerifyAttempt {
            strategy_name: self.strategy.name.clone(),
            tier: self.strategy.tier,
            passed: false,
            exit_code,
            failure: Some(failure),
            leaked_paths,
            dual_instance: dual_instance.to_string(),
            duration_ms: self.start.elapsed().as_millis() as u64,
            files_a: self.files_a,
            files_b: self.files_b,
            probe_a_pid: self.probe_a_pid,
            probe_b_pid: self.probe_b_pid,
        }
    }

    fn pass(self) -> VerifyAttempt {
        VerifyAttempt {
            strategy_name: self.strategy.name.clone(),
            tier: self.strategy.tier,
            passed: true,
            exit_code: 0,
            failure: None,
            leaked_paths: vec![],
            dual_instance: "passed".to_string(),
            duration_ms: self.start.elapsed().as_millis() as u64,
            files_a: self.files_a,
            files_b: self.files_b,
            probe_a_pid: self.probe_a_pid,
            probe_b_pid: self.probe_b_pid,
        }
    }
}

struct Session {
    root: PathBuf,
    keep: bool,
    children: Vec<Child>,
}

impl Session {
    fn spawn(
        &mut self,
        binary: &Path,
        strategy: &CandidateStrategy,
        profile_dir: &Path,
        decoy_home: &Path,
        label: &str,
    ) -> Result<(), Failure> {
        let mut cmd = Command::new(binary);
        for arg in &strategy.args {
            cmd.arg(fill_profile(arg, profile_dir));
        }
        cmd.env("HOME", decoy_home);
        cmd.env("USERPROFILE", decoy_home);
        cmd.env("APPDATA", decoy_home.join("AppData").join("Roaming"));
        cmd.env("LOCALAPPDATA", decoy_home.join("AppData").join("Local"));
        cmd.env("XDG_CONFIG_HOME", decoy_home.join(".config"));
        cmd.env("XDG_DATA_HOME", decoy_home.join(".local").join("share"));
        cmd.env("XDG_CACHE_HOME", decoy_home.join(".cache"));
        cmd.env("SEPARATELY_PROBE", "1");
        for (key, value) in &strategy.env {
            cmd.env(key, fill_profile(value, profile_dir));
        }
        let stdout = fs::File::create(self.root.join(format!("{label}.stdout"))).map_err(|e| {
            Failure::ProbeInconclusive {
                reason: format!("cannot capture probe stdout: {e}"),
            }
        })?;
        let stderr = fs::File::create(self.root.join(format!("{label}.stderr"))).map_err(|e| {
            Failure::ProbeInconclusive {
                reason: format!("cannot capture probe stderr: {e}"),
            }
        })?;
        cmd.stdin(Stdio::null());
        cmd.stdout(Stdio::from(stdout));
        cmd.stderr(Stdio::from(stderr));
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            cmd.process_group(0);
        }
        let child = cmd.spawn().map_err(|e| Failure::ProbeInconclusive {
            reason: format!("cannot launch {}: {e}", binary.display()),
        })?;
        self.children.push(child);
        Ok(())
    }

    fn poll(&mut self, index: usize) -> Option<ExitStatus> {
        self.children.get_mut(index)?.try_wait().ok().flatten()
    }

    fn pid(&self, index: usize) -> Option<u32> {
        self.children.get(index).map(Child::id)
    }

    fn terminate_all(&mut self) -> usize {
        let mut orphans = 0;
        for child in &mut self.children {
            let pid = child.id();
            let exited = child.try_wait().ok().flatten().is_some();
            if !exited {
                terminate_group(pid, false);
                let deadline = Instant::now() + Duration::from_millis(800);
                let mut stopped = false;
                while Instant::now() < deadline {
                    if child.try_wait().ok().flatten().is_some() {
                        stopped = true;
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                if !stopped {
                    terminate_group(pid, true);
                    let _ = child.wait();
                }
            }
            if process_group_alive(pid) {
                terminate_group(pid, true);
                let deadline = Instant::now() + Duration::from_millis(500);
                while Instant::now() < deadline && process_group_alive(pid) {
                    std::thread::sleep(Duration::from_millis(20));
                }
                if process_group_alive(pid) {
                    orphans += 1;
                }
            }
        }
        orphans
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        let _ = self.terminate_all();
        if self.keep {
            eprintln!("[probe] kept workdir: {}", self.root.display());
        } else {
            let _ = fs::remove_dir_all(&self.root);
        }
    }
}

#[cfg(unix)]
extern "C" {
    fn kill(pid: i32, sig: i32) -> i32;
}

#[cfg(unix)]
fn signal_process_group(pid: u32, signal: i32) {
    unsafe {
        kill(-(pid as i32), signal);
    }
}

#[cfg(unix)]
fn process_group_alive(pid: u32) -> bool {
    unsafe { kill(-(pid as i32), 0) == 0 }
}

#[cfg(not(unix))]
fn process_group_alive(_pid: u32) -> bool {
    false
}

#[cfg(unix)]
fn terminate_group(pid: u32, force: bool) {
    signal_process_group(pid, if force { 9 } else { 15 });
}

#[cfg(windows)]
fn terminate_group(pid: u32, _force: bool) {
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/T", "/F"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

#[cfg(not(any(unix, windows)))]
fn terminate_group(_pid: u32, _force: bool) {}

fn fill_profile(text: &str, profile_dir: &Path) -> String {
    let dir = profile_dir.to_string_lossy();
    let sep = std::path::MAIN_SEPARATOR;
    text.replace("{profile_dir}/", &format!("{dir}{sep}"))
        .replace("{profile_dir}", &dir)
}

fn make_workdir() -> Result<PathBuf, Failure> {
    let seq = PROBE_WORKDIR_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let root = std::env::temp_dir().join(format!(
        "separately-probe-{}-{nanos}-{seq}",
        std::process::id()
    ));
    fs::create_dir_all(&root).map_err(|e| Failure::ProbeInconclusive {
        reason: format!("cannot create probe workdir: {e}"),
    })?;
    Ok(root)
}

fn prepare_workspace(
    decoy: &Path,
    profile_a: &Path,
    profile_b: &Path,
) -> std::io::Result<Snapshot> {
    fs::create_dir_all(decoy)?;
    fs::create_dir_all(profile_a)?;
    fs::create_dir_all(profile_b)?;
    fs::create_dir_all(decoy.join(".ssh"))?;
    fs::write(
        decoy.join(".ssh").join("probe_sentinel"),
        b"probe-sentinel\n",
    )?;
    fs::write(decoy.join(".probe_canary"), b"probe-canary\n")?;
    Ok(snapshot_tree(decoy))
}

fn file_fingerprint(path: &Path) -> Option<(u64, u128)> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if metadata.is_dir() {
        return None;
    }
    let mtime = metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    Some((metadata.len(), mtime))
}

fn rel_path(root: &Path, path: &Path) -> Option<String> {
    let rel = path.strip_prefix(root).ok()?;
    let parts: Vec<String> = rel
        .components()
        .map(|component| component.as_os_str().to_string_lossy().into_owned())
        .collect();
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

fn snapshot_tree(root: &Path) -> Snapshot {
    let mut snapshot = Snapshot::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                stack.push(path);
                continue;
            }
            let Some(rel) = rel_path(root, &path) else {
                continue;
            };
            if let Some(fingerprint) = file_fingerprint(&path) {
                snapshot.insert(rel, fingerprint);
            }
        }
    }
    snapshot
}

fn count_files(root: &Path) -> usize {
    let mut count = 0;
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(file_type) = entry.file_type() else {
                continue;
            };
            if file_type.is_dir() {
                stack.push(entry.path());
            } else {
                count += 1;
            }
        }
    }
    count
}

fn tolerated_decoy_path(rel: &str) -> bool {
    rel.replace('\\', "/") == ".vscode/argv.json"
}

fn diff_snapshots(before: &Snapshot, after: &Snapshot) -> Vec<LeakEntry> {
    let mut leaks = vec![];
    for (rel, (size, mtime)) in after {
        if tolerated_decoy_path(rel) {
            continue;
        }
        match before.get(rel) {
            Some((old_size, old_mtime)) if old_size == size && old_mtime == mtime => {}
            _ => leaks.push(LeakEntry {
                rel_path: rel.clone(),
                size: *size,
            }),
        }
    }
    leaks.sort();
    leaks
}

fn tail_lines(path: &Path, max_lines: usize) -> String {
    let Ok(text) = fs::read_to_string(path) else {
        return String::new();
    };
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join("\n")
}

/// Launches two concurrent instances against a throwaway decoy home, checks
/// bootstrap, dual-instance liveness, clean teardown, and the decoy leak diff.
pub fn verify_candidate(
    binary: &Path,
    strategy: &CandidateStrategy,
    timeout_secs: u64,
    keep_workdir: bool,
    progress: &mut dyn FnMut(&str),
) -> VerifyAttempt {
    let start = Instant::now();
    let mut state = AttemptState {
        strategy,
        start,
        files_a: 0,
        files_b: 0,
        probe_a_pid: None,
        probe_b_pid: None,
    };
    let timeout_secs = timeout_secs.max(1);
    let timeout = Duration::from_secs(timeout_secs);
    let root = match make_workdir() {
        Ok(root) => root,
        Err(f) => return state.fail(f, vec![], "failed", 24),
    };
    let mut session = Session {
        root: root.clone(),
        keep: keep_workdir,
        children: vec![],
    };
    let decoy = root.join("decoy_home");
    let profile_a = root.join("profile-a");
    let profile_b = root.join("profile-b");
    let baseline = match prepare_workspace(&decoy, &profile_a, &profile_b) {
        Ok(snapshot) => snapshot,
        Err(e) => {
            let f = Failure::ProbeInconclusive {
                reason: format!("cannot prepare decoy_home: {e}"),
            };
            return state.fail(f, vec![], "failed", 24);
        }
    };
    if let Err(f) = session.spawn(binary, strategy, &profile_a, &decoy, "probe-a") {
        return state.fail(f, vec![], "failed", 24);
    }
    let pid_a = session.pid(0).unwrap_or(0);
    state.probe_a_pid = Some(pid_a);
    let bootstrap_start = Instant::now();
    let mut bootstrapped = false;
    let mut a_exit: Option<ExitStatus> = None;
    loop {
        if let Some(status) = session.poll(0) {
            a_exit = Some(status);
            break;
        }
        if count_files(&profile_a) > 0 {
            bootstrapped = true;
            break;
        }
        let after = snapshot_tree(&decoy);
        if !diff_snapshots(&baseline, &after).is_empty() {
            bootstrapped = true;
            break;
        }
        if bootstrap_start.elapsed() >= timeout {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    if !bootstrapped {
        if let Some(status) = a_exit {
            let code = status.code().unwrap_or(-1);
            let tail = tail_lines(&root.join("probe-a.stderr"), 20);
            let reason = if tail.trim().is_empty() {
                format!("probe-a exited early (code={code}) before writing to profile_dir")
            } else {
                format!(
                    "probe-a exited early (code={code}) before writing to profile_dir; last stderr: {}",
                    tail.replace('\n', " | ")
                )
            };
            let f = Failure::ProbeInconclusive { reason };
            return state.fail(f, vec![], "failed", 24);
        }
        let f = Failure::ProbeInconclusive {
            reason: format!("no files written to profile_dir within {timeout_secs}s"),
        };
        return state.fail(f, vec![], "failed", 24);
    }
    let files_a_boot = count_files(&profile_a);
    state.files_a = files_a_boot;
    progress(&format!(
        "[probe] phase 1/4: bootstrap probe-a (pid={pid_a}, {files_a_boot} files written in {:.1}s)",
        bootstrap_start.elapsed().as_secs_f64()
    ));
    if session.poll(0).is_some() {
        let f = Failure::ProbeInconclusive {
            reason: "probe-a exited before the dual-instance check".into(),
        };
        return state.fail(f, vec![], "failed", 24);
    }
    if let Err(f) = session.spawn(binary, strategy, &profile_b, &decoy, "probe-b") {
        return state.fail(f, vec![], "failed", 24);
    }
    let pid_b = session.pid(1).unwrap_or(0);
    state.probe_b_pid = Some(pid_b);
    if pid_b == pid_a {
        let f = Failure::ProbeInconclusive {
            reason: format!("probe-b reused probe-a pid {pid_a}"),
        };
        return state.fail(f, vec![], "failed", 24);
    }
    let stabilize_start = Instant::now();
    let mut collapse: Option<(i32, u64)> = None;
    let mut a_died: Option<i32> = None;
    let mut b_died: Option<i32> = None;
    loop {
        let a_status = session.poll(0);
        let b_status = session.poll(1);
        if let Some(status) = b_status {
            if a_status.is_none() {
                collapse = Some((
                    status.code().unwrap_or(-1),
                    stabilize_start.elapsed().as_millis() as u64,
                ));
                break;
            }
            b_died = Some(status.code().unwrap_or(-1));
        }
        if let Some(status) = a_status {
            a_died = Some(status.code().unwrap_or(-1));
        }
        if a_died.is_some() || b_died.is_some() {
            break;
        }
        if stabilize_start.elapsed() >= Duration::from_millis(STABILIZATION_MILLIS) {
            break;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    if let Some((code, ms)) = collapse {
        let detail = format!(
            "probe-b exited early (code={code} after {ms}ms) while probe-a remained alive — single-instance lock collapsed"
        );
        let _ = session.terminate_all();
        let f = Failure::ProbeSingleInstanceCollapse { detail };
        return state.fail(f, vec![], "failed", 23);
    }
    if let Some(code) = a_died {
        let _ = session.terminate_all();
        let f = Failure::ProbeInconclusive {
            reason: format!("probe-a exited early (code={code}) during the dual-instance check"),
        };
        return state.fail(f, vec![], "failed", 24);
    }
    if let Some(code) = b_died {
        let _ = session.terminate_all();
        let f = Failure::ProbeInconclusive {
            reason: format!("probe-b exited early (code={code}) during the dual-instance check"),
        };
        return state.fail(f, vec![], "failed", 24);
    }
    let alive_secs = stabilize_start.elapsed().as_secs_f64();
    let files_a = count_files(&profile_a);
    let files_b = count_files(&profile_b);
    state.files_a = files_a;
    state.files_b = files_b;
    progress(&format!(
        "[probe] phase 2/4: dual-instance check (probe-a pid={pid_a}, probe-b pid={pid_b}, alive {alive_secs:.1}s)"
    ));
    let orphans = session.terminate_all();
    progress(&format!(
        "[probe] phase 3/4: teardown ({orphans} orphan processes)"
    ));
    if orphans > 0 {
        let f = Failure::ProbeInconclusive {
            reason: format!("teardown left {orphans} orphan process(es)"),
        };
        return state.fail(f, vec![], "failed", 24);
    }
    let after = snapshot_tree(&decoy);
    let leaks = diff_snapshots(&baseline, &after);
    progress(&format!(
        "[probe] phase 4/4: decoy_home diff ({} leaked paths)",
        leaks.len()
    ));
    let dual = if files_a > 0 && files_b > 0 {
        "passed"
    } else {
        "failed"
    };
    if !leaks.is_empty() {
        let labels: Vec<String> = leaks.iter().map(LeakEntry::label).collect();
        let f = Failure::ProbeLeakDetected {
            leaked_paths: labels,
        };
        return state.fail(f, leaks, dual, 22);
    }
    if files_a == 0 || files_b == 0 {
        let which = if files_a == 0 { "probe-a" } else { "probe-b" };
        let f = Failure::ProbeInconclusive {
            reason: format!("{which} wrote no files to profile_dir after stabilization"),
        };
        return state.fail(f, vec![], dual, 24);
    }
    state.pass()
}
