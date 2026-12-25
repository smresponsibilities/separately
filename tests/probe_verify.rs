mod common;

use separately::*;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::time::SystemTime;

fn host_dirs() -> Vec<PathBuf> {
    let mut dirs: Vec<PathBuf> = ["HOME", "USERPROFILE", "APPDATA"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .map(PathBuf::from)
        .filter(|path| path.is_dir())
        .collect();
    dirs.sort();
    dirs.dedup();
    dirs
}

fn host_mtimes(dirs: &[PathBuf]) -> Vec<Option<SystemTime>> {
    dirs.iter()
        .map(|dir| {
            std::fs::metadata(dir)
                .ok()
                .and_then(|metadata| metadata.modified().ok())
        })
        .collect()
}

fn probe_canary(extra_args: &[&str], envs: &[(&str, &str)]) -> Output {
    let canary = common::canary_app();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_separately"));
    cmd.arg("probe").arg(&canary).arg("--verify");
    cmd.args(extra_args);
    if cfg!(target_os = "linux") {
        let display_set = std::env::var("DISPLAY")
            .map(|value| !value.is_empty())
            .unwrap_or(false)
            || std::env::var("WAYLAND_DISPLAY")
                .map(|value| !value.is_empty())
                .unwrap_or(false);
        if !display_set {
            cmd.env("DISPLAY", ":99");
        }
    }
    for (key, value) in envs {
        cmd.env(key, value);
    }
    cmd.output().unwrap()
}

#[test]
fn normal_canary_passes_and_leaves_host_mtimes_untouched() {
    let dirs = host_dirs();
    let before = host_mtimes(&dirs);
    let output = probe_canary(&[], &[]);
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(0), "{stdout}\n{stderr}");
    for phase in ["phase 1/4:", "phase 2/4:", "phase 3/4:", "phase 4/4:"] {
        assert!(stderr.contains(phase), "{stderr}");
    }
    assert!(
        stderr.contains("decoy_home diff (0 leaked paths)"),
        "{stderr}"
    );
    let recipe = parse_recipe(&stdout).expect("emitted recipe parses");
    assert_eq!(recipe.verification.tier, VerificationTier::Untested);
    assert!(recipe.shareable_paths.is_empty());
    assert_eq!(before, host_mtimes(&dirs), "probe touched host home dirs");
}

#[test]
fn leak_home_canary_exits_22_and_lists_the_path() {
    let dirs = host_dirs();
    let before = host_mtimes(&dirs);
    let output = probe_canary(&[], &[("CANARY_LEAK_HOME", ".secret/token")]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(22),
        "{}\n{stderr}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(stderr.contains("error[PROBE_LEAK_DETECTED]"), "{stderr}");
    assert!(
        stderr.contains("LEAKED PATHS (outside profile_dir):"),
        "{stderr}"
    );
    assert!(stderr.contains(".secret/token"), "{stderr}");
    assert!(stderr.contains("bytes)"), "{stderr}");
    assert_eq!(before, host_mtimes(&dirs), "probe touched host home dirs");
}

#[test]
fn collapse_second_canary_exits_23() {
    let dirs = host_dirs();
    let before = host_mtimes(&dirs);
    let output = probe_canary(&[], &[("CANARY_COLLAPSE_SECOND", "1")]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(23),
        "{}\n{stderr}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        stderr.contains("error[PROBE_SINGLE_INSTANCE_COLLAPSE]"),
        "{stderr}"
    );
    assert!(stderr.contains("probe-b exited early"), "{stderr}");
    assert!(stderr.contains("while probe-a remained alive"), "{stderr}");
    assert!(
        stderr.contains("single-instance lock collapsed"),
        "{stderr}"
    );
    assert_eq!(before, host_mtimes(&dirs), "probe touched host home dirs");
}

#[test]
fn no_write_canary_exits_24() {
    let dirs = host_dirs();
    let before = host_mtimes(&dirs);
    let output = probe_canary(&["--timeout", "3"], &[("CANARY_NO_WRITE", "1")]);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(24),
        "{}\n{stderr}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(stderr.contains("error[PROBE_INCONCLUSIVE]"), "{stderr}");
    assert!(
        stderr.contains("no files written to profile_dir within 3s"),
        "{stderr}"
    );
    assert_eq!(before, host_mtimes(&dirs), "probe touched host home dirs");
}
