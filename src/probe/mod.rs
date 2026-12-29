mod emit;
mod fingerprint;
mod ladder;
#[cfg(target_os = "linux")]
mod os_linux;
#[cfg(target_os = "macos")]
mod os_macos;
#[cfg(target_os = "windows")]
mod os_windows;
mod output;
mod report;
mod verify;

use crate::Failure;

pub use emit::{
    derive_recipe_id, render_recipe, render_recipe_verified, validate_recipe_id,
    write_recipe_atomic,
};
pub use fingerprint::{probe_path, CandidateStrategy, Confidence, Framework, ProbeFingerprint};
pub use ladder::{run_ladder, LadderResult};
pub use output::check_probe_outputs;
pub use report::{render_report, write_report_atomic, ProgressStream, ReportData};
pub use verify::{
    verify_candidate, LeakEntry, VerifyAttempt, DEFAULT_PROBE_TIMEOUT_SECS, STABILIZATION_MILLIS,
};

#[cfg(target_os = "linux")]
pub fn probe_preflight() -> Result<(), Failure> {
    os_linux::preflight()
}

#[cfg(target_os = "macos")]
pub fn probe_preflight() -> Result<(), Failure> {
    os_macos::preflight()
}

#[cfg(target_os = "windows")]
pub fn probe_preflight() -> Result<(), Failure> {
    os_windows::preflight()
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub fn probe_preflight() -> Result<(), Failure> {
    Ok(())
}

#[cfg(target_os = "linux")]
pub fn doctor_probe_env(lines: &mut Vec<String>) -> bool {
    os_linux::doctor_probe_env(lines)
}

#[cfg(target_os = "macos")]
pub fn doctor_probe_env(lines: &mut Vec<String>) -> bool {
    os_macos::doctor_probe_env(lines)
}

#[cfg(target_os = "windows")]
pub fn doctor_probe_env(lines: &mut Vec<String>) -> bool {
    os_windows::doctor_probe_env(lines)
}

#[cfg(not(any(target_os = "linux", target_os = "macos", target_os = "windows")))]
pub fn doctor_probe_env(lines: &mut Vec<String>) -> bool {
    lines.push("warn probe env: unsupported platform".into());
    false
}
