use crate::{Failure, Recipe};
use std::path::{Path, PathBuf};

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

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

pub fn write_launcher(
    dir: &Path,
    recipe: &Recipe,
    profile: &str,
    icon: &Path,
) -> std::io::Result<PathBuf> {
    host::write_launcher(dir, recipe, profile, icon)
}

pub fn remove_launcher(dir: &Path, recipe: &Recipe, profile: &str) {
    host::remove_launcher(dir, recipe, profile);
}

/// Post-commit registration (an AppUserModelId key on Windows).
pub fn after_commit(dir: &Path, recipe: &Recipe, profile: &str) -> Result<(), Failure> {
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

/// The bubblewrap argv for this profile (empty outside Linux). Linked files
/// recorded by `link` under a masked tree are bound back in as single files.
pub fn bwrap_plan(
    recipe: &Recipe,
    data_dir: &Path,
    home: &Path,
    exe: &str,
    child_args: Vec<String>,
    extra_binds: Vec<PathBuf>,
) -> Vec<String> {
    host::bwrap_plan(recipe, data_dir, home, exe, child_args, extra_binds)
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
}
