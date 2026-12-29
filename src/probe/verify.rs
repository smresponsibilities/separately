use super::{CandidateStrategy, Framework};
use crate::Failure;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use std::{fs, io};

pub const DEFAULT_PROBE_TIMEOUT_SECS: u64 = 15;
pub const STABILIZATION_MILLIS: u64 = 4000;

static PROBE_WORKDIR_SEQ: AtomicU64 = AtomicU64::new(0);
const WORKSPACE_CLEANUP: &str = "probe_workspace_cleanup";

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
    pub os_checks: BTreeMap<String, String>,
    pub warnings: Vec<String>,
    pub window_stamp: bool,
    pub failing_phase: Option<u8>,
}

impl VerifyAttempt {
    pub(super) fn cleanup_blocked(&self) -> bool {
        self.os_checks.get(WORKSPACE_CLEANUP).map(String::as_str) == Some("fail")
    }
}

struct AttemptState<'a> {
    strategy: &'a CandidateStrategy,
    start: Instant,
    files_a: usize,
    files_b: usize,
    probe_a_pid: Option<u32>,
    probe_b_pid: Option<u32>,
    os_checks: BTreeMap<String, String>,
    warnings: Vec<String>,
    window_stamp: bool,
    failing_phase: Option<u8>,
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
            os_checks: self.os_checks,
            warnings: self.warnings,
            window_stamp: self.window_stamp,
            failing_phase: self.failing_phase,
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
            os_checks: self.os_checks,
            warnings: self.warnings,
            window_stamp: self.window_stamp,
            failing_phase: None,
        }
    }
}

