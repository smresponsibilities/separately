use crate::{macos_plist, Failure, Recipe};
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

pub fn resolve(recipe: &Recipe) -> (Option<PathBuf>, Vec<PathBuf>) {
    let mut checked = vec![];
    for candidate in recipe.executables.get("macos").into_iter().flatten() {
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
    dir.join(format!("{} ({}).app", recipe.name, profile))
}

pub fn write_launcher(
    dir: &Path,
    recipe: &Recipe,
    profile: &str,
    _icon: &Path,
) -> std::io::Result<PathBuf> {
    let app = launcher_path(dir, recipe, profile);
    fs::create_dir_all(app.join("Contents/MacOS"))?;
    fs::write(
        app.join("Contents/Info.plist"),
        macos_plist(recipe, profile),
    )?;
    fs::write(
        app.join("Contents/MacOS/launch"),
        format!("#!/bin/sh\nexec separately run {} {}\n", recipe.id, profile),
    )?;
    Ok(app)
}

pub fn doctor_checks(lines: &mut Vec<String>) -> bool {
    if Path::new("/Applications").is_dir() {
        lines.push("ok   bundles: /Applications is present".to_string());
    } else {
        lines.push(
            "warn bundles: /Applications is not readable; wrapper apps live in the profile directory"
                .to_string(),
        );
    }
    false
}

pub fn remove_launcher(dir: &Path, recipe: &Recipe, profile: &str) {
    let _ = fs::remove_dir_all(launcher_path(dir, recipe, profile));
}

pub fn preflight() -> Result<(), Failure> {
    Ok(())
}

pub fn bwrap_plan(
    _recipe: &Recipe,
    _data_dir: &Path,
    _home: &Path,
    _exe: &str,
    _args: Vec<String>,
    _extra_binds: Vec<PathBuf>,
) -> Vec<String> {
    Vec::new()
}
