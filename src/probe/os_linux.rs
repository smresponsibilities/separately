use crate::{platform::find_executable_on_path, Failure};
use std::path::Path;
use std::process::Command;

pub struct SentinelResult {
    pub status: String,
    pub warning: Option<String>,
    pub readable: bool,
}

pub fn preflight() -> Result<(), Failure> {
    let display = std::env::var("DISPLAY")
        .map(|value| !value.is_empty())
        .unwrap_or(false);
    let wayland = std::env::var("WAYLAND_DISPLAY")
        .map(|value| !value.is_empty())
        .unwrap_or(false);
    if display || wayland {
        Ok(())
    } else {
        Err(Failure::EnvUnsupported {
            missing: "no graphical display session: DISPLAY and WAYLAND_DISPLAY are both unset"
                .into(),
            fix: "run under xvfb-run -a dbus-run-session -- separately probe <path> --verify, or from a desktop session".into(),
        })
    }
}

pub fn doctor_probe_env(lines: &mut Vec<String>) -> bool {
    let mut missing = false;
    let display = std::env::var("DISPLAY")
        .map(|value| !value.is_empty())
        .unwrap_or(false);
    let wayland = std::env::var("WAYLAND_DISPLAY")
        .map(|value| !value.is_empty())
        .unwrap_or(false);
    if display || wayland {
        lines.push("ok   probe display: graphical session detected".into());
    } else {
        lines.push(
            "warn probe display: headless (DISPLAY and WAYLAND_DISPLAY unset; use xvfb-run -a)"
                .into(),
        );
    }
    if let Some(bwrap) = find_executable_on_path("bwrap") {
        lines.push(format!("ok   probe bwrap: {}", bwrap.display()));
    } else {
        missing = true;
        lines.push("fail probe bwrap: not found on PATH (hint: install bubblewrap)".to_string());
    }
    if let Some(xvfb) = find_executable_on_path("xvfb-run") {
        lines.push(format!("ok   probe xvfb-run: {}", xvfb.display()));
    } else {
        missing = true;
        lines.push("fail probe xvfb-run: not found on PATH (hint: install xvfb)".to_string());
    }
    missing
}

pub(super) fn probe_bwrap(path: impl AsRef<Path>) -> Command {
    let mut command = Command::new(path.as_ref());
    // Bubblewrap's ordinary bind mounts are nodev. The host /dev bind
    // lets apps see /dev/null, but they cannot open it. A private device
    // tree provides the standard nodes without exposing the host devices.
    command.args(["--ro-bind", "/", "/", "--dev", "/dev", "--proc", "/proc"]);
    command
}

pub fn bwrap_sentinel(decoy_home: &Path) -> SentinelResult {
    let sentinel = decoy_home.join(".ssh").join("probe_sentinel");
    let Some(bwrap) = find_executable_on_path("bwrap") else {
        return SentinelResult {
            status: "skipped".into(),
            warning: Some(
                "linux_bwrap_sentinel: bwrap not found; sandbox sentinel check skipped".into(),
            ),
            readable: false,
        };
    };
    let output = probe_bwrap(bwrap)
        .arg("--tmpfs")
        .arg(decoy_home)
        .args([
            "--",
            "/bin/sh",
            "-c",
            "if [ -e \"$1\" ]; then echo FOUND; else echo ENOENT; fi",
            "probe",
        ])
        .arg(&sentinel)
        .output();
    match output {
        Ok(out) if out.status.success() => {
            let text = String::from_utf8_lossy(&out.stdout);
            if text.contains("ENOENT") {
                SentinelResult {
                    status: "pass".into(),
                    warning: None,
                    readable: false,
                }
            } else if text.contains("FOUND") {
                SentinelResult {
                    status: "fail".into(),
                    warning: Some(
                        "linux_bwrap_sentinel: probe_sentinel was readable inside bwrap".into(),
                    ),
                    readable: true,
                }
            } else {
                SentinelResult {
                    status: "skipped".into(),
                    warning: Some(
                        "linux_bwrap_sentinel: bwrap returned no sentinel verdict".into(),
                    ),
                    readable: false,
                }
            }
        }
        Ok(out) => SentinelResult {
            status: "skipped".into(),
            warning: Some(format!(
                "linux_bwrap_sentinel: bwrap exited {}; sentinel check skipped",
                out.status.code().unwrap_or(-1)
            )),
            readable: false,
        },
        Err(e) => SentinelResult {
            status: "skipped".into(),
            warning: Some(format!(
                "linux_bwrap_sentinel: bwrap could not start ({e}); sentinel check skipped"
            )),
            readable: false,
        },
    }
}

pub fn keyring_warning_from_log(text: &str) -> Option<String> {
    for service in ["org.freedesktop.secrets", "org.kde.kwalletd"] {
        if text.contains(service) {
            return Some(format!(
                "shared_keyring_warning: probe accessed shared keyring service {service}"
            ));
        }
    }
    None
}

pub fn keyring_warning_from_env() -> Option<String> {
    let path = std::env::var("SEPARATELY_PROBE_DBUS_PROXY_LOG").ok()?;
    let text = std::fs::read_to_string(path).ok()?;
    keyring_warning_from_log(&text)
}