struct Session {
    root: PathBuf,
    keep: bool,
    finished: bool,
    stopped: Option<usize>,
    children: Vec<Child>,
    #[cfg(target_os = "windows")]
    jobs: Vec<Option<super::os_windows::ProbeJob>>,
    #[cfg(target_os = "windows")]
    job_ok: Vec<bool>,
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
        #[cfg(target_os = "linux")]
        let mut cmd = linux_spawn_command(binary, strategy, profile_dir, decoy_home)?;
        #[cfg(not(target_os = "linux"))]
        let mut cmd = {
            let mut cmd = Command::new(binary);
            cmd.args(probe_args(strategy, profile_dir)?);
            cmd
        };
        configure_probe_environment(&mut cmd, &self.root, strategy, profile_dir, decoy_home)?;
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
        #[cfg(target_os = "windows")]
        let pid = child.id();
        self.children.push(child);
        #[cfg(target_os = "windows")]
        {
            let job = super::os_windows::ProbeJob::new();
            let contained = match &job {
                Some(job) => job.assign(pid) && job.contains(pid),
                None => false,
            };
            self.jobs.push(job);
            self.job_ok.push(contained);
        }
        Ok(())
    }

    #[cfg(target_os = "windows")]
    fn job_ok(&self, index: usize) -> bool {
        self.job_ok.get(index).copied().unwrap_or(false)
    }

    #[cfg(target_os = "windows")]
    fn job_pids(&self, index: usize) -> Vec<u32> {
        self.jobs
            .get(index)
            .and_then(|job| job.as_ref())
            .map(super::os_windows::ProbeJob::pids)
            .unwrap_or_default()
    }

    fn poll(&mut self, index: usize) -> Option<ExitStatus> {
        self.children.get_mut(index)?.try_wait().ok().flatten()
    }

    fn pid(&self, index: usize) -> Option<u32> {
        self.children.get(index).map(Child::id)
    }

    fn shutdown(&mut self) -> usize {
        if let Some(orphans) = self.stopped {
            return orphans;
        }
        let orphans = self.terminate_all();
        self.stopped = Some(orphans);
        // Release process/job handles too: a Windows child or an OS watcher
        // can still be unwinding after the last process stopped accepting work.
        self.children.clear();
        #[cfg(target_os = "windows")]
        self.jobs.clear();
        orphans
    }

    fn finish(&mut self, attempt: &mut VerifyAttempt) {
        self.finished = true;
        let orphans = self.shutdown();
        let cleanup = if orphans != 0 {
            Err(io::Error::other("process teardown was not verified"))
        } else if self.keep {
            eprintln!("[probe] kept workdir: {}", self.root.display());
            attempt
                .os_checks
                .insert(WORKSPACE_CLEANUP.into(), "retained".into());
            return;
        } else {
            remove_owned_workspace(&self.root)
        };
        match cleanup {
            Ok(()) => {
                attempt
                    .os_checks
                    .insert(WORKSPACE_CLEANUP.into(), "pass".into());
            }
            Err(error) => {
                let message = format!("cannot remove the probe workspace: {error}");
                attempt
                    .os_checks
                    .insert(WORKSPACE_CLEANUP.into(), "fail".into());
                attempt.warnings.push(message.clone());
                if attempt.passed {
                    attempt.passed = false;
                    attempt.exit_code = 24;
                    attempt.failing_phase = Some(3);
                    attempt.failure = Some(Failure::ProbeInconclusive { reason: message });
                }
            }
        }
    }

    #[cfg(not(target_os = "windows"))]
    fn terminate_all(&mut self) -> usize {
        let mut orphans = 0;
        for child in &mut self.children {
            let pid = child.id();
            let mut descendants = collect_descendants(pid);
            let exited = child.try_wait().ok().flatten().is_some();
            if !exited {
                terminate_group(pid, false);
                for &descendant in &descendants {
                    signal_pid(descendant, 15);
                }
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
                    for &descendant in &descendants {
                        signal_pid(descendant, 9);
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
            if process_group_alive(pid) {
                terminate_group(pid, true);
            }
            for &descendant in &descendants {
                if pid_alive(descendant) {
                    signal_pid(descendant, 9);
                }
            }
            let deadline = Instant::now() + Duration::from_millis(1200);
            while Instant::now() < deadline {
                let group_alive = process_group_alive(pid);
                let alive: Vec<u32> = descendants
                    .iter()
                    .copied()
                    .filter(|&descendant| pid_alive(descendant))
                    .collect();
                if !group_alive && alive.is_empty() {
                    break;
                }
                if group_alive {
                    terminate_group(pid, true);
                }
                for descendant in alive {
                    signal_pid(descendant, 9);
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            let current = collect_descendants(pid);
            for &descendant in &current {
                if !descendants.contains(&descendant) {
                    if pid_alive(descendant) {
                        signal_pid(descendant, 9);
                    }
                    descendants.push(descendant);
                }
            }
            descendants.sort_unstable();
            descendants.dedup();
            let group_alive = process_group_alive(pid);
            let descendants_alive = descendants
                .iter()
                .filter(|&&descendant| pid_alive(descendant))
                .count();
            if group_alive || descendants_alive > 0 {
                orphans += 1;
            }
        }
        orphans
    }

    #[cfg(target_os = "windows")]
    fn terminate_all(&mut self) -> usize {
        let mut orphans = 0;
        let Session {
            children,
            jobs,
            job_ok,
            ..
        } = self;
        for (index, child) in children.iter_mut().enumerate() {
            let pid = child.id();
            let job = jobs.get(index).and_then(|job| job.as_ref());
            let contained = job_ok.get(index).copied().unwrap_or(false) && job.is_some();
            let mut exited = child.try_wait().ok().flatten().is_some();
            if let Some(job) = job {
                job.terminate();
            }
            if !contained {
                terminate_group(pid, true);
            }
            if !exited {
                let deadline = Instant::now() + Duration::from_millis(1500);
                while Instant::now() < deadline {
                    if child.try_wait().ok().flatten().is_some() {
                        exited = true;
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(25));
                }
                if !exited {
                    terminate_group(pid, true);
                    let _ = child.kill();
                    let _ = child.wait();
                }
            }
            if let Some(job) = job.filter(|_| contained) {
                let deadline = Instant::now() + Duration::from_millis(1500);
                let mut remaining = job.pids();
                while Instant::now() < deadline && !remaining.is_empty() {
                    job.terminate();
                    for remaining_pid in &remaining {
                        terminate_group(*remaining_pid, true);
                    }
                    std::thread::sleep(Duration::from_millis(25));
                    remaining = job.pids();
                }
                if !remaining.is_empty() {
                    orphans += 1;
                }
            }
        }
        orphans
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Normal outcomes have an explicit, reported teardown. Drop is only
        // a last resort for unwinding, and never removes a live workspace.
        if !self.finished && self.shutdown() == 0 && !self.keep {
            let _ = remove_owned_workspace(&self.root);
        }
    }
}

fn remove_owned_workspace(root: &Path) -> io::Result<()> {
    let deadline = Instant::now() + Duration::from_millis(1250);
    loop {
        match fs::symlink_metadata(root) {
            Ok(info) if !info.is_dir() => {
                return Err(io::Error::other("expected the owned probe directory"));
            }
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
        }
        // Rust's recursive removal does not follow links inside the tree.
        let removed = fs::remove_dir_all(root);
        match fs::symlink_metadata(root) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
            Ok(_) => {}
        }
        let error = removed
            .err()
            .unwrap_or_else(|| io::Error::other("probe directory still present"));
        // Win32 access/sharing/lock and not-empty errors can persist until
        // OS handles finish closing. Never change file attributes or ACLs.
        let transient = cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32 | 33 | 145));
        if !transient || Instant::now() >= deadline {
            return Err(error);
        }
        std::thread::sleep(Duration::from_millis(25));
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
fn signal_pid(pid: u32, signal: i32) {
    unsafe {
        kill(pid as i32, signal);
    }
}

#[cfg(unix)]
fn process_group_alive(pid: u32) -> bool {
    unsafe { kill(-(pid as i32), 0) == 0 }
}

#[cfg(target_os = "linux")]
fn collect_descendants(root: u32) -> Vec<u32> {
    let mut children: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    if let Ok(entries) = fs::read_dir("/proc") {
        for entry in entries.flatten() {
            let Ok(pid) = entry.file_name().to_string_lossy().parse::<u32>() else {
                continue;
            };
            let Ok(stat) = fs::read_to_string(entry.path().join("stat")) else {
                continue;
            };
            let Some((_, rest)) = stat.rsplit_once(") ") else {
                continue;
            };
            let mut fields = rest.split_whitespace();
            let Some(_state) = fields.next() else {
                continue;
            };
            let Some(ppid) = fields.next().and_then(|value| value.parse::<u32>().ok()) else {
                continue;
            };
            children.entry(ppid).or_default().push(pid);
        }
    }
    descendants_from(root, &children)
}

#[cfg(target_os = "macos")]
fn collect_descendants(root: u32) -> Vec<u32> {
    let mut children: BTreeMap<u32, Vec<u32>> = BTreeMap::new();
    if let Ok(output) = Command::new("ps")
        .args(["-axww", "-o", "pid=,ppid="])
        .output()
    {
        for line in String::from_utf8_lossy(&output.stdout).lines() {
            let mut fields = line.split_whitespace();
            let Some(pid) = fields.next().and_then(|value| value.parse::<u32>().ok()) else {
                continue;
            };
            let Some(ppid) = fields.next().and_then(|value| value.parse::<u32>().ok()) else {
                continue;
            };
            children.entry(ppid).or_default().push(pid);
        }
    }
    descendants_from(root, &children)
}

#[cfg(unix)]
fn descendants_from(root: u32, children: &BTreeMap<u32, Vec<u32>>) -> Vec<u32> {
    let mut seen = std::collections::BTreeSet::new();
    seen.insert(root);
    let mut out = Vec::new();
    let mut stack = vec![root];
    while let Some(pid) = stack.pop() {
        if let Some(kids) = children.get(&pid) {
            for &kid in kids {
                if seen.insert(kid) {
                    out.push(kid);
                    stack.push(kid);
                }
            }
        }
    }
    out
}

#[cfg(target_os = "linux")]
fn pid_alive(pid: u32) -> bool {
    let Ok(stat) = fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let Some((_, rest)) = stat.rsplit_once(") ") else {
        return false;
    };
    let state = rest
        .split_whitespace()
        .next()
        .and_then(|s| s.chars().next());
    !matches!(state, Some('Z' | 'X' | 'x'))
}

#[cfg(target_os = "macos")]
fn pid_alive(pid: u32) -> bool {
    unsafe { kill(pid as i32, 0) == 0 }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
fn pid_alive(_pid: u32) -> bool {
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

// Keep command setup independently testable without changing platform launch
// containment, child ownership, or the observed file gates.
fn configure_probe_environment(
    cmd: &mut Command,
    workspace: &Path,
    strategy: &CandidateStrategy,
    profile_dir: &Path,
    decoy_home: &Path,
) -> Result<(), Failure> {
    // Probe the same profile-owned directory layout that the generated recipe
    // will use on a real launch. Empty directories don't count as evidence
    // of app writes, and literal external paths are never provisioned.
    crate::profile_template::prepare_private_recipe_dirs(workspace, profile_dir, &strategy.env)?;
    cmd.env("HOME", decoy_home);
    cmd.env("USERPROFILE", decoy_home);
    cmd.env("APPDATA", decoy_home.join("AppData").join("Roaming"));
    cmd.env("LOCALAPPDATA", decoy_home.join("AppData").join("Local"));
    cmd.env("XDG_CONFIG_HOME", decoy_home.join(".config"));
    cmd.env("XDG_DATA_HOME", decoy_home.join(".local").join("share"));
    cmd.env("XDG_CACHE_HOME", decoy_home.join(".cache"));
    cmd.env("XDG_STATE_HOME", decoy_home.join(".local").join("state"));
    cmd.env("TMPDIR", decoy_home.join("tmp"));
    cmd.env("TEMP", decoy_home.join("tmp"));
    cmd.env("TMP", decoy_home.join("tmp"));
    #[cfg(target_os = "macos")]
    cmd.env("CFFIXED_USER_HOME", decoy_home);
    cmd.env("SEPARATELY_PROBE", "1");
    for (key, value) in &strategy.env {
        cmd.env(key, fill_profile(value, profile_dir));
    }
    Ok(())
}

fn probe_args(strategy: &CandidateStrategy, profile_dir: &Path) -> Result<Vec<String>, Failure> {
    strategy
        .args
        .iter()
        .map(|arg| crate::profile_template::expand_arg(arg, profile_dir))
        .collect()
}

fn fill_profile(text: &str, profile_dir: &Path) -> String {
    crate::profile_template::expand(text, profile_dir)
}

#[cfg(target_os = "linux")]
fn effective_home(strategy: &CandidateStrategy, profile_dir: &Path, decoy_home: &Path) -> PathBuf {
    match strategy.env.get("HOME") {
        Some(value) => PathBuf::from(fill_profile(value, profile_dir)),
        None => decoy_home.to_path_buf(),
    }
}

#[cfg(target_os = "linux")]
fn uses_own_sandbox(binary: &Path) -> bool {
    let markers = [
        "chrome-sandbox",
        "chrome_100_percent.pak",
        "resources/app.asar",
        "resources/app/product.json",
        "omni.ja",
        "libxul.so",
    ];
    let mut dir = binary.parent();
    for _ in 0..4 {
        let Some(current) = dir else {
            break;
        };
        if markers.iter().any(|marker| current.join(marker).exists()) {
            return true;
        }
        dir = current.parent();
    }
    false
}

/// On Linux, run non-Chromium apps under bubblewrap with the host home overlaid
/// by the strategy-effective home. Apps that resolve their home through
/// `/etc/passwd` (for example LibreOffice's `osl_getHomeDir`) then still write
/// inside the decoy/profile tree instead of mutating the real `$HOME`.
/// Chromium/Electron and Gecko apps run directly so their own namespace
/// sandboxes are not nested inside bubblewrap's user namespace.
#[cfg(target_os = "linux")]
fn linux_spawn_command(
    binary: &Path,
    strategy: &CandidateStrategy,
    profile_dir: &Path,
    decoy_home: &Path,
) -> Result<Command, Failure> {
    if uses_own_sandbox(binary) {
        let mut cmd = Command::new(binary);
        cmd.args(probe_args(strategy, profile_dir)?);
        return Ok(cmd);
    }
    let bwrap = crate::platform::find_executable_on_path("bwrap").ok_or_else(|| {
        Failure::ProbeInconclusive {
            reason: "bubblewrap is required for Linux probe execution; the target was not started"
                .into(),
        }
    })?;
    let host_home = std::env::var_os("HOME").map(PathBuf::from)
        .filter(|path| path.is_absolute() && path.parent().is_some() && path.is_dir())
        .ok_or_else(|| Failure::ProbeInconclusive {
            reason: "the Linux probe needs an existing absolute home directory to mask; the target was not started".into(),
        })?;
    linux_probe_in_bwrap(
        &bwrap,
        &host_home,
        binary,
        strategy,
        profile_dir,
        decoy_home,
        &probe_args(strategy, profile_dir)?,
    )
    .ok_or_else(|| Failure::ProbeInconclusive {
        reason: "could not set up the Linux probe home overlay; the target was not started".into(),
    })
}

#[cfg(target_os = "linux")]
fn linux_probe_in_bwrap(
    bwrap: &Path,
    host_home: &Path,
    binary: &Path,
    strategy: &CandidateStrategy,
    profile_dir: &Path,
    decoy_home: &Path,
    args: &[String],
) -> Option<Command> {
    let effective = effective_home(strategy, profile_dir, decoy_home);
    if effective == host_home || fs::create_dir_all(&effective).is_err() {
        return None;
    }
    let mut cmd = super::os_linux::probe_bwrap(bwrap);
    for dir in ["/tmp", "/run"] {
        if Path::new(dir).is_dir() {
            cmd.args(["--bind", dir, dir]);
        }
    }
    cmd.arg("--bind").arg(&effective).arg(host_home);
    if let Ok(canonical_binary) = fs::canonicalize(binary) {
        if let Ok(relative) = canonical_binary.strip_prefix(host_home) {
            if let Some(first) = relative.components().next() {
                let expose = host_home.join(first.as_os_str());
                if expose.exists() && expose != host_home {
                    let mountpoint = effective.join(first.as_os_str());
                    if fs::create_dir_all(&mountpoint).is_ok() {
                        cmd.arg("--ro-bind").arg(&expose).arg(&expose);
                    }
                }
            }
        }
    }
    if crate::profile_template::has_profile_workdir(&strategy.args) {
        cmd.arg("--chdir").arg(profile_dir);
    }
    cmd.args(["--die-with-parent", "--"]);
    cmd.arg(binary);
    cmd.args(args);
    Some(cmd)
}

#[cfg(all(test, target_os = "linux"))]
mod linux_probe_tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn probe_with_native_workdir_starts_inside_the_profile_in_real_bwrap() {
        let Some(bwrap) = crate::platform::find_executable_on_path("bwrap") else {
            assert!(
                std::env::var_os("CI").is_none(),
                "hosted Linux must provide bwrap"
            );
            return;
        };
        let preflight = super::super::os_linux::probe_bwrap(&bwrap)
            .args(["--", "/bin/true"])
            .output()
            .unwrap();
        if !preflight.status.success() {
            assert!(
                std::env::var_os("CI").is_none(),
                "hosted bwrap: {preflight:?}"
            );
            return;
        }
        let lab = make_workdir().unwrap();
        let host = lab.join("host-home");
        let profile = lab.join("private-workdir");
        let decoy = lab.join("decoy-home");
        for path in [&host, &profile, &decoy] {
            fs::create_dir_all(path).unwrap();
        }
        let strategy = CandidateStrategy {
            tier: 2,
            name: "telegram_workdir_fixture".into(),
            args: vec![
                "-ec".into(),
                r#"test "$1" = -workdir; test "$PWD" = "$2"; printf verified > local-receipt"#
                    .into(),
                "fixture".into(),
                "-workdir".into(),
                "{profile_dir}".into(),
            ],
            env: BTreeMap::new(),
            window_stamp: false,
            caveats: vec![],
        };
        let args = probe_args(&strategy, &profile).unwrap();
        let result = linux_probe_in_bwrap(
            &bwrap,
            &host,
            Path::new("/bin/sh"),
            &strategy,
            &profile,
            &decoy,
            &args,
        )
        .expect("assemble real bwrap command")
        .output()
        .unwrap();
        assert!(result.status.success(), "{result:?}");
        assert_eq!(
            fs::read(profile.join("local-receipt")).unwrap(),
            b"verified"
        );
        assert!(!host.join("local-receipt").exists());
        assert!(!decoy.join("local-receipt").exists());
        fs::remove_dir_all(lab).unwrap();
    }

    #[test]
    fn probe_private_devices_keep_null_usable_and_hide_host_home() {
        let Some(bwrap) = crate::platform::find_executable_on_path("bwrap") else {
            assert!(
                std::env::var_os("CI").is_none(),
                "hosted Linux must provide bubblewrap"
            );
            return;
        };
        let available = Command::new(&bwrap)
            .args([
                "--ro-bind",
                "/",
                "/",
                "--dev",
                "/dev",
                "--proc",
                "/proc",
                "--",
                "/bin/true",
            ])
            .output()
            .unwrap();
        if !available.status.success() {
            assert!(
                std::env::var_os("CI").is_none(),
                "hosted bubblewrap preflight: {:?}",
                available
            );
            eprintln!("local bubblewrap not available: {:?}", available);
            return;
        }
        struct Cleanup(PathBuf);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let _ = fs::remove_dir_all(&self.0);
            }
        }
        let lab = Cleanup(make_workdir().unwrap());
        let host = lab.0.join("original-home");
        let profile = lab.0.join("profile");
        let decoy = lab.0.join("decoy");
        fs::create_dir_all(&host).unwrap();
        fs::create_dir_all(&profile).unwrap();
        let sentinel = host.join("host-only");
        fs::write(&sentinel, "do not expose").unwrap();
        let strategy = CandidateStrategy {
            tier: 1,
            name: "private-dev".into(),
            args: vec![
                "-ec".into(),
                r#"test -c /dev/null; exec 9<>/dev/null; test ! -e "$1"; test -r /proc/self/status; printf ready > "$2/guest-marker"; stat -c '%d:%i' /dev"#.into(),
                "probe-test".into(),
                sentinel.to_string_lossy().into_owned(),
                "{profile_dir}".into(),
            ],
            env: BTreeMap::new(),
            window_stamp: false,
            caveats: vec![],
        };
        let result = linux_probe_in_bwrap(
            &bwrap,
            &host,
            Path::new("/bin/sh"),
            &strategy,
            &profile,
            &decoy,
            &probe_args(&strategy, &profile).unwrap(),
        )
        .expect("build the real probe sandbox command")
        .output()
        .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let real_dev = fs::metadata("/dev").unwrap();
        let outside = format!("{}:{}", real_dev.dev(), real_dev.ino());
        assert_ne!(
            String::from_utf8(result.stdout).unwrap().trim(),
            outside,
            "must not bind the host /dev"
        );
        assert_eq!(fs::read(profile.join("guest-marker")).unwrap(), b"ready");
        assert_eq!(fs::read(sentinel).unwrap(), b"do not expose");
    }
}

fn make_workdir() -> Result<PathBuf, Failure> {
    let seq = PROBE_WORKDIR_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    #[cfg(unix)]
    let base = PathBuf::from("/tmp");
    #[cfg(not(unix))]
    let base = std::env::temp_dir();
    let mut state = (nanos as u64) ^ ((std::process::id() as u64) << 32) ^ seq;
    if state == 0 {
        state = 1;
    }
    for _ in 0..32 {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        let root = base.join(format!("sv-probe-{}-{state:016x}", std::process::id()));
        // Creation is exclusive: never adopt an existing directory (or its
        // contents) merely because it happens to have our generated name.
        #[cfg(unix)]
        let created = {
            use std::os::unix::fs::DirBuilderExt;
            fs::DirBuilder::new().mode(0o700).create(&root)
        };
        #[cfg(not(unix))]
        let created = fs::create_dir(&root);
        match created {
            Ok(()) => return Ok(root),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(Failure::ProbeInconclusive {
                    reason: format!("cannot create probe workdir: {e}"),
                });
            }
        }
    }
    Err(Failure::ProbeInconclusive {
        reason: "cannot create an exclusive probe workdir".into(),
    })
}

