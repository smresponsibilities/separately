use crate::{owned_desktop_entry, Failure, Recipe};
use std::fs;
use std::io::{self, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub struct JobState;

pub fn job_new() -> Result<JobState, Failure> {
    Ok(JobState)
}

pub fn job_assign(_state: &JobState, _pid: u32) -> Result<(), Failure> {
    Ok(())
}

pub fn job_wait(_state: &JobState) {}

pub fn watch_windows(_state: &JobState, _aumid: &str, _icon: &Path) -> Option<super::WindowWatch> {
    None
}

pub(crate) fn find_executable_on_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .map(|dir| dir.join(name))
        .find(|p| is_launch_candidate(p))
}

fn is_launch_candidate(path: &Path) -> bool {
    // Follow normal executable symlinks, but don't let an abandoned file with
    // no execute bits hide a later install. Spawn still enforces actual access.
    fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

pub fn resolve(recipe: &Recipe) -> (Option<PathBuf>, Vec<PathBuf>) {
    let mut checked = vec![];
    for candidate in recipe.executables.get("linux").into_iter().flatten() {
        let p = PathBuf::from(candidate);
        if p.is_absolute() {
            checked.push(p.clone());
            if is_launch_candidate(&p) {
                return (Some(p), checked);
            }
        } else if let Some(paths) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&paths) {
                let full = dir.join(&p);
                checked.push(full.clone());
                if is_launch_candidate(&full) {
                    return (Some(full), checked);
                }
            }
        }
    }
    (None, checked)
}

fn applications_dir() -> PathBuf {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into())).join(".local/share")
        });
    base.join("applications")
}

const MENU_RECEIPT: &str = "linux-menu.path";
const MENU_COPY: &str = "linux-menu.desktop";
const MENU_NEXT: &str = "linux-menu.pending";

fn invalid_menu(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, reason)
}

fn filename(base: &Path, app: &str, profile: &str) -> String {
    // The digest avoids ordinary filename collisions; it is not an
    // ownership proof. Never overwrite, and compare the complete copy
    // (including the canonical store) before removing a menu item.
    let tag = base
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .copied()
        .chain([0])
        .chain(app.bytes())
        .chain([0])
        .chain(profile.bytes())
        .fold(0xcbf29ce484222325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
        });
    let app: String = app.chars().take(32).collect();
    let profile: String = profile.chars().take(32).collect();
    format!("com.smresponsibilities.separately.{app}-{profile}-{tag:016x}.desktop")
}

fn bounded_regular(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.len() > limit as u64 {
        return Err(invalid_menu("expected a bounded regular launcher file"));
    }
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(invalid_menu("launcher file changed while reading"));
    }
    Ok(bytes)
}

fn registered_path(base: &Path, dir: &Path, app: &str, profile: &str) -> io::Result<PathBuf> {
    let base = fs::canonicalize(base)?;
    let receipt = String::from_utf8(bounded_regular(&dir.join(MENU_RECEIPT), 4096)?)
        .map_err(|_| invalid_menu("desktop registration path is not UTF-8"))?;
    let path = PathBuf::from(receipt);
    if !path.is_absolute()
        || path.file_name().and_then(|n| n.to_str()) != Some(&filename(&base, app, profile))
        || fs::canonicalize(&path)? != path
    {
        return Err(invalid_menu(
            "desktop registration is not the owned menu path",
        ));
    }
    Ok(path)
}

