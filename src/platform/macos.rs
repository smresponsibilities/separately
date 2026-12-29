use crate::{Failure, Recipe};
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

pub fn watch_windows(_state: &JobState, _aumid: &str, _icon: &Path) -> Option<super::WindowWatch> {
    None
}

pub fn resolve(recipe: &Recipe) -> (Option<PathBuf>, Vec<PathBuf>) {
    let user_apps = std::env::var_os("HOME").map(|h| PathBuf::from(h).join("Applications"));
    super::macos_resolver::resolve_in(
        recipe,
        user_apps.as_deref(),
        std::env::var_os("PATH").as_deref(),
        |p| p.is_file(),
    )
}

/// The Mac App Store sandbox guard: a bundle carrying Contents/_MASReceipt
/// keeps its data in a container that ignores an isolated data dir.
pub fn check_supported(target: &Path) -> Result<(), Failure> {
    let mut cur = target.parent();
    while let Some(dir) = cur {
        if dir.extension().map(|e| e == "app").unwrap_or(false) {
            if dir
                .join("Contents")
                .join("_MASReceipt")
                .join("receipt")
                .exists()
            {
                return Err(Failure::AppUnsupported {
                    app: recipe_name(dir),
                    reason: "Mac App Store sandboxed app (Contents/_MASReceipt/receipt): its container ignores an isolated data dir".into(),
                });
            }
            return Ok(());
        }
        cur = dir.parent();
    }
    Ok(())
}

fn recipe_name(dir: &Path) -> String {
    dir.file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "app".into())
}

pub fn apps_dir() -> PathBuf {
    if let Ok(d) = std::env::var("SEPARATELY_APPS_DIR") {
        return PathBuf::from(d);
    }
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()))
        .join("Applications")
        .join("Separately")
}

pub fn launcher_path(base: &Path, dir: &Path, app: &str, profile: &str) -> Option<PathBuf> {
    super::macos_wrapper::Wrapper::new(base, app, profile)
        .ok()?
        .registered_path(dir)
        .ok()
}

pub fn remove_launcher(base: &Path, dir: &Path, app: &str, profile: &str) {
    if let Ok(wrapper) = super::macos_wrapper::Wrapper::new(base, app, profile) {
        wrapper.remove(dir);
    }
}

pub fn removal_preview(base: &Path, dir: &Path, app: &str, profile: &str) -> Vec<String> {
    launcher_path(base, dir, app, profile)
        .map(|path| vec![format!("wrapper: {}", path.display())])
        .unwrap_or_default()
}

pub fn after_commit(
    base: &Path,
    dir: &Path,
    recipe: &Recipe,
    profile: &str,
) -> Result<(), Failure> {
    let result = (|| {
        let wrapper = super::macos_wrapper::Wrapper::new(base, &recipe.id, profile)?;
        wrapper.install(
            dir,
            &apps_dir(),
            &recipe.name,
            &std::env::current_exe()?,
            &std::path::absolute(crate::local_recipes_dir())?,
            &fs::read(dir.join("icon.icns"))?,
        )
    })();
    result
        .map(|_| ())
        .map_err(|error| Failure::PartialSetupRolledBack {
            step: "macOS wrapper registration".into(),
            source: error.to_string(),
        })
}

pub fn refresh_wrapper(
    base: &Path,
    dir: &Path,
    recipe: &Recipe,
    profile: &str,
    badge: [u8; 3],
) -> Result<PathBuf, Failure> {
    let result = (|| {
        let wrapper = super::macos_wrapper::Wrapper::new(base, &recipe.id, profile)?;
        wrapper.refresh(
            dir,
            &apps_dir(),
            &recipe.name,
            &std::env::current_exe()?,
            &std::path::absolute(crate::local_recipes_dir())?,
            &crate::badged_icns(badge),
        )
    })();
    result.map_err(|error| Failure::PartialSetupRolledBack {
        step: "macOS wrapper refresh".into(),
        source: error.to_string(),
    })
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
    _env: Vec<(String, String)>,
) -> (Vec<String>, Option<usize>) {
    (Vec::new(), None)
}

pub fn doctor_checks(lines: &mut Vec<String>) -> bool {
    if Path::new("/Applications").is_dir() {
        lines.push("ok   bundles: /Applications is present".to_string());
    } else {
        lines.push(
            "warn bundles: /Applications is not readable; wrapper apps live in ~/Applications/Separately"
                .to_string(),
        );
    }
    false
}

pub fn run_tray(base: &Path) -> Result<(), Failure> {
    super::macos_tray::run(base)
}