fn prepare_workspace(
    decoy: &Path,
    profile_a: &Path,
    profile_b: &Path,
) -> std::io::Result<Snapshot> {
    fs::create_dir_all(decoy)?;
    fs::create_dir_all(profile_a)?;
    fs::create_dir_all(profile_b)?;
    for dir in [
        decoy.join(".ssh"),
        decoy.join(".config"),
        decoy.join(".local").join("share"),
        decoy.join(".local").join("state"),
        decoy.join(".cache"),
        decoy.join("tmp"),
        decoy.join("AppData").join("Roaming"),
        decoy.join("AppData").join("Local"),
    ] {
        fs::create_dir_all(dir)?;
    }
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
    let normalized = rel.replace('\\', "/");
    normalized == ".vscode/argv.json"
        || normalized.starts_with(".copilot/")
        || normalized.starts_with(".vscode-shared/sharedStorage/")
}

fn diff_snapshots(before: &Snapshot, after: &Snapshot, tolerate_vscode: bool) -> Vec<LeakEntry> {
    let mut leaks = vec![];
    for (rel, (size, mtime)) in after {
        if tolerate_vscode && tolerated_decoy_path(rel) {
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
        os_checks: BTreeMap::new(),
        warnings: Vec::new(),
        window_stamp: false,
        failing_phase: Some(1),
    };
    if let Err(f) = super::probe_preflight() {
        state.failing_phase = None;
        let code = f.code();
        return state.fail(f, vec![], "failed", code);
    }
    let root = match make_workdir() {
        Ok(root) => root,
        Err(f) => return state.fail(f, vec![], "failed", 24),
    };
    let mut session = Session {
        root,
        keep: keep_workdir,
        finished: false,
        stopped: None,
        children: vec![],
        #[cfg(target_os = "windows")]
        jobs: vec![],
        #[cfg(target_os = "windows")]
        job_ok: vec![],
    };
    let mut attempt = verify_in_session(binary, &mut session, timeout_secs, state, progress);
    session.finish(&mut attempt);
    attempt.duration_ms = start.elapsed().as_millis() as u64;
    attempt
}

fn verify_in_session(
    binary: &Path,
    session: &mut Session,
    timeout_secs: u64,
    mut state: AttemptState<'_>,
    progress: &mut dyn FnMut(&str),
) -> VerifyAttempt {
    let root = session.root.clone();
    let tolerate_vscode = super::fingerprint::probe_path(binary)
        .is_ok_and(|fingerprint| fingerprint.framework == Framework::VscodeFork);
    let timeout_secs = timeout_secs.max(1);
    let timeout = Duration::from_secs(timeout_secs);
    let strategy = state.strategy;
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
    #[cfg(target_os = "windows")]
    let registry_before = super::os_windows::registry_subkeys();
    #[cfg(target_os = "linux")]
    let mut linux_sentinel_leak: Option<LeakEntry> = {
        let sentinel = super::os_linux::bwrap_sentinel(&decoy);
        state
            .os_checks
            .insert("linux_bwrap_sentinel".into(), sentinel.status);
        if let Some(warning) = sentinel.warning {
            state.warnings.push(warning);
        }
        if sentinel.readable {
            let size = fs::metadata(decoy.join(".ssh").join("probe_sentinel"))
                .map(|metadata| metadata.len())
                .unwrap_or(0);
            Some(LeakEntry {
                rel_path: ".ssh/probe_sentinel".into(),
                size,
            })
        } else {
            None
        }
    };
    #[cfg(target_os = "linux")]
    if let Some(warning) = super::os_linux::keyring_warning_from_env() {
        state.warnings.push(warning);
    }
    #[cfg(target_os = "macos")]
    let mac_probe = super::os_macos::begin(binary);
    #[cfg(target_os = "macos")]
    state.warnings.extend(mac_probe.warnings.iter().cloned());
    #[cfg(target_os = "windows")]
    let mut window_probe: Option<bool> = None;
    #[cfg(target_os = "windows")]
    let mut window_poll_at: Option<Instant> = None;
    if let Err(f) = session.spawn(binary, strategy, &profile_a, &decoy, "probe-a") {
        return state.fail(f, vec![], "failed", 24);
    }
    let pid_a = session.pid(0).unwrap_or(0);
    state.probe_a_pid = Some(pid_a);
    #[cfg(target_os = "windows")]
    {
        let contained = session.job_ok(0);
        state.os_checks.insert(
            "windows_job_containment".into(),
            if contained { "pass" } else { "fail" }.into(),
        );
        if !contained {
            state
                .warnings
                .push("job_object_escape: probe-a is not contained in its Job Object".into());
        }
    }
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
        if !diff_snapshots(&baseline, &after, tolerate_vscode).is_empty() {
            bootstrapped = true;
            break;
        }
        if bootstrap_start.elapsed() >= timeout {
            break;
        }
        #[cfg(target_os = "windows")]
        if window_probe.is_none()
            && window_poll_at
                .map(|time| time.elapsed() >= Duration::from_millis(100))
                .unwrap_or(true)
        {
            window_poll_at = Some(Instant::now());
            let mut pids = session.job_pids(0);
            if pids.is_empty() {
                pids.push(pid_a);
            }
            if let Some(stampable) = super::os_windows::find_stampable_window(&pids) {
                window_probe = Some(stampable);
                state.window_stamp = stampable;
            }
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
    state.failing_phase = Some(2);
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
        #[cfg(target_os = "windows")]
        if window_probe.is_none()
            && window_poll_at
                .map(|time| time.elapsed() >= Duration::from_millis(100))
                .unwrap_or(true)
        {
            window_poll_at = Some(Instant::now());
            let mut pids = session.job_pids(0);
            pids.extend(session.job_pids(1));
            if pids.is_empty() {
                pids.push(pid_a);
                pids.push(pid_b);
            }
            if let Some(stampable) = super::os_windows::find_stampable_window(&pids) {
                window_probe = Some(stampable);
                state.window_stamp = stampable;
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    if let Some((code, ms)) = collapse {
        let detail = format!(
            "probe-b exited early (code={code} after {ms}ms) while probe-a remained alive — single-instance lock collapsed"
        );
        let _ = session.shutdown();
        let f = Failure::ProbeSingleInstanceCollapse { detail };
        return state.fail(f, vec![], "failed", 23);
    }
    if let Some(code) = a_died {
        let _ = session.shutdown();
        let tail = tail_lines(&root.join("probe-a.stderr"), 20);
        let reason = if tail.trim().is_empty() {
            format!("probe-a exited early (code={code}) during the dual-instance check")
        } else {
            format!(
                "probe-a exited early (code={code}) during the dual-instance check; last stderr: {}",
                tail.replace('\n', " | ")
            )
        };
        let f = Failure::ProbeInconclusive { reason };
        return state.fail(f, vec![], "failed", 24);
    }
    if let Some(code) = b_died {
        let _ = session.shutdown();
        let tail = tail_lines(&root.join("probe-b.stderr"), 20);
        let reason = if tail.trim().is_empty() {
            format!("probe-b exited early (code={code}) during the dual-instance check")
        } else {
            format!(
                "probe-b exited early (code={code}) during the dual-instance check; last stderr: {}",
                tail.replace('\n', " | ")
            )
        };
        let f = Failure::ProbeInconclusive { reason };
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
    #[cfg(target_os = "windows")]
    {
        let status = match window_probe {
            Some(true) => "pass",
            Some(false) => "fail",
            None => "skipped",
        };
        state
            .os_checks
            .insert("windows_hwnd_aumid".into(), status.into());
        if let Some(true) = window_probe {
            state.window_stamp = true;
        }
        if let Some(false) = window_probe {
            state.warnings.push(
                "hwnd_aumid_stamp_failed: SHGetPropertyStoreForWindow could not stamp the probe window"
                    .into(),
            );
        }
    }
    state.failing_phase = Some(3);
    let orphans = session.shutdown();
    progress(&format!(
        "[probe] phase 3/4: teardown ({orphans} orphan processes)"
    ));
    if orphans > 0 {
        let f = Failure::ProbeInconclusive {
            reason: format!("teardown left {orphans} orphan process(es)"),
        };
        return state.fail(f, vec![], "failed", 24);
    }
    #[cfg(target_os = "windows")]
    {
        let after_keys = super::os_windows::registry_subkeys();
        let new_keys: Vec<String> = after_keys.difference(&registry_before).cloned().collect();
        state.os_checks.insert(
            "windows_registry_diff".into(),
            if new_keys.is_empty() { "pass" } else { "warn" }.into(),
        );
        for key in new_keys {
            state.warnings.push(format!(
                "registry_state_warning: HKCU\\Software\\{key} appeared during probe-a"
            ));
        }
    }
    state.failing_phase = Some(4);
    let after = snapshot_tree(&decoy);
    let mut leaks = diff_snapshots(&baseline, &after, tolerate_vscode);
    #[cfg(target_os = "linux")]
    if let Some(entry) = linux_sentinel_leak.take() {
        let present = leaks.iter().any(|leak| leak.rel_path == entry.rel_path);
        if !present {
            leaks.push(entry);
        }
    }
    #[cfg(target_os = "macos")]
    {
        let outcome = mac_probe.finish();
        state
            .os_checks
            .insert("macos_cfprefsd_check".into(), outcome.status);
        if let Some((rel_path, size)) = outcome.leak {
            leaks.push(LeakEntry { rel_path, size });
        }
    }
    leaks.sort();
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

#[cfg(test)]
mod workspace_cleanup_tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn cleanup_refuses_a_replaced_workspace_root_without_following_it() {
        let root = make_workdir().unwrap();
        let unrelated = make_workdir().unwrap();
        let marker = unrelated.join("preserve");
        fs::write(&marker, b"unrelated bytes").unwrap();
        fs::remove_dir(&root).unwrap();
        std::os::unix::fs::symlink(&unrelated, &root).unwrap();
        assert!(remove_owned_workspace(&root).is_err());
        assert_eq!(fs::read(&marker).unwrap(), b"unrelated bytes");
        fs::remove_file(root).unwrap();
        fs::remove_dir_all(unrelated).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn cleanup_does_not_claim_success_while_a_native_lock_remains() {
        use std::os::windows::fs::OpenOptionsExt;

        let root = make_workdir().unwrap();
        let item = root.join("browser-state");
        fs::write(&item, b"test-owned payload").unwrap();
        let locked = fs::File::options()
            .read(true)
            .share_mode(0)
            .open(&item)
            .unwrap();
        let started = Instant::now();
        let rejected = remove_owned_workspace(&root);
        assert!(started.elapsed() >= Duration::from_millis(1250));
        assert!(rejected.is_err(), "{rejected:?}");
        assert!(root.is_dir());
        drop(locked);
        assert_eq!(fs::read(item).unwrap(), b"test-owned payload");
        remove_owned_workspace(&root).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn cleanup_waits_for_a_temporary_native_sharing_violation() {
        use std::os::windows::fs::OpenOptionsExt;

        let root = make_workdir().unwrap();
        let locked = fs::File::options()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .open(root.join("browser-state"))
            .unwrap();
        let first = fs::remove_dir_all(&root).unwrap_err();
        assert!(
            matches!(first.raw_os_error(), Some(5 | 32 | 33 | 145)),
            "{first}"
        );
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(100));
            drop(locked);
        });
        let removed = remove_owned_workspace(&root);
        release.join().unwrap();
        assert!(removed.is_ok(), "{removed:?}");
        assert!(
            fs::symlink_metadata(&root).is_err_and(|error| error.kind() == io::ErrorKind::NotFound)
        );
    }
}

#[cfg(all(test, target_os = "linux"))]
mod probe_temp_environment_tests {
    use super::*;

    #[test]
    fn probe_stages_private_temp_before_a_real_child_needs_it() {
        let root = make_workdir().unwrap();
        let result = std::panic::catch_unwind(|| {
            let decoy = root.join("decoy");
            let first = root.join("profile-a");
            let second = root.join("profile-b");
            let baseline = prepare_workspace(&decoy, &first, &second).unwrap();
            let strategy = CandidateStrategy {
                tier: 2,
                name: "test_private_profile_temp".into(),
                args: vec![],
                env: ["TMPDIR", "TEMP", "TMP"]
                    .into_iter()
                    .map(|key| (key.into(), "{profile_dir}/private tmp/session".into()))
                    .collect(),
                window_stamp: false,
                caveats: vec![],
            };
            for profile in [&first, &second] {
                let mut child = Command::new("mktemp");
                configure_probe_environment(&mut child, &root, &strategy, profile, &decoy).unwrap();
                assert_eq!(count_files(profile), 0, "setup is not app-written evidence");
                let output = child.output().unwrap();
                assert!(
                    output.status.success(),
                    "{}",
                    String::from_utf8_lossy(&output.stderr)
                );
                let marker = PathBuf::from(String::from_utf8(output.stdout).unwrap().trim());
                assert_eq!(
                    marker.parent(),
                    Some(profile.join("private tmp/session").as_path())
                );
                assert_eq!(
                    count_files(profile),
                    1,
                    "the real process wrote the only file"
                );
            }
            assert!(diff_snapshots(&baseline, &snapshot_tree(&decoy), false).is_empty());
        });
        fs::remove_dir_all(root).unwrap();
        if let Err(error) = result {
            std::panic::resume_unwind(error);
        }
    }
}
