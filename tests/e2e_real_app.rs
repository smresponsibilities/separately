use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const PROFILE_ONE: &str = "e2e-one";
const PROFILE_TWO: &str = "e2e-two";
const SHAREABLE_SETTINGS: &str = "User/settings.json";

struct TempTree(PathBuf);

impl TempTree {
    fn new() -> Self {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock after epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "separately-vscode-e2e-{}-{nonce}",
            std::process::id()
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

fn base_command(base: &Path, xdg: &Path, apps: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_separately"));
    command
        .env("SEPARATELY_HOME", base)
        .env("XDG_DATA_HOME", xdg)
        .env("SEPARATELY_APPS_DIR", apps);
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

fn profile_data(base: &Path, profile: &str) -> PathBuf {
    base.join("profiles/vscode").join(profile).join("data")
}

fn settings_file(base: &Path, profile: &str) -> PathBuf {
    profile_data(base, profile).join(SHAREABLE_SETTINGS)
}

fn create_profiles(base: &Path, xdg: &Path, apps: &Path) {
    for profile in [PROFILE_ONE, PROFILE_TWO] {
        let output = base_command(base, xdg, apps)
            .args(["add", "vscode", profile])
            .output()
            .expect("run separately add");
        checked(output, &format!("add {profile}"));
    }
}

fn assert_native_launcher(base: &Path, xdg: &Path, apps: &Path, profile: &str) {
    let _ = (base, xdg, apps);
    #[cfg(target_os = "linux")]
    {
        let launcher = xdg
            .join("applications")
            .join(format!("separately-vscode-{profile}.desktop"));
        let content = fs::read_to_string(&launcher).expect("read profile desktop entry");
        assert!(
            content.contains(&format!("StartupWMClass=separately-vscode-{profile}")),
            "missing per-profile Linux window identity in {}: {content}",
            launcher.display()
        );
    }
    #[cfg(target_os = "macos")]
    {
        let launcher = apps
            .join(format!("VS Code ({profile}).app"))
            .join("Contents/Info.plist");
        let content = fs::read_to_string(&launcher).expect("read profile app bundle metadata");
        assert!(
            content.contains(&format!("com.smresponsibilities.separately.vscode.{profile}")),
            "missing per-profile macOS bundle identity in {}: {content}",
            launcher.display()
        );
    }
    #[cfg(windows)]
    {
        let launcher = base
            .join("profiles/vscode")
            .join(profile)
            .join(format!("vscode-{profile}.lnk"));
        assert!(launcher.is_file(), "missing {}", launcher.display());
        let key = format!(
            r"HKCU\Software\Classes\AppUserModelId\Separately.vscode.{profile}"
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
    }
}

fn assert_native_launcher_removed(base: &Path, xdg: &Path, apps: &Path, profile: &str) {
    let _ = (base, xdg, apps);
    #[cfg(target_os = "linux")]
    assert!(
        !xdg
            .join("applications")
            .join(format!("separately-vscode-{profile}.desktop"))
            .exists(),
        "Linux launcher survived purge for {profile}"
    );
    #[cfg(target_os = "macos")]
    assert!(
        !apps.join(format!("VS Code ({profile}).app")).exists(),
        "macOS app bundle survived purge for {profile}"
    );
    #[cfg(windows)]
    {
        let key = format!(
            r"HKCU\Software\Classes\AppUserModelId\Separately.vscode.{profile}"
        );
        let output = Command::new("reg.exe")
            .args(["query", key.as_str()])
            .output()
            .expect("query removed profile AppUserModelId");
        assert!(
            !output.status.success(),
            "Windows AppUserModelId survived purge for {profile}"
        );
        assert!(
            !base
                .join("profiles/vscode")
                .join(profile)
                .join(format!("vscode-{profile}.lnk"))
                .exists(),
            "Windows shortcut survived purge for {profile}"
        );
    }
}

fn settings(profile: &str) -> String {
    format!("{{\"window.title\":\"separately-e2e-{profile}\"}}\n")
}

fn nonempty_directory(path: &Path) -> bool {
    fs::read_dir(path)
        .map(|mut entries| entries.next().is_some())
        .unwrap_or(false)
}

fn log_text(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|error| format!("<could not read log: {error}>"))
}

fn wait_for_app(app: &mut RunningApp, base: &Path) {
    let profile_root = base.join("profiles/vscode").join(&app.profile);
    let state = profile_data(base, &app.profile).join("User/globalStorage");
    let deadline = Instant::now() + Duration::from_secs(90);
    while Instant::now() < deadline {
        if let Some(status) = app.child.try_wait().expect("check app process") {
            panic!(
                "VS Code launch for {} exited with {status}; log: {}",
                app.profile,
                log_text(&app.log)
            );
        }
        if profile_root.join("lock").is_file() && nonempty_directory(&state) {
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
) -> RunningApp {
    let file = File::create(log).expect("create VS Code launch log");
    let mut command = base_command(base, xdg, apps);
    command
        .args(["run", "vscode", profile, "--binary-path"])
        .arg(binary)
        .arg("--no-oauth-warn");
    #[cfg(target_os = "linux")]
    command.arg("--sandbox");
    #[cfg(target_os = "windows")]
    command.arg("--stamp-windows");
    command
        .stdout(Stdio::from(file.try_clone().expect("clone launch log")))
        .stderr(Stdio::from(file));
    configure_process_group(&mut command);
    RunningApp {
        child: command.spawn().expect("launch separately run vscode"),
        profile: profile.to_string(),
        log: log.to_path_buf(),
    }
}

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
            format!("#!/bin/sh\nexec {quoted_binary} --no-sandbox \"$@\"\n"),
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
fn prove_sandbox_hides_host_sentinel(
    base: &Path,
    xdg: &Path,
    apps: &Path,
    sentinel: &Path,
) {
    let profile = "sandbox-check";
    let added = base_command(base, xdg, apps)
        .args(["add", "vscode", profile])
        .output()
        .expect("add sandbox probe profile");
    checked(added, "add sandbox probe profile");
    let probe = base.join("sandbox-probe.sh");
    fs::write(
        &probe,
        "#!/bin/sh\nif [ -e \"$SEPARATELY_E2E_HOST_SENTINEL\" ]; then exit 81; fi\nprintf 'isolated\\n' > \"$SEPARATELY_PROFILE_DIR/sandbox-proof.txt\"\n",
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
    checked(output, "Linux sandbox sentinel probe");
    assert_eq!(
        fs::read_to_string(profile_data(base, profile).join("sandbox-proof.txt")).unwrap(),
        "isolated\n"
    );
    let removed = base_command(base, xdg, apps)
        .args(["remove", "vscode", profile, "--purge"])
        .output()
        .expect("remove sandbox probe profile");
    checked(removed, "purge sandbox probe profile");
}

#[test]
#[ignore = "downloads and launches the official VS Code desktop app; run only in real-app CI"]
fn official_vscode_launches_two_isolated_persistent_profiles() {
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

    create_profiles(base.path(), &xdg, &apps);
    for (profile, marker) in [(PROFILE_ONE, "profile-one"), (PROFILE_TWO, "profile-two")] {
        let settings_path = settings_file(base.path(), profile);
        fs::create_dir_all(settings_path.parent().unwrap()).expect("create VS Code User dir");
        fs::write(&settings_path, settings(marker)).expect("seed independent VS Code settings");
        assert_native_launcher(base.path(), &xdg, &apps, profile);
    }

    let shared_settings = base.path().join("shared/vscode/User/settings.json");
    fs::create_dir_all(shared_settings.parent().unwrap()).expect("create shared settings dir");
    fs::write(&shared_settings, settings("profile-one"))
        .expect("write source settings for link E2E");
    let linked = base_command(base.path(), &xdg, &apps)
        .args([
            "link",
            "vscode",
            PROFILE_ONE,
            "--share",
            SHAREABLE_SETTINGS,
            "--replace",
        ])
        .output()
        .expect("link VS Code settings");
    checked(linked, "link User/settings.json");
    let linked_diff = base_command(base.path(), &xdg, &apps)
        .args(["diff", "vscode", PROFILE_ONE])
        .output()
        .expect("diff linked VS Code settings");
    checked(linked_diff, "diff linked VS Code settings");
    let linked_diff = String::from_utf8_lossy(&linked_diff.stdout);
    assert!(linked_diff.contains(SHAREABLE_SETTINGS), "{linked_diff}");
    assert!(
        linked_diff.contains("linked") || linked_diff.contains("identical"),
        "expected the shared file to be linked or hard-linked: {linked_diff}"
    );
    let independent_diff = base_command(base.path(), &xdg, &apps)
        .args(["diff", "vscode", PROFILE_TWO])
        .output()
        .expect("diff independent VS Code settings");
    checked(independent_diff, "diff independent VS Code settings");
    let independent_diff = String::from_utf8_lossy(&independent_diff.stdout);
    assert!(independent_diff.contains("diverged"), "{independent_diff}");

    #[cfg(target_os = "linux")]
    let _host_sentinel = {
        let sentinel = HostSentinel::create();
        prove_sandbox_hides_host_sentinel(base.path(), &xdg, &apps, &sentinel.0);
        sentinel
    };

    let log_one = base.path().join("vscode-one.log");
    let log_two = base.path().join("vscode-two.log");
    let mut one = spawn_vscode(
        base.path(),
        &xdg,
        &apps,
        binary,
        PROFILE_ONE,
        &log_one,
    );
    let mut two = spawn_vscode(
        base.path(),
        &xdg,
        &apps,
        binary,
        PROFILE_TWO,
        &log_two,
    );
    wait_for_app(&mut one, base.path());
    wait_for_app(&mut two, base.path());
    assert!(one.is_alive(), "first VS Code profile exited");
    assert!(two.is_alive(), "second VS Code profile exited");
    let pid_one: u32 = fs::read_to_string(base.path().join("profiles/vscode/e2e-one/lock"))
        .expect("first profile lock")
        .trim()
        .parse()
        .expect("first launcher PID");
    let pid_two: u32 = fs::read_to_string(base.path().join("profiles/vscode/e2e-two/lock"))
        .expect("second profile lock")
        .trim()
        .parse()
        .expect("second launcher PID");
    assert_ne!(pid_one, pid_two, "profiles share one launcher PID");
    assert_ne!(pid_one, std::process::id());
    assert_ne!(pid_two, std::process::id());
    one.stop();
    two.stop();

    for (profile, marker) in [(PROFILE_ONE, "profile-one"), (PROFILE_TWO, "profile-two")] {
        let contents = fs::read_to_string(settings_file(base.path(), profile))
            .expect("read persisted VS Code settings");
        assert!(contents.contains(&format!("separately-e2e-{marker}")), "{contents}");
        assert!(
            nonempty_directory(&profile_data(base.path(), profile).join("User/globalStorage")),
            "VS Code did not persist global storage for {profile}"
        );
    }
    assert_ne!(
        fs::canonicalize(settings_file(base.path(), PROFILE_ONE)).unwrap(),
        fs::canonicalize(settings_file(base.path(), PROFILE_TWO)).unwrap(),
        "profile settings resolve to the same file"
    );
    assert_ne!(
        fs::canonicalize(
            profile_data(base.path(), PROFILE_ONE).join("User/globalStorage")
        )
        .unwrap(),
        fs::canonicalize(
            profile_data(base.path(), PROFILE_TWO).join("User/globalStorage")
        )
        .unwrap(),
        "profiles share one VS Code global-storage directory"
    );

    let restart_log = base.path().join("vscode-restart.log");
    let mut restarted = spawn_vscode(
        base.path(),
        &xdg,
        &apps,
        binary,
        PROFILE_TWO,
        &restart_log,
    );
    wait_for_app(&mut restarted, base.path());
    restarted.stop();
    assert!(
        nonempty_directory(&profile_data(base.path(), PROFILE_TWO).join("User/globalStorage")),
        "VS Code global storage did not survive a relaunch"
    );

    let unlinked = base_command(base.path(), &xdg, &apps)
        .args([
            "unlink",
            "vscode",
            PROFILE_ONE,
            "--share",
            SHAREABLE_SETTINGS,
            "--copy",
        ])
        .output()
        .expect("unlink shared VS Code settings");
    checked(unlinked, "unlink shared VS Code settings");
    fs::write(&shared_settings, settings("changed-source"))
        .expect("change shared source after copy-unlink");
    let copied = fs::read_to_string(settings_file(base.path(), PROFILE_ONE))
        .expect("read copied profile settings");
    assert!(copied.contains("separately-e2e-profile-one"), "{copied}");
    let diverged = base_command(base.path(), &xdg, &apps)
        .args(["diff", "vscode", PROFILE_ONE])
        .output()
        .expect("diff copied VS Code settings");
    checked(diverged, "diff copied VS Code settings");
    assert!(
        String::from_utf8_lossy(&diverged.stdout).contains("diverged"),
        "{}",
        String::from_utf8_lossy(&diverged.stdout)
    );

    for profile in [PROFILE_ONE, PROFILE_TWO] {
        let removed = base_command(base.path(), &xdg, &apps)
            .args(["remove", "vscode", profile, "--purge"])
            .output()
            .expect("purge VS Code profile");
        checked(removed, &format!("purge {profile}"));
        assert!(
            !base.path().join("profiles/vscode").join(profile).exists(),
            "profile data survived purge for {profile}"
        );
        assert_native_launcher_removed(base.path(), &xdg, &apps, profile);
    }
    assert_eq!(
        fs::read_to_string(&shared_settings).unwrap(),
        settings("changed-source"),
        "purging profiles must not remove shared settings"
    );
}
