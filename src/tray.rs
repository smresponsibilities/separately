use crate::{
    add_profile, builtin_recipes, launch_profile, load_store, locked_pids, profile_dir,
    remove_profile, Failure, RunOptions, Status,
};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

/// One action the tray can take. Every action maps to the same core function
/// the CLI uses, never to a second launch or store implementation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayAction {
    Launch { app: String, profile: String },
    Purge { app: String, profile: String },
    Create { app: String, profile: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrayMenuItem {
    Header(String),
    Separator,
    Action {
        label: String,
        action: TrayAction,
        enabled: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct TrayMenu {
    pub items: Vec<TrayMenuItem>,
}

/// Human-readable byte count with a stable decimal point.
pub fn format_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = KIB * 1024.0;
    const GIB: f64 = MIB * 1024.0;
    let b = bytes as f64;
    if bytes < 1024 {
        format!("{bytes} B")
    } else if b < MIB {
        format!("{:.1} KiB", b / KIB)
    } else if b < GIB {
        format!("{:.1} MiB", b / MIB)
    } else {
        format!("{:.1} GiB", b / GIB)
    }
}

/// Size of the regular files under a profile directory. Symlinks are not
/// followed, so a linked host file outside the managed root is not counted.
pub fn disk_usage(path: &Path) -> u64 {
    let mut total = 0u64;
    let mut stack = vec![path.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(md) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if md.file_type().is_symlink() {
                continue;
            }
            if md.is_dir() {
                stack.push(entry.path());
            } else if md.is_file() {
                total = total.saturating_add(md.len());
            }
        }
    }
    total
}

fn next_profile_slug(existing: &BTreeSet<(String, String)>, app: &str) -> String {
    let taken = |name: &str| existing.contains(&(app.to_string(), name.to_string()));
    for candidate in ["work", "home"] {
        if !taken(candidate) {
            return candidate.to_string();
        }
    }
    let mut n = 2u32;
    loop {
        let candidate = format!("profile-{n}");
        if !taken(&candidate) {
            return candidate;
        }
        n += 1;
    }
}

/// The current tray menu: every profile with its disk usage and live state,
/// plus one quick-create entry per supported app. Native tray backends render
/// this exact model, so all three platforms expose the same actions.
pub fn tray_menu(base: &Path) -> Result<TrayMenu, Failure> {
    let entries = load_store(base)?;
    let recipes = builtin_recipes();
    let mut items = vec![TrayMenuItem::Header("Separately".into())];
    if entries.is_empty() {
        items.push(TrayMenuItem::Header("No profiles yet".into()));
    }
    for (app_id, profile) in entries.keys() {
        let app_name = recipes
            .iter()
            .find(|r| r.id == *app_id)
            .map(|r| r.name.clone())
            .unwrap_or_else(|| app_id.clone());
        let running = !locked_pids(base, app_id, profile).is_empty();
        let usage = format_bytes(disk_usage(&profile_dir(base, app_id, profile)));
        let state = if running { "running" } else { "stopped" };
        items.push(TrayMenuItem::Header(format!(
            "{app_name} / {profile} - {usage} - {state}"
        )));
        items.push(TrayMenuItem::Action {
            label: format!("Launch {app_name} ({profile})"),
            action: TrayAction::Launch {
                app: app_id.clone(),
                profile: profile.clone(),
            },
            enabled: !running,
        });
        items.push(TrayMenuItem::Action {
            label: format!("Purge {app_name} ({profile})"),
            action: TrayAction::Purge {
                app: app_id.clone(),
                profile: profile.clone(),
            },
            enabled: !running,
        });
    }
    items.push(TrayMenuItem::Separator);
    items.push(TrayMenuItem::Header("Create profile".into()));
    let existing: BTreeSet<(String, String)> = entries.keys().cloned().collect();
    for recipe in recipes.iter().filter(|r| r.status != Status::Unsupported) {
        let profile = next_profile_slug(&existing, &recipe.id);
        items.push(TrayMenuItem::Action {
            label: format!("Create {} profile '{profile}'", recipe.name),
            action: TrayAction::Create {
                app: recipe.id.clone(),
                profile,
            },
            enabled: true,
        });
    }
    Ok(TrayMenu { items })
}

/// Runs one tray action through the core API with optional launch settings.
pub fn execute_tray_action_with(
    base: &Path,
    action: &TrayAction,
    opts: &RunOptions,
    notify: &mut dyn FnMut(&str),
) -> Result<(), Failure> {
    match action {
        TrayAction::Launch { app, profile } => {
            launch_profile(base, app, profile, opts, notify).map(|_| ())
        }
        TrayAction::Purge { app, profile } => remove_profile(base, app, profile, true),
        TrayAction::Create { app, profile } => {
            add_profile(base, app, profile, None, None).map(|_| ())
        }
    }
}

/// Runs one tray action with the default launch options.
pub fn execute_tray_action(base: &Path, action: &TrayAction) -> Result<(), Failure> {
    let mut no_warning = |_line: &str| {};
    execute_tray_action_with(base, action, &RunOptions::default(), &mut no_warning)
}

/// Starts the native tray on the current OS. It blocks until Quit is chosen
/// (or the session ends) and returns a typed failure if no tray host exists.
pub fn run_tray(base: &Path) -> Result<(), Failure> {
    let _ = tray_menu(base)?;
    crate::platform::run_tray(base)
}
