use crate::{Failure, Recipe};
use std::fs;
use std::os::unix::fs::PermissionsExt;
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

fn leaf(exe: &str) -> String {
    Path::new(exe)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| exe.to_string())
}

pub fn resolve(recipe: &Recipe) -> (Option<PathBuf>, Vec<PathBuf>) {
    let mut checked = vec![];
    let mut probe = |p: PathBuf| -> Option<PathBuf> {
        checked.push(p.clone());
        if p.is_file() {
            Some(p)
        } else {
            None
        }
    };
    let exes: Vec<String> = recipe.executables.get("macos").cloned().unwrap_or_default();
    for pattern in recipe.detect.get("macos").into_iter().flatten() {
        let base = PathBuf::from(pattern);
        if base.extension().map(|e| e == "app").unwrap_or(false) {
            for exe in &exes {
                let candidate = base.join("Contents").join("MacOS").join(leaf(exe));
                if let Some(hit) = probe(candidate) {
                    return (Some(hit), checked);
                }
            }
            continue;
        }
        if base.extension().is_some() {
            if let Some(hit) = probe(base) {
                return (Some(hit), checked);
            }
            continue;
        }
        for exe in &exes {
            let candidate = base.join("Contents").join("MacOS").join(leaf(exe));
            if let Some(hit) = probe(candidate) {
                return (Some(hit), checked);
            }
        }
    }
    for exe in &exes {
        if let Some(hit) = probe(PathBuf::from(exe)) {
            return (Some(hit), checked);
        }
    }
    let mut roots = vec![PathBuf::from("/Applications")];
    if let Ok(home) = std::env::var("HOME") {
        roots.push(PathBuf::from(home).join("Applications"));
    }
    for root in roots {
        let app = root.join(format!("{}.app", recipe.name));
        for exe in &exes {
            if let Some(hit) = probe(app.join("Contents").join("MacOS").join(leaf(exe))) {
                return (Some(hit), checked);
            }
        }
    }
    if let Some(paths) = std::env::var_os("PATH") {
        for exe in &exes {
            for dir in std::env::split_paths(&paths) {
                if let Some(hit) = probe(dir.join(leaf(exe))) {
                    return (Some(hit), checked);
                }
            }
        }
    }
    (None, checked)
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

pub fn launcher_path(_dir: &Path, recipe: &Recipe, profile: &str) -> PathBuf {
    apps_dir().join(format!("{} ({}).app", recipe.name, profile))
}

fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

fn plist(recipe: &Recipe, profile: &str) -> String {
    format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict><key>CFBundleName</key><string>{} ({})</string><key>CFBundleIdentifier</key><string>com.smresponsibilities.separately.{}.{}</string><key>CFBundleExecutable</key><string>launcher</string><key>CFBundleIconFile</key><string>icon</string><key>CFBundlePackageType</key><string>APPL</string></dict></plist>\n",
        recipe.name, profile, recipe.id, profile)
}

pub fn write_launcher(
    _dir: &Path,
    recipe: &Recipe,
    profile: &str,
    _icon: &Path,
) -> std::io::Result<PathBuf> {
    let app = launcher_path(_dir, recipe, profile);
    let contents = app.join("Contents");
    fs::create_dir_all(contents.join("MacOS"))?;
    fs::create_dir_all(contents.join("Resources"))?;
    fs::write(contents.join("Info.plist"), plist(recipe, profile))?;
    let launcher = contents.join("MacOS").join("launcher");
    let exe = std::env::current_exe()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "separately".to_string());
    fs::write(
        &launcher,
        format!(
            "#!/bin/sh\nexe={}\nif [ ! -x \"$exe\" ]; then\n  exe=$(command -v separately) || exit 127\nfi\nexec \"$exe\" run {} {}\n",
            sh_quote(&exe),
            sh_quote(&recipe.id),
            sh_quote(profile)
        ),
    )?;
    fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755))?;
    Ok(app)
}

pub fn remove_launcher(_dir: &Path, recipe: &Recipe, profile: &str) {
    let _ = fs::remove_dir_all(launcher_path(_dir, recipe, profile));
}

pub fn after_commit(_dir: &Path, _recipe: &Recipe, _profile: &str) -> Result<(), Failure> {
    Ok(())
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
) -> Vec<String> {
    Vec::new()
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
