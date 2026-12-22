use crate::{desktop_entry, Failure, Recipe};
use std::fs;
use std::path::{Path, PathBuf};

pub struct JobState;

pub fn job_new() -> Result<JobState, Failure> {
    Ok(JobState)
}

pub fn job_assign(_state: &JobState, _pid: u32) -> Result<(), Failure> {
    Ok(())
}

pub fn job_wait(_state: &JobState) {}

fn find_on_path(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
}

pub fn resolve(recipe: &Recipe) -> (Option<PathBuf>, Vec<PathBuf>) {
    let mut checked = vec![];
    for candidate in recipe.executables.get("linux").into_iter().flatten() {
        let p = PathBuf::from(candidate);
        if p.is_absolute() {
            checked.push(p.clone());
            if p.is_file() {
                return (Some(p), checked);
            }
        } else if let Some(paths) = std::env::var_os("PATH") {
            for dir in std::env::split_paths(&paths) {
                let full = dir.join(&p);
                checked.push(full.clone());
                if full.is_file() {
                    return (Some(full), checked);
                }
            }
        }
    }
    (None, checked)
}

pub fn launcher_path(dir: &Path, recipe: &Recipe, profile: &str) -> PathBuf {
    dir.join(format!("separately-{}-{}.desktop", recipe.id, profile))
}

pub fn write_launcher(
    dir: &Path,
    recipe: &Recipe,
    profile: &str,
    icon: &Path,
) -> std::io::Result<PathBuf> {
    let p = launcher_path(dir, recipe, profile);
    fs::write(&p, desktop_entry(recipe, profile, icon))?;
    Ok(p)
}

pub fn doctor_checks(lines: &mut Vec<String>) -> bool {
    let mut missing = false;
    if let Some(p) = find_on_path("bwrap") {
        lines.push(format!("ok   bwrap: {}", p.display()));
    } else {
        missing = true;
        lines.push("fail bwrap: not found on PATH (hint: install bubblewrap)".to_string());
    }
    if let Some(p) = find_on_path("xdg-dbus-proxy") {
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