fn read_optional(path: &Path, limit: usize) -> io::Result<Option<Vec<u8>>> {
    match bounded_regular(path, limit) {
        Ok(bytes) if !bytes.is_empty() => Ok(Some(bytes)),
        Ok(_) => Err(invalid_menu("empty launcher ownership receipt")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

pub fn launcher_path(base: &Path, dir: &Path, app: &str, profile: &str) -> Option<PathBuf> {
    let path = registered_path(base, dir, app, profile).ok()?;
    let reference = read_optional(&dir.join(MENU_COPY), 32768).ok()??;
    let current = bounded_regular(&path, 32768).ok()?;
    let next = read_optional(&dir.join(MENU_NEXT), 32768).ok()?;
    (current == reference || next.as_ref() == Some(&current)).then_some(path)
}

fn render_menu(base: &Path, dir: &Path, recipe: &Recipe, profile: &str) -> io::Result<Vec<u8>> {
    let base = fs::canonicalize(base)?;
    let executable = std::env::current_exe()?;
    let metadata = fs::metadata(&executable)?;
    if !metadata.is_file() || metadata.permissions().mode() & 0o111 == 0 {
        return Err(invalid_menu(
            "installed Separately path is not an executable file",
        ));
    }
    let icon = dir.join("icon.png");
    if !fs::symlink_metadata(&icon)?.is_file() {
        return Err(invalid_menu(
            "desktop registration requires its original profile icon",
        ));
    }
    let entry = owned_desktop_entry(
        recipe,
        profile,
        &fs::canonicalize(icon)?,
        &executable,
        &base,
        &std::path::absolute(crate::local_recipes_dir())?,
    )?;
    if entry.len() > 32768 {
        return Err(invalid_menu("desktop entry is too long"));
    }
    Ok(entry.into_bytes())
}

fn write_new_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = fs::File::options()
        .write(true)
        .create_new(true)
        .open(path)?;
    let result = file.write_all(bytes).and_then(|()| file.sync_all());
    if result.is_err() {
        let _ = fs::remove_file(path);
    }
    result
}

fn write_menu(base: &Path, dir: &Path, recipe: &Recipe, profile: &str) -> io::Result<PathBuf> {
    let base = fs::canonicalize(base)?;
    let entry = render_menu(&base, dir, recipe, profile)?;
    let menu = applications_dir();
    fs::create_dir_all(&menu)?;
    let menu = fs::canonicalize(menu)?;
    let name = filename(&base, &recipe.id, profile);
    let path = menu.join(&name);
    let path_text = path
        .to_str()
        .filter(|s| s.len() <= 4096 && !s.chars().any(char::is_control))
        .ok_or_else(|| invalid_menu("desktop registration path is not supported"))?;
    let pending = menu.join(format!(".{name}.tmp-{}", std::process::id()));
    write_new_file(&pending, &entry)?;
    let reference = dir.join(MENU_COPY);
    let receipt = dir.join(MENU_RECEIPT);
    let result = (|| {
        write_new_file(&reference, &entry)?;
        let publish = (|| {
            write_new_file(&receipt, path_text.as_bytes())?;
            // Same-directory link creates a complete file atomically and
            // cannot overwrite a regular file, symlink, or another store.
            let result = fs::hard_link(&pending, &path);
            if result.is_err() {
                let _ = fs::remove_file(&receipt);
            }
            result
        })();
        if publish.is_err() {
            let _ = fs::remove_file(&reference);
        }
        publish
    })();
    let _ = fs::remove_file(pending);
    result?;
    Ok(path)
}

fn register_legacy_menu(
    base: &Path,
    dir: &Path,
    recipe: &Recipe,
    profile: &str,
    badge: [u8; 3],
) -> io::Result<PathBuf> {
    let icon = dir.join("icon.png");
    match fs::symlink_metadata(&icon) {
        Ok(_) => return write_menu(base, dir, recipe, profile),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (),
        Err(error) => return Err(error),
    }
    // v0.3.0 created only an SVG and ICO. Use the recorded badge to create
    // just the PNG needed by the new store-bound entry; do not load, adopt
    // or rewrite the legacy icon or any desktop entry owned by another app.
    if !fs::symlink_metadata(dir.join("icon.svg"))?.is_file() {
        return Err(invalid_menu("legacy profile icon is not a regular file"));
    }
    let staged = crate::store_lock::stage_file(dir, "legacy-icon", &crate::badged_png(badge, 128))?;
    let created = fs::hard_link(&staged, &icon);
    let published = created.is_ok();
    let result = created.and_then(|()| write_menu(base, dir, recipe, profile));
    if published && result.is_err() && crate::config_unlink::same_regular_file(&staged, &icon) {
        let _ = fs::remove_file(&icon);
    }
    let _ = fs::remove_file(&staged);
    result
}

pub fn refresh_menu(
    base: &Path,
    dir: &Path,
    recipe: &Recipe,
    profile: &str,
    badge: [u8; 3],
) -> Result<PathBuf, Failure> {
    let receipt = dir.join(MENU_RECEIPT);
    let reference = dir.join(MENU_COPY);
    let next = dir.join(MENU_NEXT);
    let absent = |path: &Path| {
        fs::symlink_metadata(path).is_err_and(|err| err.kind() == io::ErrorKind::NotFound)
    };
    let failure = |error: io::Error| Failure::PartialSetupRolledBack {
        step: "Linux menu refresh".into(),
        source: error.to_string(),
    };
    if [&receipt, &reference, &next].into_iter().all(|p| absent(p)) {
        // No registration: introduce a new scoped entry, never adopt the
        // globally named menu written by older releases.
        return register_legacy_menu(base, dir, recipe, profile, badge).map_err(failure);
    }
    let ownership = || Failure::LauncherUnverified {
        path: receipt.clone(),
    };
    let path = registered_path(base, dir, &recipe.id, profile).map_err(|_| ownership())?;
    let previous = read_optional(&reference, 32768)
        .map_err(|_| ownership())?
        .ok_or_else(ownership)?;
    let current = bounded_regular(&path, 32768).map_err(|_| ownership())?;
    let finalize = |error: io::Error| Failure::LauncherRefreshPending {
        path: path.clone(),
        why: error.to_string(),
    };
    if let Some(pending) = read_optional(&next, 32768).map_err(|_| ownership())? {
        if current == pending {
            // An earlier refresh published the menu before finalizing its record.
            fs::rename(&next, &reference).map_err(finalize)?;
        } else if current == previous {
            // It stopped before publishing; the old menu is still intact.
            fs::remove_file(&next).map_err(failure)?;
        } else {
            return Err(ownership());
        }
    } else if current != previous {
        return Err(ownership());
    }
    let entry = render_menu(base, dir, recipe, profile).map_err(failure)?;
    if current == entry {
        return Ok(path);
    }
    let name = path
        .file_name()
        .and_then(|n| n.to_str())
        .ok_or_else(ownership)?;
    let staged = path.with_file_name(format!(".{name}.refresh-{}", std::process::id()));
    write_new_file(&staged, &entry).map_err(failure)?;
    let publish = (|| {
        // Keep a second expected version while publication is in flight, so
        // a stopped refresh neither orphans the old menu nor adopts strangers.
        let staged_next = dir.join(format!(".{MENU_NEXT}.tmp-{}", std::process::id()));
        write_new_file(&staged_next, &entry).map_err(failure)?;
        let prepared = fs::hard_link(&staged_next, &next);
        let _ = fs::remove_file(staged_next);
        prepared.map_err(failure)?;
        if registered_path(base, dir, &recipe.id, profile)
            .ok()
            .as_ref()
            != Some(&path)
            || bounded_regular(&path, 32768).ok().as_ref() != Some(&current)
        {
            let _ = fs::remove_file(&next);
            return Err(ownership());
        }
        if let Err(error) = fs::rename(&staged, &path) {
            let _ = fs::remove_file(&next);
            return Err(failure(error));
        }
        fs::rename(&next, &reference).map_err(finalize)?;
        Ok(())
    })();
    let _ = fs::remove_file(staged);
    publish.map(|()| path)
}

pub fn remove_launcher(base: &Path, dir: &Path, app: &str, profile: &str) {
    let Some(path) = launcher_path(base, dir, app, profile) else {
        return;
    };
    if fs::remove_file(path).is_ok() {
        let _ = fs::remove_file(dir.join(MENU_RECEIPT));
        let _ = fs::remove_file(dir.join(MENU_COPY));
        let _ = fs::remove_file(dir.join(MENU_NEXT));
    }
}

pub fn removal_preview(base: &Path, dir: &Path, app: &str, profile: &str) -> Vec<String> {
    launcher_path(base, dir, app, profile)
        .map(|path| vec![format!("launcher: {}", path.display())])
        .unwrap_or_default()
}

pub fn after_commit(
    base: &Path,
    dir: &Path,
    recipe: &Recipe,
    profile: &str,
) -> Result<(), Failure> {
    write_menu(base, dir, recipe, profile)
        .map(|_| ())
        .map_err(|error| Failure::PartialSetupRolledBack {
            step: "Linux menu registration".into(),
            source: error.to_string(),
        })
}

pub fn check_supported(_target: &Path) -> Result<(), Failure> {
    Ok(())
}

/// Fixed inputs for the bubblewrap command line, so the argument order is
/// testable without a host.
pub struct SandboxInputs {
    pub home: PathBuf,
    pub data_dir: PathBuf,
    pub working_dir: Option<PathBuf>,
    pub exe: String,
    pub args: Vec<String>,
    pub wayland: Option<PathBuf>,
    pub x11: bool,
    pub dri: bool,
    pub dbus_host: Option<PathBuf>,
    pub dbus_sandbox: Option<PathBuf>,
    pub exe_ro_bind: Option<PathBuf>,
    pub extra_binds: Vec<PathBuf>,
    pub lang: String,
    pub env: Vec<(String, String)>,
}

/// The bwrap argument vector. Order is load-bearing: masks follow the
/// read-only root bind, and binds come after the tmpfs masks.
pub fn sandbox_args(i: &SandboxInputs) -> Vec<String> {
    sandbox_args_with_socket_source(i).0
}

fn sandbox_args_with_socket_source(i: &SandboxInputs) -> (Vec<String>, Option<usize>) {
    let home = i.home.to_string_lossy().into_owned();
    let data = i.data_dir.to_string_lossy().into_owned();
    let mut a: Vec<String> = vec![
        "--ro-bind".into(),
        "/".into(),
        "/".into(),
        "--dev".into(),
        "/dev".into(),
        "--proc".into(),
        "/proc".into(),
        "--tmpfs".into(),
        "/home".into(),
        "--tmpfs".into(),
        "/root".into(),
        "--tmpfs".into(),
        "/tmp".into(),
        "--tmpfs".into(),
        "/run".into(),
        "--die-with-parent".into(),
        "--new-session".into(),
        "--setenv".into(),
        "HOME".into(),
        "/home/separately".into(),
        "--setenv".into(),
        "XDG_CONFIG_HOME".into(),
        "/home/separately/.config".into(),
        "--setenv".into(),
        "XDG_DATA_HOME".into(),
        "/home/separately/.local/share".into(),
        "--setenv".into(),
        "XDG_CACHE_HOME".into(),
        "/home/separately/.cache".into(),
        "--setenv".into(),
        "XDG_STATE_HOME".into(),
        "/home/separately/.local/state".into(),
        "--setenv".into(),
        "TMPDIR".into(),
        "/tmp".into(),
        "--setenv".into(),
        "TEMP".into(),
        "/tmp".into(),
        "--setenv".into(),
        "TMP".into(),
        "/tmp".into(),
        "--bind".into(),
        home,
        "/home/separately".into(),
        "--bind".into(),
        data.clone(),
        data,
    ];
    if let Some(d) = &i.exe_ro_bind {
        let s = d.to_string_lossy().into_owned();
        a.extend(["--ro-bind".into(), s.clone(), s]);
    }
    for p in &i.extra_binds {
        let s = p.to_string_lossy().into_owned();
        a.extend(["--bind".into(), s.clone(), s]);
    }
    if let Some(w) = &i.wayland {
        let s = w.to_string_lossy().into_owned();
        a.extend(["--bind".into(), s.clone(), s]);
    }
    if i.x11 {
        a.extend([
            "--ro-bind".into(),
            "/tmp/.X11-unix".into(),
            "/tmp/.X11-unix".into(),
        ]);
    }
    if i.dri {
        a.extend(["--ro-bind".into(), "/dev/dri".into(), "/dev/dri".into()]);
    }
    let mut socket_source = None;
    if let (Some(host), Some(sandbox)) = (&i.dbus_host, &i.dbus_sandbox) {
        socket_source = Some(a.len() + 1);
        let h = host.to_string_lossy().into_owned();
        let s = sandbox.to_string_lossy().into_owned();
        a.extend(["--bind".into(), h, s.clone()]);
        a.extend([
            "--setenv".into(),
            "DBUS_SESSION_BUS_ADDRESS".into(),
            format!("unix:path={s}"),
        ]);
    }
    a.extend(["--setenv".into(), "LANG".into(), i.lang.clone()]);
    for (key, value) in &i.env {
        a.extend(["--setenv".into(), key.clone(), value.clone()]);
    }
    if let Some(path) = &i.working_dir {
        a.extend(["--chdir".into(), path.to_string_lossy().into_owned()]);
    }
    a.push("--".into());
    a.push(i.exe.clone());
    a.extend(i.args.clone());
    (a, socket_source)
}

fn runtime_uid() -> Option<String> {
    std::env::var("XDG_RUNTIME_DIR").ok().and_then(|d| {
        Path::new(&d)
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
    })
}

/// Collects the host-side inputs the sandbox needs and builds the bwrap argv.
pub fn bwrap_plan(
    recipe: &Recipe,
    data_dir: &Path,
    home: &Path,
    exe: &str,
    args: Vec<String>,
    extra_binds: Vec<PathBuf>,
    env: Vec<(String, String)>,
) -> (Vec<String>, Option<usize>) {
    let runtime = std::env::var("XDG_RUNTIME_DIR").ok().map(PathBuf::from);
    let wayland = match (&runtime, std::env::var("WAYLAND_DISPLAY").ok()) {
        (Some(dir), Some(display)) if !display.is_empty() => Some(dir.join(display)),
        _ => None,
    };
    let x11 = std::env::var("DISPLAY").is_ok() && Path::new("/tmp/.X11-unix").is_dir();
    let dri = Path::new("/dev/dri").is_dir();
    let (dbus_host, dbus_sandbox) = match std::env::var("DBUS_SESSION_BUS_ADDRESS") {
        Ok(addr) if !addr.is_empty() => (
            // Stable, read-only preview. The live command replaces this slot
            // with the freshly owned runtime socket, never this profile file.
            Some(data_dir.join("dbus-proxy.sock")),
            Some(runtime_uid().map_or_else(
                || PathBuf::from("/run/separately/bus"),
                |uid| PathBuf::from(format!("/run/user/{uid}/bus")),
            )),
        ),
        _ => (None, None),
    };
    let lang = std::env::var("LANG").unwrap_or_else(|_| "C.UTF-8".into());
    let exe_ro_bind = Path::new(exe)
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .and_then(|dir| {
            let s = dir.to_string_lossy();
            let standard = ["/usr", "/bin", "/etc", "/lib", "/opt", "/nix"];
            if standard.iter().any(|p| s.starts_with(p)) {
                None
            } else {
                Some(dir.to_path_buf())
            }
        });
    let inputs = SandboxInputs {
        home: home.to_path_buf(),
        data_dir: data_dir.to_path_buf(),
        working_dir: (recipe.id == "telegram"
            || crate::profile_template::has_profile_workdir(&recipe.args))
        .then(|| data_dir.to_path_buf()),
        exe: exe.to_string(),
        args,
        wayland,
        x11,
        dri,
        dbus_host,
        dbus_sandbox,
        exe_ro_bind,
        extra_binds,
        lang,
        env,
    };
    sandbox_args_with_socket_source(&inputs)
}

/// Fail-closed preflight: bwrap must exist and be able to create a sandbox.
pub(crate) fn verified_bwrap() -> Result<PathBuf, Failure> {
    let Some(bwrap) = find_executable_on_path("bwrap") else {
        return Err(Failure::EnvUnsupported {
            missing: "bubblewrap (bwrap) is required for --sandbox".into(),
            fix: "install bubblewrap (Debian/Ubuntu: sudo apt install bubblewrap)".into(),
        });
    };
    // The recipe can change current_dir for the app. Keep the same helper
    // that passed preflight rather than looking it up again on relative PATH.
    let bwrap = std::path::absolute(&bwrap).map_err(|error| Failure::EnvUnsupported {
        missing: format!("cannot resolve the bubblewrap path: {error}"),
        fix: "check the launch directory and PATH".into(),
    })?;
    let ok = Command::new(&bwrap)
        .args(["--ro-bind", "/", "/", "--", "/bin/true"])
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    if !ok {
        return Err(Failure::EnvUnsupported {
            missing: "bwrap cannot create a sandbox here (user namespaces restricted?)".into(),
            fix: "run sudo sysctl -w kernel.apparmor_restrict_unprivileged_userns=0, or enable CONFIG_USER_NS".into(),
        });
    }
    Ok(bwrap)
}

pub fn preflight() -> Result<(), Failure> {
    verified_bwrap().map(|_| ())
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct ProxySocketIdentity(u64, u64, i64, i64);

fn socket_identity(path: &Path) -> Option<ProxySocketIdentity> {
    let metadata = fs::symlink_metadata(path).ok()?;
    if !metadata.file_type().is_socket() {
        return None;
    }
    Some(ProxySocketIdentity(
        metadata.dev(),
        metadata.ino(),
        metadata.ctime(),
        metadata.ctime_nsec(),
    ))
}

fn remove_owned_proxy_socket(path: &Path, owned: Option<ProxySocketIdentity>) {
    if owned.is_some() && socket_identity(path) == owned {
        let _ = fs::remove_file(path);
    }
}

static PROXY_RUNTIME_SEQUENCE: AtomicU64 = AtomicU64::new(0);

struct ProxyRuntime {
    dir: PathBuf,
    dev: u64,
    ino: u64,
}

impl ProxyRuntime {
    fn create(parent: &Path) -> io::Result<Self> {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .subsec_nanos();
        for _ in 0..8 {
            let sequence = PROXY_RUNTIME_SEQUENCE.fetch_add(1, Ordering::Relaxed);
            let dir = parent.join(format!(
                "sv-bus-{}-{stamp:x}-{sequence:x}",
                std::process::id()
            ));
            match fs::DirBuilder::new().mode(0o700).create(&dir) {
                Ok(()) => {
                    let meta = fs::symlink_metadata(&dir)?;
                    if !meta.is_dir() || meta.permissions().mode() & 0o077 != 0 {
                        return Err(io::Error::other("proxy runtime directory is not private"));
                    }
                    return Ok(Self {
                        dir,
                        dev: meta.dev(),
                        ino: meta.ino(),
                    });
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::other(
            "could not allocate a unique proxy runtime directory",
        ))
    }
}

impl Drop for ProxyRuntime {
    fn drop(&mut self) {
        if fs::symlink_metadata(&self.dir)
            .is_ok_and(|meta| meta.is_dir() && meta.dev() == self.dev && meta.ino() == self.ino)
        {
            // Never remove unrelated entries, even if they are in this directory.
            let _ = fs::remove_dir(&self.dir);
        }
    }
}

pub(crate) fn start_private_dbus_proxy(addr: &str) -> Result<DbusProxy, Failure> {
    // A short host path stays within the kernel's UNIX socket path limit
    // regardless of the profile's location. Never read or delete legacy entries.
    let runtime =
        ProxyRuntime::create(Path::new("/tmp")).map_err(|error| Failure::EnvUnsupported {
            missing: format!("cannot allocate a private D-Bus proxy directory: {error}"),
            fix: "check that the temporary directory is writable".into(),
        })?;
    let mut proxy = start_dbus_proxy(addr, &runtime.dir.join("bus"))?;
    proxy._runtime = Some(runtime);
    Ok(proxy)
}

pub struct DbusProxy {
    child: std::process::Child,
    socket: PathBuf,
    owned_socket: Option<ProxySocketIdentity>,
    lifetime: UnixStream,
    _runtime: Option<ProxyRuntime>,
}

impl DbusProxy {
    pub fn socket(&self) -> &Path {
        &self.socket
    }
}

impl Drop for DbusProxy {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        remove_owned_proxy_socket(&self.socket, self.owned_socket);
    }
}

/// Starts a filtered session bus proxy: only the desktop portals and
/// notifications are reachable from inside the sandbox.
pub fn start_dbus_proxy(host_addr: &str, socket: &Path) -> Result<DbusProxy, Failure> {
    // The proxy also unlinks an existing path on startup. Refuse to give it
    // an occupied filename: it may be an app setting or retained profile data.
    match fs::symlink_metadata(socket) {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Ok(_) => {
            return Err(Failure::EnvUnsupported {
                missing: format!("D-Bus proxy path already exists: {}", socket.display()),
                fix: "close this profile; inspect and move the existing entry aside only if you own it, then retry".into(),
            });
        }
        Err(error) => {
            return Err(Failure::EnvUnsupported {
                missing: format!(
                    "cannot inspect D-Bus proxy path {}: {error}",
                    socket.display()
                ),
                fix: "check the profile directory permissions and retry".into(),
            });
        }
    }
    let Some(proxy) = find_executable_on_path("xdg-dbus-proxy") else {
        return Err(Failure::EnvUnsupported {
            missing: "xdg-dbus-proxy is required for a filtered session bus".into(),
            fix: "install xdg-dbus-proxy (Debian/Ubuntu: sudo apt install xdg-dbus-proxy)".into(),
        });
    };
    let probe_error = |missing| Failure::EnvUnsupported {
        missing,
        fix: "check DBUS_SESSION_BUS_ADDRESS and xdg-dbus-proxy".into(),
    };
    let (lifetime, sync) = UnixStream::pair().map_err(|error| {
        probe_error(format!(
            "could not open D-Bus proxy lifecycle channel: {error}"
        ))
    })?;
    lifetime
        .set_read_timeout(Some(Duration::from_secs(5)))
        .map_err(|error| {
            probe_error(format!(
                "could not set D-Bus proxy readiness timeout: {error}"
            ))
        })?;
    // Upstream's bidirectional --fd writes a byte after binding all proxies
    // and stops on peer close, even if Separately exits without running Drop.
    let mut cmd = Command::new(&proxy);
    cmd.stdin(Stdio::from(OwnedFd::from(sync)))
        .arg("--fd=0")
        .arg(host_addr)
        .arg(socket)
        .arg("--filter");
    for name in [
        "org.freedesktop.portal.Desktop",
        "org.freedesktop.portal.Documents",
        "org.freedesktop.Notifications",
    ] {
        cmd.arg(format!("--talk={name}"));
    }
    let child = cmd.spawn().map_err(|e| Failure::EnvUnsupported {
        missing: format!("could not start xdg-dbus-proxy: {e}"),
        fix: "check that xdg-dbus-proxy is executable".into(),
    })?;
    // Drop the Command's copy of the child end before reading readiness.
    drop(cmd);
    let mut proxy = DbusProxy {
        child,
        socket: socket.to_path_buf(),
        owned_socket: None,
        lifetime,
        _runtime: None,
    };
    let mut ready = [0];
    proxy
        .lifetime
        .read_exact(&mut ready)
        .map_err(|error| probe_error(format!("D-Bus proxy did not report readiness: {error}")))?;
    proxy.owned_socket = socket_identity(socket);
    if ready[0] != b'x' || proxy.owned_socket.is_none() {
        return Err(probe_error(
            "D-Bus proxy did not create its expected socket".into(),
        ));
    }
    if let Some(status) = proxy
        .child
        .try_wait()
        .map_err(|error| probe_error(format!("could not check D-Bus proxy readiness: {error}")))?
    {
        return Err(probe_error(format!(
            "D-Bus proxy exited before launch: {status}"
        )));
    }
    Ok(proxy)
}

pub fn doctor_checks(lines: &mut Vec<String>) -> bool {
    let mut missing = false;
    if let Some(p) = find_executable_on_path("bwrap") {
        lines.push(format!("ok   bwrap: {}", p.display()));
        let ok = Command::new(&p)
            .args(["--ro-bind", "/", "/", "--", "/bin/true"])
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        if ok {
            lines.push("ok   bwrap probe: sandbox works".to_string());
        } else {
            missing = true;
            lines.push(
                "fail bwrap probe: sandbox failed (hint: enable unprivileged user namespaces)"
                    .to_string(),
            );
        }
    } else {
        missing = true;
        lines.push("fail bwrap: not found on PATH (hint: install bubblewrap)".to_string());
    }
    if let Some(p) = find_executable_on_path("xdg-dbus-proxy") {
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

pub fn run_tray(base: &Path) -> Result<(), Failure> {
    super::linux_tray::run(base)
}

#[cfg(test)]
mod proxy_socket_tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn proxy_start_refuses_any_existing_entry_and_cleanup_preserves_non_sockets() {
        let root =
            std::env::temp_dir().join(format!("separately-proxy-entry-{}", std::process::id()));
        fs::create_dir(&root).unwrap();
        let ordinary = root.join("notes");
        let dangling = root.join("dangling");
        let directory = root.join("nested");
        let unrelated = root.join("not-created");
        fs::write(&ordinary, b"preserve these bytes").unwrap();
        symlink(&unrelated, &dangling).unwrap();
        fs::create_dir(&directory).unwrap();

        for path in [&ordinary, &dangling, &directory] {
            let result = start_dbus_proxy("unix:path=/unused-separately-test", path);
            assert!(matches!(
                result,
                Err(Failure::EnvUnsupported { missing, .. }) if missing.contains("already exists")
            ));
            let metadata = fs::symlink_metadata(path).unwrap();
            remove_owned_proxy_socket(
                path,
                Some(ProxySocketIdentity(
                    metadata.dev(),
                    metadata.ino(),
                    metadata.ctime(),
                    metadata.ctime_nsec(),
                )),
            );
            assert!(fs::symlink_metadata(path).is_ok());
        }
        assert_eq!(fs::read(&ordinary).unwrap(), b"preserve these bytes");
        assert_eq!(fs::read_link(&dangling).unwrap(), unrelated);
        assert!(directory.is_dir());
        fs::remove_dir_all(root).unwrap();
    }
    #[test]
    fn runtime_uses_fresh_private_directories_and_removes_only_empty_ones() {
        let first = ProxyRuntime::create(Path::new("/tmp")).unwrap();
        let second = ProxyRuntime::create(Path::new("/tmp")).unwrap();
        assert_ne!(first.dir, second.dir);
        for runtime in [&first, &second] {
            let metadata = fs::symlink_metadata(&runtime.dir).unwrap();
            assert_eq!(metadata.permissions().mode() & 0o777, 0o700);
        }
        let retained = first.dir.join("keep");
        fs::write(&retained, b"retained").unwrap();
        let empty = second.dir.clone();
        drop(second);
        assert!(!empty.exists());
        drop(first);
        assert_eq!(fs::read(&retained).unwrap(), b"retained");
        fs::remove_file(&retained).unwrap();
        fs::remove_dir(retained.parent().unwrap()).unwrap();
    }

    #[test]
    fn native_proxy_owns_its_lifetime_and_removes_its_runtime() {
        use std::os::unix::net::UnixListener;
        use std::time::Instant;

        let control = ProxyRuntime::create(Path::new("/tmp")).unwrap();
        let control_path = control.dir.join("control");
        match UnixListener::bind(&control_path) {
            Ok(listener) => {
                drop(listener);
                fs::remove_file(control_path).unwrap();
            }
            Err(error)
                if std::env::var_os("CI").is_none()
                    && error.kind() == io::ErrorKind::PermissionDenied =>
            {
                // Some local runtimes forbid creating AF_UNIX listeners.
                return;
            }
            Err(error) => panic!("native D-Bus socket test is unavailable: {error}"),
        }
        let addr = format!("unix:path={}", control.dir.join("unused").display());
        let mut proxy = start_private_dbus_proxy(&addr).expect("real xdg-dbus-proxy readiness");
        let socket = proxy.socket().to_path_buf();
        assert!(socket_identity(&socket).is_some());
        let (next, opposite) = UnixStream::pair().unwrap();
        let prior = std::mem::replace(&mut proxy.lifetime, next);
        drop(prior); // simulate the launcher closing its end without kill/Drop
        let start = Instant::now();
        let status = loop {
            if let Some(status) = proxy.child.try_wait().unwrap() {
                break status;
            }
            assert!(
                start.elapsed() < Duration::from_secs(5),
                "proxy outlived its owner"
            );
            std::thread::sleep(Duration::from_millis(25));
        };
        assert!(status.success(), "proxy did not stop normally: {status}");
        drop(opposite);
        drop(proxy);
        assert!(
            !socket.parent().unwrap().exists(),
            "runtime cleanup left an entry"
        );
    }
}
