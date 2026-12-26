use crate::{Failure, Recipe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "linux")]
mod linux_tray;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(any(target_os = "macos", all(test, unix)))]
mod macos_resolver;
#[cfg(target_os = "macos")]
mod macos_tray;
#[cfg(any(target_os = "macos", all(test, unix)))]
mod macos_wrapper;
#[cfg(target_os = "windows")]
mod windows;
#[cfg(target_os = "windows")]
mod windows_tray;

#[cfg(target_os = "linux")]
use linux as host;
#[cfg(target_os = "macos")]
use macos as host;
#[cfg(target_os = "windows")]
use windows as host;

pub fn doctor_checks(lines: &mut Vec<String>) -> bool {
    host::doctor_checks(lines)
}

/// Resolves the app binary for this OS: the found path, and every location
/// that was checked on the way.
pub fn resolve(recipe: &Recipe) -> (Option<PathBuf>, Vec<PathBuf>) {
    host::resolve(recipe)
}

/// Where the macOS wrapper `.app` for this profile lives.
#[cfg(target_os = "macos")]
pub fn launcher_path(base: &Path, dir: &Path, recipe: &Recipe, profile: &str) -> Option<PathBuf> {
    host::launcher_path(base, dir, recipe, profile)
}

#[cfg(target_os = "macos")]
pub fn refresh_wrapper(
    base: &Path,
    dir: &Path,
    recipe: &Recipe,
    profile: &str,
    badge: [u8; 3],
) -> Result<PathBuf, Failure> {
    host::refresh_wrapper(base, dir, recipe, profile, badge)
}

#[cfg(not(target_os = "macos"))]
pub fn write_launcher(
    dir: &Path,
    recipe: &Recipe,
    profile: &str,
    icon: &Path,
) -> std::io::Result<PathBuf> {
    host::write_launcher(dir, recipe, profile, icon)
}

pub fn remove_launcher(_base: &Path, dir: &Path, recipe: &Recipe, profile: &str) {
    #[cfg(target_os = "macos")]
    host::remove_launcher(_base, dir, recipe, profile);
    #[cfg(not(target_os = "macos"))]
    host::remove_launcher(dir, recipe, profile);
}

/// Post-commit registration (an AppUserModelId key on Windows).
pub fn after_commit(
    _base: &Path,
    dir: &Path,
    recipe: &Recipe,
    profile: &str,
) -> Result<(), Failure> {
    #[cfg(target_os = "macos")]
    return host::after_commit(_base, dir, recipe, profile);
    #[cfg(not(target_os = "macos"))]
    host::after_commit(dir, recipe, profile)
}

/// The platform's own refusal (a Mac App Store sandboxed bundle).
pub fn check_supported(target: &Path) -> Result<(), Failure> {
    host::check_supported(target)
}

/// Fail-closed sandbox preflight (a no-op outside Linux).
pub fn preflight_sandbox() -> Result<(), Failure> {
    host::preflight()
}

/// Starts the native tray UI for this OS (blocks until Quit).
pub fn run_tray(base: &Path) -> Result<(), Failure> {
    host::run_tray(base)
}

/// The bubblewrap argv for this profile (empty outside Linux). Linked files
/// recorded by `link` under a masked tree are bound back in as single files.
pub fn bwrap_plan(
    recipe: &Recipe,
    data_dir: &Path,
    home: &Path,
    exe: &str,
    child_args: Vec<String>,
    extra_binds: Vec<PathBuf>,
    env: Vec<(String, String)>,
) -> Vec<String> {
    host::bwrap_plan(recipe, data_dir, home, exe, child_args, extra_binds, env)
}

#[cfg(target_os = "linux")]
pub use linux::{sandbox_args, start_dbus_proxy, DbusProxy, SandboxInputs};

/// A process-tree tracker (a Windows job object; a no-op elsewhere).
pub struct Job {
    state: host::JobState,
}

impl Job {
    pub fn new() -> Result<Job, Failure> {
        host::job_new().map(|state| Job { state })
    }

    pub fn assign(&self, pid: u32) -> Result<(), Failure> {
        host::job_assign(&self.state, pid)
    }

    pub fn wait_empty(&self) {
        host::job_wait(&self.state);
    }

    /// Starts the in-process window stamper for this job (Windows only).
    pub fn watch_windows(&self, aumid: &str, icon: &Path) -> Option<WindowWatch> {
        host::watch_windows(&self.state, aumid, icon)
    }
}

/// A running in-process window stamper; `stop` joins it within one poll.
pub struct WindowWatch {
    flag: Arc<AtomicBool>,
    join: Option<JoinHandle<()>>,
}

impl WindowWatch {
    /// Signals the watcher and waits for its thread to finish.
    pub fn stop(mut self) {
        self.flag.store(true, Ordering::Relaxed);
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}
