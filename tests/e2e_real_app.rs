use std::collections::BTreeSet;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const ALPHA: &str = "alpha";
const BETA: &str = "beta";
const SHAREABLE_SETTINGS: &str = "User/settings.json";
const SESSION_MARKER: &str = "User/globalStorage/separately-e2e-state.txt";
static E2E_SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
static TEMP_TREE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Write after each completed stage so a hosted failure leaves exact partial proof.
#[derive(Default)]
struct DesktopReceipt {
    completed: Vec<&'static str>,
    window_evidence: [Option<&'static str>; 2],
}

impl DesktopReceipt {
    fn record(&mut self, stage: &'static str) {
        self.completed.push(stage);
        let Some(path) = std::env::var_os("SEPARATELY_E2E_RECEIPT") else {
            return;
        };
        let version = std::env::var("SEPARATELY_E2E_VSCODE_VERSION").unwrap_or_default();
        assert!(
            !version.is_empty() && version.chars().all(|c| c.is_ascii_digit() || c == '.'),
            "receipt requires an exact numeric VS Code version"
        );
        let evidence = |index: usize| {
            self.window_evidence[index]
                .map(|value| format!("{value:?}"))
                .unwrap_or_else(|| "null".into())
        };
        fs::write(
            path,
            format!(
                concat!(
                    "{{\"schema\":1,\"lane\":\"real-app-hosted\",\"app\":\"vscode\",",
                    "\"version\":{:?},\"os\":{:?},\"physical_verified\":false,",
                    "\"completed\":{:?},\"initial_window_evidence\":{},\"reopen_window_evidence\":{}}}\n"
                ),
                version,
                std::env::consts::OS,
                self.completed,
                evidence(0),
                evidence(1),
            ),
        )
        .expect("write staged hosted receipt");
    }
}

struct TempTree(PathBuf);

impl TempTree {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        // VS Code puts its single-instance IPC socket in the profile data dir
        // (<user-data-dir>/1.15-main.sock). macOS caps a Unix socket path at
        // 104 bytes, and $TMPDIR on hosted runners already spends ~49, so use
        // a short root there. Linux keeps /var/tmp (/tmp was read-only before).
        #[cfg(target_os = "linux")]
        let root = PathBuf::from("/var/tmp");
        #[cfg(target_os = "macos")]
        let root = PathBuf::from("/tmp");
        #[cfg(not(any(target_os = "linux", target_os = "macos")))]
        let root = std::env::temp_dir();
        let seq = TEMP_TREE_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = root.join(format!(
            "sv-e2e-{}-{}-{}",
            std::process::id(),
            seq,
            nonce % 1_000_000
        ));
        fs::create_dir_all(&path).expect("create E2E directory");
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempTree {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct RunningApp {
    child: Child,
    profile: String,
    log: PathBuf,
    prior_log_sessions: BTreeSet<PathBuf>,
}

#[derive(Clone, Copy)]
struct LaunchOptions {
    sandbox: bool,
    stamp_windows: bool,
    via_generated_wrapper: bool,
}

impl RunningApp {
    fn is_alive(&mut self) -> bool {
        self.child
            .try_wait()
            .expect("check separately process")
            .is_none()
    }

    fn stop(&mut self) {
        stop_process_tree(&mut self.child);
    }
}

impl Drop for RunningApp {
    fn drop(&mut self) {
        self.stop();
    }
}

#[cfg(unix)]
extern "C" {
    fn kill(pid: i32, signal: i32) -> i32;
}

fn stop_process_tree(child: &mut Child) {
    if child.try_wait().ok().flatten().is_some() {
        return;
    }
    let pid = child.id();
    #[cfg(windows)]
    {
        let _ = Command::new("taskkill")
            .args(["/PID"])
            .arg(pid.to_string())
            .args(["/T", "/F"])
            .status();
    }
    #[cfg(unix)]
    unsafe {
        // Each separately process is placed in its own group when it is spawned.
        let _ = kill(-(pid as i32), 15);
    }
    let deadline = Instant::now() + Duration::from_secs(8);
    while Instant::now() < deadline {
        if child.try_wait().ok().flatten().is_some() {
            return;
        }
        thread::sleep(Duration::from_millis(50));
    }
    #[cfg(unix)]
    unsafe {
        let _ = kill(-(pid as i32), 9);
    }
    let _ = child.kill();
    let _ = child.wait();
}

fn configure_environment(command: &mut Command, base: &Path, xdg: &Path, apps: &Path) {
    let home = base.join("isolated-home");
    for dir in [
        home.clone(),
        base.join("appdata"),
        base.join("localappdata"),
    ] {
        fs::create_dir_all(dir).expect("create isolated app environment");
    }
    command
        .env("SEPARATELY_HOME", base)
        .env("XDG_DATA_HOME", xdg)
        .env("XDG_CONFIG_HOME", base.join("xdg-config"))
        .env("XDG_CACHE_HOME", base.join("xdg-cache"))
        .env("SEPARATELY_APPS_DIR", apps)
        .env("HOME", &home)
        .env("USERPROFILE", &home)
        .env("APPDATA", base.join("appdata"))
        .env("LOCALAPPDATA", base.join("localappdata"));
}

fn base_command(base: &Path, xdg: &Path, apps: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_separately"));
    configure_environment(&mut command, base, xdg, apps);
    command
}

fn checked(output: Output, action: &str) {
    assert_eq!(
        output.status.code(),
        Some(0),
        "{action} failed\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn expect_exit(output: Output, code: i32, action: &str) {
    assert_eq!(
        output.status.code(),
        Some(code),
        "{action} should exit {code}\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn profile_data(base: &Path, profile: &str) -> PathBuf {
    base.join("profiles/vscode").join(profile).join("data")
}

fn settings_file(base: &Path, profile: &str) -> PathBuf {
    profile_data(base, profile).join(SHAREABLE_SETTINGS)
}

fn session_marker_file(base: &Path, profile: &str) -> PathBuf {
    profile_data(base, profile).join(SESSION_MARKER)
}

fn settings(profile: &str) -> String {
    format!("{{\"window.title\":\"separately-e2e-{profile}\"}}\n")
}

fn seed_profile_state(base: &Path, profile: &str) {
    let settings_path = settings_file(base, profile);
    fs::create_dir_all(settings_path.parent().unwrap()).expect("create VS Code User dir");
    fs::write(&settings_path, settings(profile)).expect("seed independent VS Code settings");
    let marker = session_marker_file(base, profile);
    fs::create_dir_all(marker.parent().unwrap()).expect("create profile session directory");
    fs::write(&marker, format!("profile={profile}\n")).expect("seed profile session marker");
}

fn create_profiles(base: &Path, xdg: &Path, apps: &Path) {
    for (profile, badge) in [(ALPHA, "blue"), (BETA, "green")] {
        let output = base_command(base, xdg, apps)
            .args(["add", "vscode", profile, "--badge", badge])
            .output()
            .expect("run separately add");
        checked(output, &format!("add {profile}"));
    }
}

#[cfg(windows)]
fn registered_windows_id(base: &Path, profile: &str) -> String {
    let id = fs::read_to_string(
        base.join("profiles/vscode")
            .join(profile)
            .join("windows-aumid.txt"),
    )
    .unwrap();
    assert!(id.starts_with("Separately.StoreV1.vscode."), "{id}");
    id
}

fn assert_native_launcher(base: &Path, xdg: &Path, apps: &Path, profile: &str) -> PathBuf {
    let _ = (base, xdg, apps);
    #[cfg(target_os = "linux")]
    {
        let launcher = PathBuf::from(
            fs::read_to_string(
                base.join("profiles/vscode")
                    .join(profile)
                    .join("linux-menu.path"),
            )
            .expect("read registered launcher"),
        );
        assert!(
            launcher.parent() == Some(xdg.join("applications").canonicalize().unwrap().as_path())
        );
        let content = fs::read_to_string(&launcher).expect("read profile desktop entry");
        assert!(
            content.contains(&format!("StartupWMClass=separately-vscode-{profile}")),
            "missing per-profile Linux window identity in {}: {content}",
            launcher.display()
        );
        launcher
    }
    #[cfg(target_os = "macos")]
    {
        let launcher = PathBuf::from(
            fs::read_to_string(
                base.join("profiles/vscode")
                    .join(profile)
                    .join("macos-wrapper.path"),
            )
            .expect("read registered wrapper"),
        );
        assert!(launcher.parent() == Some(apps.canonicalize().unwrap().as_path()));
        let content = fs::read_to_string(launcher.join("Contents/Info.plist"))
            .expect("read profile app bundle metadata");
        assert!(
            content.contains(&format!(
                "com.smresponsibilities.separately.vscode.{profile}"
            )),
            "missing per-profile macOS bundle identity in {}: {content}",
            launcher.display()
        );
        launcher
    }
    #[cfg(windows)]
    {
        let launcher = base
            .join("profiles/vscode")
            .join(profile)
            .join(format!("vscode-{profile}.lnk"));
        assert!(launcher.is_file(), "missing {}", launcher.display());
        let key = format!(
            r"HKCU\Software\Classes\AppUserModelId\{}",
            registered_windows_id(base, profile)
        );
        let output = Command::new("reg.exe")
            .args(["query", key.as_str(), "/v", "DisplayName"])
            .output()
            .expect("query profile AppUserModelId");
        assert!(
            output.status.success(),
            "missing Windows AppUserModelId for {profile}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(
            String::from_utf8_lossy(&output.stdout).contains(&format!("VS Code ({profile})")),
            "wrong Windows display identity: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        launcher
    }
}

fn assert_native_launcher_removed(launcher: &Path, profile: &str, _windows_id: Option<&str>) {
    assert!(
        !launcher.exists(),
        "native launcher survived purge for {profile}: {}",
        launcher.display()
    );
    #[cfg(windows)]
    {
        let key = format!(
            r"HKCU\Software\Classes\AppUserModelId\{}",
            _windows_id.expect("snapshotted Windows AppID")
        );
        let output = Command::new("reg.exe")
            .args(["query", key.as_str()])
            .output()
            .expect("query removed profile AppUserModelId");
        assert!(
            !output.status.success(),
            "Windows AppUserModelId survived purge for {profile}"
        );
    }
}

fn assert_profile_state(base: &Path, profile: &str, other: &str) {
    let contents = fs::read_to_string(settings_file(base, profile)).expect("read profile settings");
    assert!(
        contents.contains(&format!("separately-e2e-{profile}")),
        "{profile} lost its settings: {contents}"
    );
    assert!(
        !contents.contains(&format!("separately-e2e-{other}")),
        "{profile} contains {other}'s settings: {contents}"
    );
    assert_eq!(
        fs::read_to_string(session_marker_file(base, profile)).unwrap(),
        format!("profile={profile}\n"),
        "{profile} lost or mixed its persistent session marker"
    );
}

fn assert_profiles_isolated(base: &Path) {
    let alpha_data = profile_data(base, ALPHA);
    let beta_data = profile_data(base, BETA);
    assert_ne!(
        fs::canonicalize(&alpha_data).unwrap(),
        fs::canonicalize(&beta_data).unwrap(),
        "profile data directories resolve to the same location"
    );
    for profile in [ALPHA, BETA] {
        let state_db = profile_data(base, profile).join("User/globalStorage/state.vscdb");
        assert!(
            state_db.is_file(),
            "missing VS Code state database: {}",
            state_db.display()
        );
    }
    assert_profile_state(base, ALPHA, BETA);
    assert_profile_state(base, BETA, ALPHA);
}

fn dir_entries(path: &Path) -> Vec<String> {
    let mut entries: Vec<String> = fs::read_dir(path)
        .map(|dir| {
            dir.flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    entries.sort();
    entries
}

fn assert_no_host_vscode_config(base: &Path) {
    let home = base.join("isolated-home");
    let app_data = [
        home.join(".config/Code"),
        home.join(".config/Code - Insiders"),
        home.join("Library/Application Support/Code"),
        home.join("Library/Caches/com.microsoft.VSCode"),
        base.join("xdg-config/Code"),
        base.join("appdata/Code"),
        base.join("localappdata/Code"),
    ];
    for path in app_data {
        if path.exists() {
            panic!(
                "VS Code wrote profile data outside the managed profile: {} (contains: {:?})",
                path.display(),
                dir_entries(&path)
            );
        }
    }
    // Upstream writes its CLI argument cache to ~/.vscode/argv.json whatever
    // --user-data-dir and --extensions-dir say (microsoft/vscode#84808). That
    // one file is tolerated; extensions or session state there are not.
    let legacy = home.join(".vscode");
    if legacy.exists() {
        assert_eq!(
            dir_entries(&legacy),
            vec!["argv.json".to_string()],
            "VS Code wrote more than its argv.json cache into {}",
            legacy.display()
        );
    }
}

fn read_lock_pid(base: &Path, profile: &str) -> u32 {
    fs::read_to_string(base.join("profiles/vscode").join(profile).join("lock"))
        .expect("read profile lock")
        .trim()
        .parse()
        .expect("parse separately launcher PID")
}

fn log_text(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|error| format!("<could not read log: {error}>"))
}

fn log_session_dirs(root: &Path) -> std::io::Result<BTreeSet<PathBuf>> {
    let mut paths = BTreeSet::new();
    let entries = match fs::read_dir(root) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(paths),
        Err(error) => return Err(error),
    };
    for entry in entries {
        let entry = entry?;
        if entry.file_type()?.is_dir() {
            paths.insert(entry.path());
        }
    }
    Ok(paths)
}

fn has_new_renderer_log(logs: &Path, prior_sessions: &BTreeSet<PathBuf>) -> std::io::Result<bool> {
    let now = log_session_dirs(logs)?;
    for session in now.difference(prior_sessions) {
        for window in log_session_dirs(session)? {
            if window
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("window"))
                // A new pathname must not attest an older renderer through a link.
                && window
                    .join("renderer.log")
                    .symlink_metadata()
                    .is_ok_and(|metadata| metadata.file_type().is_file())
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

#[test]
fn stale_sessions_cannot_prove_renderer_start_even_with_live_open_files() {
    let tmp = TempTree::new();
    let logs = tmp.path().join("logs");
    let old = logs.join("old-session/window1");
    let old_unfinished = logs.join("old-unfinished/window1");
    fs::create_dir_all(&old).unwrap();
    fs::create_dir_all(&old_unfinished).unwrap();
    let still_open = File::create(old.join("renderer.log")).unwrap();
    let prior_sessions = log_session_dirs(&logs).unwrap();
    assert!(!has_new_renderer_log(&logs, &prior_sessions).unwrap());
    fs::write(old_unfinished.join("renderer.log"), "").unwrap();
    assert!(!has_new_renderer_log(&logs, &prior_sessions).unwrap());

    let fresh = logs.join("new-session/window1");
    fs::create_dir_all(&fresh).unwrap();
    fs::write(fresh.parent().unwrap().join("main.log"), "").unwrap();
    assert!(!has_new_renderer_log(&logs, &prior_sessions).unwrap());
    fs::write(fresh.join("renderer.log"), "").unwrap();
    assert!(has_new_renderer_log(&logs, &prior_sessions).unwrap());
    assert!(old.join("renderer.log").is_file());
    drop(still_open);
}

#[cfg(unix)]
#[test]
fn a_link_to_a_previous_renderer_is_not_fresh_renderer_evidence() {
    let tmp = TempTree::new();
    let logs = tmp.path().join("logs");
    let old = logs.join("old-session/window1");
    fs::create_dir_all(&old).unwrap();
    fs::write(old.join("renderer.log"), "previous fixture").unwrap();
    let prior_sessions = log_session_dirs(&logs).unwrap();

    let new = logs.join("new-session/window1");
    fs::create_dir_all(&new).unwrap();
    let log = new.join("renderer.log");
    std::os::unix::fs::symlink(old.join("renderer.log"), &log).unwrap();
    assert!(!has_new_renderer_log(&logs, &prior_sessions).unwrap());

    fs::remove_file(&log).unwrap();
    fs::write(&log, "fresh fixture").unwrap();
    assert!(has_new_renderer_log(&logs, &prior_sessions).unwrap());
}

fn wait_for_app(app: &mut RunningApp, base: &Path) {
    let profile_root = base.join("profiles/vscode").join(&app.profile);
    let state_db = profile_data(base, &app.profile).join("User/globalStorage/state.vscdb");
    let deadline = Instant::now() + Duration::from_secs(90);
    while Instant::now() < deadline {
        if let Some(status) = app.child.try_wait().expect("check app process") {
            panic!(
                "VS Code launch for {} exited with {status}; log: {}",
                app.profile,
                log_text(&app.log)
            );
        }
        let pid = fs::read_to_string(profile_root.join("lock"))
            .ok()
            .and_then(|text| text.trim().parse::<u32>().ok());
        if pid == Some(app.child.id())
            && state_db.is_file()
            && has_new_renderer_log(
                &profile_data(base, &app.profile).join("logs"),
                &app.prior_log_sessions,
            )
            .expect("inspect renderer logs without moving previous sessions")
        {
            return;
        }
        thread::sleep(Duration::from_millis(100));
    }
    panic!(
        "timed out waiting for VS Code profile {} to initialize; log: {}",
        app.profile,
        log_text(&app.log)
    );
}

#[cfg(unix)]
fn configure_process_group(command: &mut Command) {
    use std::os::unix::process::CommandExt;
    command.process_group(0);
}

#[cfg(windows)]
fn configure_process_group(_command: &mut Command) {}

fn spawn_vscode(
    base: &Path,
    xdg: &Path,
    apps: &Path,
    binary: &Path,
    profile: &str,
    log: &Path,
    options: LaunchOptions,
) -> RunningApp {
    let prior_log_sessions = log_session_dirs(&profile_data(base, profile).join("logs"))
        .expect("record previous VS Code sessions before launching");
    let file = File::create(log).expect("create VS Code launch log");
    let mut command;
    #[cfg(target_os = "macos")]
    {
        if options.via_generated_wrapper {
            let registered = fs::read_to_string(
                base.join("profiles/vscode")
                    .join(profile)
                    .join("macos-wrapper.path"),
            )
            .expect("read exact registered macOS launch path");
            let launcher = PathBuf::from(registered).join("Contents/MacOS/launcher");
            command = Command::new(launcher);
            configure_environment(&mut command, base, xdg, apps);
        } else {
            command = base_command(base, xdg, apps);
            command
                .args(["run", "vscode", profile, "--binary-path"])
                .arg(binary)
                .arg("--no-oauth-warn");
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = options.via_generated_wrapper;
        command = base_command(base, xdg, apps);
        command
            .args(["run", "vscode", profile, "--binary-path"])
            .arg(binary)
            .arg("--no-oauth-warn");
    }
    #[cfg(target_os = "linux")]
    if options.sandbox {
        command.arg("--sandbox");
    }
    #[cfg(not(target_os = "linux"))]
    let _ = options.sandbox;
    #[cfg(target_os = "windows")]
    if options.stamp_windows {
        command.arg("--stamp-windows");
    }
    #[cfg(not(target_os = "windows"))]
    let _ = options.stamp_windows;
    command
        .stdout(Stdio::from(file.try_clone().expect("clone launch log")))
        .stderr(Stdio::from(file));
    configure_process_group(&mut command);
    RunningApp {
        child: command.spawn().expect("launch separately run vscode"),
        profile: profile.to_string(),
        log: log.to_path_buf(),
        prior_log_sessions,
    }
}

/// Switches a headless Electron needs under Xvfb: no sandbox (CI has no SUID
/// helper), no GPU process to crash, no X shared memory, and no extension host
/// or trust prompt to stall the first window.
#[cfg(target_os = "linux")]
const HEADLESS_ELECTRON_FLAGS: &str = concat!(
    "--no-sandbox --disable-gpu --disable-gpu-sandbox ",
    "--no-xshm --disable-extensions --disable-workspace-trust",
);

/// A stand-in for the installed `code` shim that adds those switches and then
/// forwards everything the launcher passes.
#[cfg(target_os = "linux")]
struct LinuxNoSandboxWrapper(PathBuf);

#[cfg(target_os = "linux")]
impl LinuxNoSandboxWrapper {
    fn create(binary: &Path) -> Self {
        use std::os::unix::fs::PermissionsExt;
        let wrapper = binary
            .parent()
            .expect("portable VS Code binary directory")
            .join(format!("separately-e2e-wrapper-{}.sh", std::process::id()));
        let quoted_binary = format!("'{}'", binary.to_string_lossy().replace('\'', "'\\''"));
        fs::write(
            &wrapper,
            format!("#!/bin/sh\nexec {quoted_binary} {HEADLESS_ELECTRON_FLAGS} \"$@\"\n"),
        )
        .expect("write Linux E2E wrapper");
        fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o755))
            .expect("make Linux E2E wrapper executable");
        Self(wrapper)
    }
}

#[cfg(target_os = "linux")]
impl Drop for LinuxNoSandboxWrapper {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(target_os = "linux")]
struct HostSentinel(PathBuf);

#[cfg(target_os = "linux")]
impl HostSentinel {
    fn create() -> Self {
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .expect("Linux CI HOME is set");
        let ssh = home.join(".ssh");
        fs::create_dir_all(&ssh).expect("create CI sentinel directory");
        let path = ssh.join(format!("separately-e2e-{}", std::process::id()));
        fs::write(&path, "host-only sentinel\n").expect("write host-only sentinel");
        Self(path)
    }
}

#[cfg(target_os = "linux")]
impl Drop for HostSentinel {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

#[cfg(target_os = "linux")]
fn xdg_dbus_proxy_pids() -> Vec<u32> {
    fs::read_dir("/proc")
        .expect("read /proc")
        .flatten()
        .filter_map(|entry| {
            let pid = entry.file_name().to_string_lossy().parse::<u32>().ok()?;
            let comm = fs::read_to_string(entry.path().join("comm")).ok()?;
            (comm.trim() == "xdg-dbus-proxy").then_some(pid)
        })
        .collect()
}

#[cfg(target_os = "linux")]
fn prove_sandbox_hides_host_sentinel(base: &Path, xdg: &Path, apps: &Path, sentinel: &Path) {
    let profile = "sandbox-check";
    let added = base_command(base, xdg, apps)
        .args(["add", "vscode", profile])
        .output()
        .expect("add sandbox probe profile");
    checked(added, "add sandbox probe profile");
    let probe = base.join("sandbox-probe.sh");
    fs::write(
        &probe,
        "#!/bin/sh\npython3 -c 'import errno, os, sys\ntry:\n os.stat(sys.argv[1])\nexcept OSError as error:\n if error.errno == errno.ENOENT:\n  print(\"ENOENT\")\n  sys.exit(0)\n sys.exit(82)\nelse:\n sys.exit(81)' \"$SEPARATELY_E2E_HOST_SENTINEL\"\n",
    )
    .expect("write sandbox probe");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&probe, fs::Permissions::from_mode(0o755))
            .expect("make sandbox probe executable");
    }
    let output = base_command(base, xdg, apps)
        .args(["run", "vscode", profile, "--sandbox", "--binary-path"])
        .arg(&probe)
        .env("SEPARATELY_E2E_HOST_SENTINEL", sentinel)
        .output()
        .expect("run Linux sandbox probe");
    let result = String::from_utf8_lossy(&output.stdout).into_owned();
    checked(output, "Linux sandbox sentinel probe");
    assert_eq!(result.trim(), "ENOENT", "host sentinel probe result");
    let removed = base_command(base, xdg, apps)
        .args(["remove", "vscode", profile, "--purge"])
        .output()
        .expect("remove sandbox probe profile");
    checked(removed, "purge sandbox probe profile");
}

#[cfg(target_os = "linux")]
fn wm_class(value: &str) -> Option<&str> {
    // xprop -notype returns the ICCCM pair (instance, class). The desktop
    // entry's StartupWMClass is a claim about the second member, not a title.
    let pair = value
        .trim()
        .strip_prefix("WM_CLASS = \"")?
        .strip_suffix('"')?;
    let (_, class) = pair.split_once("\", \"")?;
    (!class.is_empty() && !class.contains('"')).then_some(class)
}

#[cfg(target_os = "linux")]
fn x11_window_class(window: &str) -> Option<String> {
    let output = Command::new("xprop")
        .args(["-id", window, "-notype", "WM_CLASS"])
        .output()
        .expect("query X11 WM_CLASS using x11-utils");
    if !output.status.success() {
        return None;
    }
    wm_class(&String::from_utf8_lossy(&output.stdout)).map(str::to_owned)
}

#[cfg(target_os = "linux")]
#[test]
fn reads_class_not_instance_and_rejects_missing_x11_properties() {
    assert_eq!(
        wm_class(r#"WM_CLASS = "wrong-instance", "separately-vscode-beta""#),
        Some("separately-vscode-beta")
    );
    assert_eq!(wm_class("WM_CLASS: not found."), None);
    assert_eq!(wm_class(r#"WM_CLASS = "only-instance""#), None);
}

#[cfg(target_os = "linux")]
fn process_parent(stat: &str) -> Option<u32> {
    // /proc/PID/stat places the command name in parentheses, and that name
    // itself may contain whitespace and closing parentheses.
    let (_, fields) = stat.rsplit_once(')')?;
    fields.split_whitespace().nth(1)?.parse().ok()
}

#[cfg(unix)]
fn belongs_to_launcher(mut pid: u32, launcher: u32, parent: impl Fn(u32) -> Option<u32>) -> bool {
    for _ in 0..64 {
        if pid < 2 {
            return false;
        }
        if pid == launcher {
            return true;
        }
        let Some(next) = parent(pid) else {
            return false;
        };
        pid = next;
    }
    false
}

#[cfg(target_os = "linux")]
fn window_pid(properties: &str) -> Option<u32> {
    properties.lines().find_map(|line| {
        let pid: u32 = line.strip_prefix("_NET_WM_PID = ")?.trim().parse().ok()?;
        (pid > 1).then_some(pid)
    })
}

#[cfg(target_os = "linux")]
#[test]
fn rejects_an_unowned_window_even_with_the_right_profile_title() {
    assert_eq!(process_parent("42 (code ) alpha) S 31 0"), Some(31));
    assert_eq!(process_parent("42 (incomplete)"), None);
    assert_eq!(
        window_pid(
            "_NET_WM_PID = 42
"
        ),
        Some(42)
    );
    assert_eq!(window_pid("_NET_WM_PID = 0"), None);
    assert_eq!(window_pid("_NET_WM_PID: not found."), None);
    let parent = |pid| match pid {
        42 => Some(31),
        31 => Some(20),
        20 => Some(1),
        _ => None,
    };
    assert!(belongs_to_launcher(42, 20, parent));
    assert!(!belongs_to_launcher(42, 21, parent));
    assert!(!belongs_to_launcher(42, 21, Some)); // bogus cycle fails closed
}

#[cfg(target_os = "linux")]
fn owned_editor_window(app: &RunningApp) -> Option<(u64, Option<String>)> {
    let title = format!("^separately-e2e-{}$", app.profile);
    let output = Command::new("xdotool")
        .args(["search", "--onlyvisible", "--name", &title])
        .output()
        .expect("search visible X11 editor windows by fixture title");
    if !output.status.success() {
        return None;
    }
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find_map(|window| {
            let id = window.parse().ok()?;
            let output = Command::new("xprop")
                .args(["-id", window, "-notype", "_NET_WM_PID", "WM_CLASS"])
                .output()
                .expect("read the X11 editor's owner and class");
            if !output.status.success() {
                return None;
            }
            let text = String::from_utf8_lossy(&output.stdout);
            let pid = window_pid(&text)?;
            let own = belongs_to_launcher(pid, app.child.id(), |pid| {
                let stat = fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
                process_parent(&stat)
            });
            let class = text.lines().find_map(wm_class).map(str::to_owned);
            own.then_some((id, class))
        })
}

#[cfg(target_os = "linux")]
fn grouping_receipt(alpha: Option<&str>, beta: Option<&str>) -> &'static str {
    match (alpha, beta) {
        (Some(alpha), Some(beta)) if alpha == beta => "unsupported-shared-class",
        (Some(_), Some(_)) => "distinct-x11-classes",
        _ => "unverified-no-class",
    }
}

#[cfg(target_os = "linux")]
#[test]
fn shared_class_never_certifies_linux_grouping() {
    assert_eq!(
        grouping_receipt(Some("code"), Some("code")),
        "unsupported-shared-class"
    );
    assert_eq!(grouping_receipt(None, Some("code")), "unverified-no-class");
    assert_eq!(
        grouping_receipt(Some("alpha"), Some("beta")),
        "distinct-x11-classes"
    );
}

/// One line per distinct WM_CLASS the display is showing, plus the tail of each
/// launch log, so a missed window is diagnosable from the CI log alone.
#[cfg(target_os = "linux")]
fn describe_linux_display(logs: &[(&str, &Path)]) -> String {
    use std::collections::BTreeMap;
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    if let Ok(output) = Command::new("xdotool")
        .args(["search", "--onlyvisible", "--class", ".*"])
        .output()
    {
        for window in String::from_utf8_lossy(&output.stdout).lines() {
            let class = x11_window_class(window).unwrap_or_else(|| "<no class>".to_string());
            *counts.entry(class).or_default() += 1;
        }
    }
    let mut report = if counts.is_empty() {
        "visible windows: none".to_string()
    } else {
        format!(
            "visible windows: {}",
            counts
                .iter()
                .map(|(class, count)| format!("{class}={count}"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    for (label, path) in logs {
        let text = log_text(path);
        let lines: Vec<&str> = text.lines().collect();
        let start = lines.len().saturating_sub(6);
        report.push_str(&format!(
            "\n{label} log tail:\n{}",
            lines[start..].join("\n")
        ));
    }
    report
}

#[cfg(target_os = "linux")]
fn wait_for_two_owned_linux_windows(
    alpha: &RunningApp,
    beta: &RunningApp,
    phase: &str,
) -> &'static str {
    let deadline = Instant::now() + Duration::from_secs(90);
    while Instant::now() < deadline {
        if let (Some((alpha_id, alpha_class)), Some((beta_id, beta_class))) =
            (owned_editor_window(alpha), owned_editor_window(beta))
        {
            assert_ne!(alpha_id, beta_id, "profiles share one X11 window");
            let grouping = grouping_receipt(alpha_class.as_deref(), beta_class.as_deref());
            println!(
                "VS Code Linux {phase}: profile_windows=2, linux_x11_grouping={grouping}, classes={alpha_class:?}/{beta_class:?}"
            );
            if std::env::var_os("SEPARATELY_E2E_REQUIRE_DISTINCT_X11_CLASSES").is_some() {
                assert_eq!(
                    grouping, "distinct-x11-classes",
                    "Linux grouping not certified"
                );
            }
            return grouping;
        }
        thread::sleep(Duration::from_millis(200));
    }
    panic!(
        "did not find two visible X11 fixture windows owned by the current launchers at {phase}\n{}",
        describe_linux_display(&[("alpha", alpha.log.as_path()), ("beta", beta.log.as_path())])
    );
}

#[cfg(target_os = "linux")]
fn linux_process_snapshot() -> std::collections::BTreeMap<u32, (char, u32, u64)> {
    fs::read_dir("/proc")
        .expect("read /proc for editor teardown")
        .flatten()
        .filter_map(|entry| {
            let pid = entry.file_name().to_str()?.parse::<u32>().ok()?;
            let text = fs::read_to_string(entry.path().join("stat")).ok()?;
            let (_, tail) = text.rsplit_once(") ")?;
            let mut fields = tail.split_whitespace();
            let state = fields.next()?.chars().next()?;
            let parent = fields.next()?.parse().ok()?;
            let started = fields.nth(17)?.parse().ok()?;
            Some((pid, (state, parent, started)))
        })
        .collect()
}

/// Parent exit is not proof the editor is gone: bwrap can give Linux children a
/// separate process group and Electron helpers (including crashpad) can outlive
/// the launcher on macOS. Wait for the originally owned process identities to
/// exit (a zombie has already released files) and for no live process to name
/// this disposable profile as its data directory. Do not retry purge.
fn stop_and_wait_for_editor(app: &mut RunningApp, base: &Path) {
    let _ = base;
    #[cfg(target_os = "linux")]
    let owned = {
        let snapshot = linux_process_snapshot();
        snapshot
            .iter()
            .filter(|(pid, _)| {
                belongs_to_launcher(**pid, app.child.id(), |pid| {
                    snapshot.get(&pid).map(|(_, parent, _)| *parent)
                })
            })
            .map(|(pid, (_, _, started))| (*pid, *started))
            .collect::<Vec<_>>()
    };
    #[cfg(target_os = "macos")]
    let owned: std::collections::BTreeSet<u32> = {
        let parents: std::collections::BTreeMap<u32, u32> = macos_process_snapshot()
            .iter()
            .filter_map(|line| {
                let (pid, parent, _) = macos_process_row(line)?;
                Some((pid, parent))
            })
            .collect();
        parents
            .keys()
            .copied()
            .filter(|pid| {
                belongs_to_launcher(*pid, app.child.id(), |pid| parents.get(&pid).copied())
            })
            .collect()
    };
    app.stop();
    #[cfg(target_os = "linux")]
    {
        let profile_arg = format!(
            "--user-data-dir={}",
            profile_data(base, &app.profile).display()
        );
        let deadline = Instant::now() + Duration::from_secs(12);
        loop {
            let lingering: Vec<_> = linux_process_snapshot()
                .into_iter()
                .filter(|(pid, (state, _, started))| {
                    if matches!(*state, 'Z' | 'X') {
                        return false;
                    }
                    owned.contains(&(*pid, *started))
                        || fs::read(format!("/proc/{pid}/cmdline")).is_ok_and(|data| {
                            data.split(|byte| *byte == 0)
                                .any(|arg| arg == profile_arg.as_bytes())
                        })
                })
                .map(|(pid, _)| pid)
                .collect();
            if lingering.is_empty() {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "VS Code {} still owns processes after stop: {lingering:?}",
                app.profile
            );
            thread::sleep(Duration::from_millis(100));
        }
    }
    #[cfg(target_os = "macos")]
    {
        let data_path = profile_data(base, &app.profile)
            .to_string_lossy()
            .into_owned();
        let deadline = Instant::now() + Duration::from_secs(12);
        let grace = Instant::now() + Duration::from_secs(3);
        loop {
            let lingering: Vec<(u32, String)> = macos_process_snapshot()
                .into_iter()
                .filter_map(|line| {
                    let (pid, _, state) = macos_process_row(&line)?;
                    if state == 'Z' {
                        return None;
                    }
                    (owned.contains(&pid) || line.contains(data_path.as_str()))
                        .then_some((pid, line))
                })
                .collect();
            if lingering.is_empty() {
                break;
            }
            if Instant::now() >= grace {
                for (pid, _) in &lingering {
                    unsafe {
                        let _ = kill(*pid as i32, 9);
                    }
                }
            }
            assert!(
                Instant::now() < deadline,
                "VS Code {} still owns processes after stop: {:?}",
                app.profile,
                lingering
                    .iter()
                    .map(|(_, line)| line.as_str())
                    .collect::<Vec<_>>()
            );
            thread::sleep(Duration::from_millis(100));
        }
    }
}

#[cfg(target_os = "macos")]
fn macos_process_row(line: &str) -> Option<(u32, u32, char)> {
    let mut fields = line.split_whitespace();
    let pid = fields.next()?.parse().ok()?;
    let parent = fields.next()?.parse().ok()?;
    let state = fields.next()?.chars().next()?;
    Some((pid, parent, state))
}

#[cfg(target_os = "macos")]
fn macos_process_snapshot() -> Vec<String> {
    let output = Command::new("ps")
        .args(["-axww", "-o", "pid=,ppid=,stat=,command="])
        .output()
        .expect("list macOS processes");
    assert!(
        output.status.success(),
        "list macOS processes: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_owned)
        .collect()
}

#[cfg(target_os = "macos")]
#[test]
fn parses_macos_process_rows() {
    assert_eq!(
        macos_process_row("  42     7 S+   /Applications/Code --user-data-dir=/tmp/x"),
        Some((42, 7, 'S'))
    );
    assert_eq!(macos_process_row("not a process row"), None);
}

#[cfg(windows)]
fn windows_delete_share_blocker(root: &Path) -> std::io::Result<Option<(PathBuf, i32)>> {
    use std::os::windows::fs::{MetadataExt, OpenOptionsExt};

    const DELETE_ACCESS: u32 = 0x0001_0000;
    const READ_ATTRIBUTES: u32 = 0x0000_0080;
    const SHARE_READ_WRITE_DELETE: u32 = 0x0000_0007;
    const BACKUP_SEMANTICS: u32 = 0x0200_0000; // CreateFile requires this for directories.
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const REPARSE_POINT: u32 = 0x0000_0400;
    let mut pending = vec![root.to_path_buf()];
    while let Some(path) = pending.pop() {
        // Ask the OS about DELETE sharing and read attributes without setting
        // FILE_FLAG_DELETE_ON_CLOSE, changing permissions, or mutating files.
        let handle = match fs::OpenOptions::new()
            .access_mode(DELETE_ACCESS | READ_ATTRIBUTES)
            .share_mode(SHARE_READ_WRITE_DELETE)
            .custom_flags(BACKUP_SEMANTICS | OPEN_REPARSE_POINT)
            .open(&path)
        {
            Ok(handle) => handle,
            Err(error) => match error.raw_os_error() {
                Some(code @ (32 | 33)) => return Ok(Some((path, code))),
                _ if path != root && error.kind() == std::io::ErrorKind::NotFound => continue,
                _ => {
                    return Err(std::io::Error::new(
                        error.kind(),
                        format!(
                            "could not check delete sharing at {}: {error}",
                            path.display()
                        ),
                    ));
                }
            },
        };
        let metadata = handle.metadata()?;
        drop(handle);
        // Inspect the entry itself, never recurse through a link or junction.
        if metadata.is_dir() && metadata.file_attributes() & REPARSE_POINT == 0 {
            match fs::read_dir(&path) {
                Ok(entries) => {
                    for entry in entries {
                        pending.push(entry?.path());
                    }
                }
                Err(error) if path != root && error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error),
            }
        }
    }
    Ok(None)
}

#[cfg(windows)]
fn wait_for_windows_delete_sharing(root: &Path, profile: &str) {
    let started = Instant::now();
    let deadline = started + Duration::from_secs(12);
    let mut first_blocker = None;
    loop {
        let Some((path, code)) = windows_delete_share_blocker(root).unwrap_or_else(|error| {
            panic!("Windows delete-sharing check failed for {profile}: {error}")
        }) else {
            println!(
                "VS Code Windows {profile}: delete sharing ready after {} ms, first blocker: {first_blocker:?}",
                started.elapsed().as_millis()
            );
            return;
        };
        let relative = path
            .strip_prefix(root)
            .expect("only profile entries are probed");
        first_blocker.get_or_insert_with(|| (relative.to_path_buf(), code));
        assert!(
            Instant::now() < deadline,
            "VS Code Windows {profile} still has a sharing blocker at {relative:?}: OS error {code}"
        );
        thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(windows)]
#[test]
fn windows_delete_sharing_distinguishes_an_open_log_from_a_blocking_handle() {
    use std::os::windows::fs::OpenOptionsExt;

    let tmp = TempTree::new();
    let logs = tmp.path().join("logs/window1");
    fs::create_dir_all(&logs).unwrap();
    let log = logs.join("renderer.log");
    fs::write(&log, "untouched fixture").unwrap();
    let blocked = fs::OpenOptions::new()
        .read(true)
        .share_mode(3)
        .open(&log)
        .unwrap();
    assert_eq!(
        windows_delete_share_blocker(tmp.path()).unwrap(),
        Some((log.clone(), 32))
    );
    drop(blocked);
    let shared = fs::OpenOptions::new()
        .read(true)
        .share_mode(7)
        .open(&log)
        .unwrap();
    assert_eq!(windows_delete_share_blocker(tmp.path()).unwrap(), None);
    assert_eq!(fs::read_to_string(&log).unwrap(), "untouched fixture");
    drop(shared);
}

#[cfg(target_os = "linux")]
fn wait_for_no_proxy_processes() {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let pids = xdg_dbus_proxy_pids();
        if pids.is_empty() {
            return;
        }
        if Instant::now() >= deadline {
            panic!("leftover xdg-dbus-proxy processes: {pids:?}");
        }
        thread::sleep(Duration::from_millis(100));
    }
}

#[cfg(windows)]
const PKEY_APPUSERMODEL_ID: windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY =
    windows::Win32::UI::Shell::PropertiesSystem::PROPERTYKEY {
        fmtid: windows::core::GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3),
        pid: 5,
    };

#[cfg(windows)]
unsafe extern "system" fn collect_visible_windows(
    window: windows::Win32::Foundation::HWND,
    parameter: windows::Win32::Foundation::LPARAM,
) -> windows::Win32::Foundation::BOOL {
    use windows::Win32::UI::WindowsAndMessaging::IsWindowVisible;
    let windows = &mut *(parameter.0 as *mut Vec<windows::Win32::Foundation::HWND>);
    if IsWindowVisible(window).as_bool() {
        windows.push(window);
    }
    windows::Win32::Foundation::BOOL(1)
}

#[cfg(windows)]
struct ComApartment {
    initialized: bool,
}

#[cfg(windows)]
impl ComApartment {
    fn new() -> Self {
        use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
        // A fresh test thread starts uninitialised. S_FALSE means it is already
        // initialised for us; RPC_E_CHANGED_MODE means it is initialised as an
        // MTA, which the property-store calls below also work from.
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let code = hr.0 as u32;
        let initialized = hr.is_ok();
        assert!(
            initialized || matches!(code, 0x0000_0001 | 0x8001_0106),
            "initialize COM apartment failed: {hr:?}"
        );
        Self { initialized }
    }
}

#[cfg(windows)]
impl Drop for ComApartment {
    fn drop(&mut self) {
        if self.initialized {
            unsafe {
                windows::Win32::System::Com::CoUninitialize();
            }
        }
    }
}

#[cfg(windows)]
fn visible_aumid_windows() -> Vec<(isize, String)> {
    use windows::Win32::Foundation::{HWND, LPARAM};
    use windows::Win32::UI::Shell::PropertiesSystem::{
        IPropertyStore, SHGetPropertyStoreForWindow,
    };
    use windows::Win32::UI::WindowsAndMessaging::EnumWindows;

    let mut windows: Vec<HWND> = vec![];
    unsafe {
        EnumWindows(
            Some(collect_visible_windows),
            LPARAM(&mut windows as *mut _ as isize),
        )
        .expect("enumerate top-level windows");
    }
    windows
        .into_iter()
        .filter_map(|window| {
            let store = unsafe { SHGetPropertyStoreForWindow::<_, IPropertyStore>(window).ok()? };
            let value = unsafe { store.GetValue(&PKEY_APPUSERMODEL_ID).ok()? };
            Some((window.0 as isize, value.to_string()))
        })
        .collect()
}

#[cfg(windows)]
fn wait_for_distinct_aumid_windows(base: &Path) {
    let _com = ComApartment::new();
    let ids = [
        registered_windows_id(base, ALPHA),
        registered_windows_id(base, BETA),
    ];
    let deadline = Instant::now() + Duration::from_secs(90);
    let mut seen: Vec<String> = vec![];
    while Instant::now() < deadline {
        let windows = visible_aumid_windows();
        let matching_window = |expected: &str| {
            windows
                .iter()
                .find(|(_, aumid)| aumid == expected)
                .map(|(hwnd, _)| *hwnd)
        };
        if let (Some(alpha), Some(beta)) = (matching_window(&ids[0]), matching_window(&ids[1])) {
            assert_ne!(alpha, 0, "EnumWindows returned an invalid HWND");
            assert_ne!(beta, 0, "EnumWindows returned an invalid HWND");
            assert_ne!(alpha, beta, "both profiles share a single HWND");
            return;
        }
        seen = windows.into_iter().map(|(_, aumid)| aumid).collect();
        thread::sleep(Duration::from_millis(100));
    }
    panic!("missing distinct visible top-level windows with {ids:?}; visible AUMIDs: {seen:?}");
}

#[test]
#[ignore = "probes the official VS Code desktop app; run only in real-app CI"]
fn official_vscode_probe_verify_passes_without_leaks() {
    let _serial = E2E_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let installed_binary = std::env::var_os("SEPARATELY_E2E_VSCODE_BIN")
        .map(PathBuf::from)
        .expect("CI must set SEPARATELY_E2E_VSCODE_BIN to the official portable build");
    assert!(
        installed_binary.is_file(),
        "VS Code executable does not exist: {}",
        installed_binary.display()
    );
    let base = TempTree::new();
    let report_path = std::env::var_os("SEPARATELY_E2E_PROBE_REPORT")
        .map(PathBuf::from)
        .unwrap_or_else(|| base.path().join("probe-vscode-e2e-replay.json"));
    if let Some(parent) = report_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent).expect("create probe report directory");
    }
    let xdg = base.path().join("xdg");
    let apps = base.path().join("apps");
    fs::create_dir_all(&xdg).expect("create XDG data directory");
    fs::create_dir_all(&apps).expect("create wrapper app directory");
    let output = base_command(base.path(), &xdg, &apps)
        .arg("probe")
        .arg(&installed_binary)
        .args(["--verify", "--try-strategies", "--report"])
        .arg(&report_path)
        .output()
        .expect("run separately probe --verify --try-strategies on official VS Code");
    checked(
        output,
        "official VS Code probe --verify --try-strategies --report",
    );
    let report = fs::read_to_string(&report_path).expect("read probe report JSON");
    assert!(
        report.contains("\"status\":\"passed\""),
        "probe report did not pass: {report}"
    );
    assert!(
        report.contains("\"exit_code\":0"),
        "probe report exit code is not 0: {report}"
    );
    assert!(
        report.contains("\"leaked_paths\":[]"),
        "probe report reported leaks: {report}"
    );
    assert!(
        report.contains("\"dual_instance\":\"passed\""),
        "probe report did not verify dual instance PIDs: {report}"
    );
    assert!(
        report.contains("\"emitted_yaml\":\"schema: 1"),
        "probe report missing emitted recipe YAML: {report}"
    );
    assert!(
        report.contains("verification:\\n  tier: untested"),
        "emitted recipe is not tier untested: {report}"
    );
    assert!(
        report.contains("shareable_paths: []"),
        "emitted recipe has non-empty shareable_paths: {report}"
    );
}

#[test]
#[ignore = "downloads and launches the official VS Code desktop app; run only in real-app CI"]
fn official_vscode_launches_two_isolated_persistent_profiles() {
    let _serial = E2E_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut receipt = DesktopReceipt::default();
    receipt.record("started");
    let base = TempTree::new();
    let xdg = base.path().join("xdg");
    let apps = base.path().join("apps");
    fs::create_dir_all(&xdg).expect("create XDG data directory");
    fs::create_dir_all(&apps).expect("create wrapper app directory");
    let installed_binary = std::env::var_os("SEPARATELY_E2E_VSCODE_BIN")
        .map(PathBuf::from)
        .expect("CI must set SEPARATELY_E2E_VSCODE_BIN to the official portable build");
    assert!(
        installed_binary.is_file(),
        "VS Code executable does not exist: {}",
        installed_binary.display()
    );
    #[cfg(target_os = "linux")]
    let no_sandbox_wrapper = LinuxNoSandboxWrapper::create(&installed_binary);
    #[cfg(target_os = "linux")]
    let binary = no_sandbox_wrapper.0.as_path();
    #[cfg(not(target_os = "linux"))]
    let binary = installed_binary.as_path();

    #[cfg(target_os = "linux")]
    {
        let baseline = xdg_dbus_proxy_pids();
        assert!(
            baseline.is_empty(),
            "pre-existing xdg-dbus-proxy processes: {baseline:?}"
        );
    }

    create_profiles(base.path(), &xdg, &apps);
    let launchers = [ALPHA, BETA].map(|profile| {
        seed_profile_state(base.path(), profile);
        assert_native_launcher(base.path(), &xdg, &apps, profile)
    });
    assert_ne!(launchers[0], launchers[1]);

    let shared_settings = base.path().join("shared/vscode/User/settings.json");
    fs::create_dir_all(shared_settings.parent().unwrap())
        .expect("create shared settings directory");
    fs::write(&shared_settings, settings(ALPHA)).expect("write source settings for link E2E");
    let linked = base_command(base.path(), &xdg, &apps)
        .args([
            "link",
            "vscode",
            ALPHA,
            "--share",
            SHAREABLE_SETTINGS,
            "--replace",
        ])
        .output()
        .expect("link VS Code settings");
    checked(linked, "link User/settings.json");
    let linked_diff = base_command(base.path(), &xdg, &apps)
        .args(["diff", "vscode", ALPHA, "--json"])
        .output()
        .expect("diff linked VS Code settings");
    let linked_diff_text = String::from_utf8_lossy(&linked_diff.stdout).into_owned();
    checked(linked_diff, "diff linked VS Code settings as JSON");
    assert!(
        linked_diff_text.contains(SHAREABLE_SETTINGS),
        "{linked_diff_text}"
    );
    assert!(
        linked_diff_text.contains("\"class\":\"linked\""),
        "diff --json did not report the shared settings as linked: {linked_diff_text}"
    );
    let cookies = base_command(base.path(), &xdg, &apps)
        .args(["link", "vscode", ALPHA, "--share", "Cookies"])
        .output()
        .expect("reject sharing VS Code cookies");
    expect_exit(cookies, 21, "link --share Cookies");

    #[cfg(target_os = "linux")]
    let _host_sentinel = {
        let sentinel = HostSentinel::create();
        prove_sandbox_hides_host_sentinel(base.path(), &xdg, &apps, &sentinel.0);
        sentinel
    };

    for override_name in ["VSCODE_APPDATA", "VSCODE_PORTABLE"] {
        let location = base.path().join("blocked-shared-vscode-data");
        let refused = base_command(base.path(), &xdg, &apps)
            .args(["run", "vscode", ALPHA, "--no-oauth-warn", "--binary-path"])
            .arg(binary)
            .env(override_name, &location)
            .output()
            .expect("try official VS Code with an override that defeats profile isolation");
        let identifies_override = String::from_utf8_lossy(&refused.stderr).contains(override_name);
        expect_exit(
            refused,
            11,
            "VS Code data override must be refused before launch",
        );
        assert!(identifies_override);
        assert!(!location.exists(), "shared data unexpectedly written");
    }
    receipt.record("profiles_and_launchers_created");
    receipt.record("vendor_data_overrides_refused");
    let alpha_log = base.path().join("vscode-alpha.log");
    let beta_log = base.path().join("vscode-beta.log");
    let mut alpha = spawn_vscode(
        base.path(),
        &xdg,
        &apps,
        binary,
        ALPHA,
        &alpha_log,
        LaunchOptions {
            sandbox: cfg!(target_os = "linux"),
            stamp_windows: cfg!(target_os = "windows"),
            via_generated_wrapper: cfg!(target_os = "macos"),
        },
    );
    let mut beta = spawn_vscode(
        base.path(),
        &xdg,
        &apps,
        binary,
        BETA,
        &beta_log,
        LaunchOptions {
            sandbox: cfg!(target_os = "linux"),
            stamp_windows: cfg!(target_os = "windows"),
            via_generated_wrapper: cfg!(target_os = "macos"),
        },
    );
    wait_for_app(&mut alpha, base.path());
    wait_for_app(&mut beta, base.path());
    assert!(alpha.is_alive(), "alpha VS Code profile exited");
    assert!(beta.is_alive(), "beta VS Code profile exited");
    assert_ne!(
        read_lock_pid(base.path(), ALPHA),
        read_lock_pid(base.path(), BETA)
    );
    assert_ne!(read_lock_pid(base.path(), ALPHA), std::process::id());
    assert_ne!(read_lock_pid(base.path(), BETA), std::process::id());

    #[cfg(windows)]
    {
        wait_for_distinct_aumid_windows(base.path());
        receipt.window_evidence[0] = Some("distinct-aumid-windows");
    }
    #[cfg(target_os = "linux")]
    {
        receipt.window_evidence[0] =
            Some(wait_for_two_owned_linux_windows(&alpha, &beta, "launch"));
    }
    receipt.record("both_editors_started");
    let duplicate = base_command(base.path(), &xdg, &apps)
        .args(["run", "vscode", ALPHA, "--no-oauth-warn", "--binary-path"])
        .arg(binary)
        .output()
        .expect("try duplicate launch against live official VS Code profile");
    expect_exit(duplicate, 30, "duplicate live-profile launch");
    let purge = base_command(base.path(), &xdg, &apps)
        .args(["remove", "vscode", ALPHA, "--purge"])
        .output()
        .expect("try purging live official VS Code profile");
    expect_exit(purge, 30, "purge live profile");
    assert_eq!(read_lock_pid(base.path(), ALPHA), alpha.child.id());
    assert_eq!(read_lock_pid(base.path(), BETA), beta.child.id());
    assert!(alpha.is_alive() && beta.is_alive());
    assert_profiles_isolated(base.path());
    receipt.record("live_duplicate_and_purge_refused");

    stop_and_wait_for_editor(&mut alpha, base.path());
    stop_and_wait_for_editor(&mut beta, base.path());
    assert_profiles_isolated(base.path());
    assert_no_host_vscode_config(base.path());
    #[cfg(target_os = "linux")]
    wait_for_no_proxy_processes();

    // The vendor's session log names have one-second granularity. Let a
    // fresh session be distinguishable without moving or deleting old logs
    // (Windows can still have a transient open file handle after taskkill).
    thread::sleep(Duration::from_millis(1_100));
    let alpha_restart_log = base.path().join("vscode-alpha-restart.log");
    let beta_restart_log = base.path().join("vscode-beta-restart.log");
    let mut alpha_restarted = spawn_vscode(
        base.path(),
        &xdg,
        &apps,
        binary,
        ALPHA,
        &alpha_restart_log,
        LaunchOptions {
            sandbox: cfg!(target_os = "linux"),
            stamp_windows: cfg!(target_os = "windows"),
            via_generated_wrapper: cfg!(target_os = "macos"),
        },
    );
    let mut beta_restarted = spawn_vscode(
        base.path(),
        &xdg,
        &apps,
        binary,
        BETA,
        &beta_restart_log,
        LaunchOptions {
            sandbox: cfg!(target_os = "linux"),
            stamp_windows: cfg!(target_os = "windows"),
            via_generated_wrapper: cfg!(target_os = "macos"),
        },
    );
    wait_for_app(&mut alpha_restarted, base.path());
    wait_for_app(&mut beta_restarted, base.path());
    assert!(alpha_restarted.is_alive(), "alpha did not survive relaunch");
    assert!(beta_restarted.is_alive(), "beta did not survive relaunch");
    assert_ne!(
        read_lock_pid(base.path(), ALPHA),
        read_lock_pid(base.path(), BETA),
        "profiles share one launcher PID after relaunch"
    );
    #[cfg(windows)]
    {
        wait_for_distinct_aumid_windows(base.path());
        receipt.window_evidence[1] = Some("distinct-aumid-windows");
    }
    #[cfg(target_os = "linux")]
    {
        receipt.window_evidence[1] = Some(wait_for_two_owned_linux_windows(
            &alpha_restarted,
            &beta_restarted,
            "reopen",
        ));
    }
    assert_profiles_isolated(base.path());
    receipt.record("both_editors_reopened_with_private_state");
    stop_and_wait_for_editor(&mut alpha_restarted, base.path());
    stop_and_wait_for_editor(&mut beta_restarted, base.path());
    assert_no_host_vscode_config(base.path());
    #[cfg(target_os = "linux")]
    wait_for_no_proxy_processes();

    let unlinked = base_command(base.path(), &xdg, &apps)
        .args([
            "unlink",
            "vscode",
            ALPHA,
            "--share",
            SHAREABLE_SETTINGS,
            "--copy",
        ])
        .output()
        .expect("unlink shared VS Code settings");
    checked(unlinked, "unlink shared VS Code settings");
    fs::write(&shared_settings, settings("changed-source"))
        .expect("change shared source after copy-unlink");
    let copied = fs::read_to_string(settings_file(base.path(), ALPHA))
        .expect("read copied profile settings");
    assert!(copied.contains("separately-e2e-alpha"), "{copied}");
    let diverged = base_command(base.path(), &xdg, &apps)
        .args(["diff", "vscode", ALPHA])
        .output()
        .expect("diff copied VS Code settings");
    let diverged_text = String::from_utf8_lossy(&diverged.stdout).into_owned();
    checked(diverged, "diff copied VS Code settings");
    assert!(diverged_text.contains("diverged"), "{diverged_text}");

    for (profile, launcher) in [ALPHA, BETA].into_iter().zip(launchers) {
        #[cfg(windows)]
        {
            // taskkill reports termination before every file handle is
            // guaranteed to be available to remove. Wait for the boundary
            // without retrying or weakening the actual purge command.
            wait_for_windows_delete_sharing(
                &base.path().join("profiles/vscode").join(profile),
                profile,
            );
            receipt.record(if profile == ALPHA {
                "alpha_delete_sharing_ready"
            } else {
                "beta_delete_sharing_ready"
            });
        }
        #[cfg(windows)]
        let windows_id = Some(registered_windows_id(base.path(), profile));
        #[cfg(not(windows))]
        let windows_id: Option<String> = None;
        let removed = base_command(base.path(), &xdg, &apps)
            .args(["remove", "vscode", profile, "--purge"])
            .output()
            .expect("purge VS Code profile");
        checked(removed, &format!("purge {profile}"));
        assert!(
            !base.path().join("profiles/vscode").join(profile).exists(),
            "profile data survived purge for {profile}"
        );
        assert_native_launcher_removed(&launcher, profile, windows_id.as_deref());
    }
    assert_eq!(
        fs::read_to_string(&shared_settings).unwrap(),
        settings("changed-source"),
        "purging profiles must not remove shared settings"
    );
    assert_no_host_vscode_config(base.path());
    #[cfg(target_os = "linux")]
    wait_for_no_proxy_processes();
    receipt.record("closed_profiles_purged_shared_source_preserved");
}
