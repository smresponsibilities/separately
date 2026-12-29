use crate::{
    add_profile, config_link, config_unlink, launch_profile, load_store, profile_dir,
    profile_is_running, recipes::all_recipes, remove_profile, Failure, RunOptions, Status,
};
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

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
        if !fs::symlink_metadata(&dir)
            .is_ok_and(|md| md.is_dir() && !config_unlink::redirected(&md))
        {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let Ok(md) = fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if config_unlink::redirected(&md) {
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

fn next_profile_slug(
    base: &Path,
    existing: &BTreeSet<(String, String)>,
    app: &str,
) -> Result<String, Failure> {
    // Catalog removal without purge intentionally retains the old folder.
    // Quick Create must not repeatedly offer that occupied name or touch it.
    let candidates = ["work".to_owned(), "home".to_owned()]
        .into_iter()
        .chain((2..=u32::MAX).map(|n| format!("profile-{n}")));
    for candidate in candidates {
        if !existing.contains(&(app.to_owned(), candidate.clone()))
            && config_unlink::inspect(base, &profile_dir(base, app, &candidate))?.is_none()
        {
            return Ok(candidate);
        }
    }
    Err(config_unlink::refuse(
        &base.join("profiles").join(app),
        "no available profile names",
    ))
}

/// The current tray menu: every profile with its disk usage and live state,
/// plus one quick-create entry per supported app. Native tray backends render
/// this exact model, so all three platforms expose the same actions.
pub fn tray_menu(base: &Path) -> Result<TrayMenu, Failure> {
    let entries = load_store(base)?;
    let recipes = all_recipes()?;
    let mut items = vec![TrayMenuItem::Header("Separately".into())];
    if entries.is_empty() {
        items.push(TrayMenuItem::Header("No profiles yet".into()));
    }
    for (app_id, profile) in entries.keys() {
        let recipe = recipes.iter().find(|r| r.id == *app_id);
        let app_name = recipe.map_or(app_id.as_str(), |r| r.name.as_str());
        let runnable = recipe.is_some_and(|r| r.status != Status::Unsupported);
        let dir = profile_dir(base, app_id, profile);
        let (known, present) = match config_unlink::inspect(base, &dir) {
            Ok(Some(md)) if md.is_dir() && !config_unlink::redirected(&md) => (true, true),
            Ok(None) => (true, false),
            _ => (false, false),
        };
        let activity = if present {
            profile_is_running(base, app_id, profile).ok()
        } else {
            Some(false)
        };
        let ready = present && config_link::verify_data_directory(base, &dir.join("data")).is_ok();
        let usage = if present {
            format_bytes(disk_usage(&dir))
        } else {
            "—".into()
        };
        let state = match (known, present, ready, activity) {
            (_, _, _, Some(true)) => "running",
            (false, _, _, _) => "folder unavailable",
            (true, false, _, _) => "folder missing",
            (true, true, false, _) => "data folder unavailable",
            (_, _, _, None) => "activity unavailable",
            _ => "stopped",
        };
        let recipe_status = if runnable {
            ""
        } else {
            " (recipe unavailable)"
        };
        items.push(TrayMenuItem::Header(format!(
            "{app_name} / {profile} - {usage} - {state}{recipe_status}"
        )));
        items.push(TrayMenuItem::Action {
            label: format!("Launch {app_name} ({profile})"),
            action: TrayAction::Launch {
                app: app_id.clone(),
                profile: profile.clone(),
            },
            enabled: runnable && ready && activity == Some(false),
        });
        items.push(TrayMenuItem::Action {
            label: format!("Purge {app_name} ({profile})"),
            action: TrayAction::Purge {
                app: app_id.clone(),
                profile: profile.clone(),
            },
            enabled: recipe.is_some() && known && activity == Some(false),
        });
    }
    items.push(TrayMenuItem::Separator);
    items.push(TrayMenuItem::Header("Create profile".into()));
    let existing: BTreeSet<(String, String)> = entries.keys().cloned().collect();
    for recipe in recipes.iter().filter(|r| r.status != Status::Unsupported) {
        let Ok(profile) = next_profile_slug(base, &existing, &recipe.id) else {
            items.push(TrayMenuItem::Header(format!(
                "Cannot create {} profile (folder unavailable)",
                recipe.name
            )));
            continue;
        };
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
            let status = launch_profile(base, app, profile, opts, notify)?;
            if status == 0 {
                Ok(())
            } else {
                Err(Failure::EnvUnsupported {
                    missing: format!("{app}/{profile} exited with status {status}"),
                    fix: "run this profile from a terminal to see the app's output".into(),
                })
            }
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

/// Session-local feedback shared by the native menu and its background workers.
#[derive(Clone, Default)]
pub(crate) struct TrayFeedback {
    state: Arc<Mutex<FeedbackState>>,
}

#[derive(Default)]
struct FeedbackState {
    latest: Option<Arc<()>>,
    error: Option<String>,
}

impl TrayFeedback {
    fn lock(&self) -> MutexGuard<'_, FeedbackState> {
        self.state.lock().unwrap_or_else(|err| err.into_inner())
    }

    pub(crate) fn begin(&self) -> Arc<()> {
        let ticket = Arc::new(());
        let mut state = self.lock();
        state.latest = Some(ticket.clone());
        state.error = None;
        ticket
    }

    pub(crate) fn complete(
        &self,
        ticket: &Arc<()>,
        action: &TrayAction,
        result: Result<(), Failure>,
    ) {
        let mut state = self.lock();
        if !state
            .latest
            .as_ref()
            .is_some_and(|latest| Arc::ptr_eq(latest, ticket))
        {
            return;
        }
        state.error = result.err().map(|failure| {
            let (verb, app, profile) = match action {
                TrayAction::Launch { app, profile } => ("Launch", app, profile),
                TrayAction::Purge { app, profile } => ("Purge", app, profile),
                TrayAction::Create { app, profile } => ("Create", app, profile),
            };
            let detail = failure.to_string();
            let detail = detail
                .chars()
                .map(|ch| if ch.is_control() { ' ' } else { ch })
                .collect::<String>();
            let mut chars = detail.split_whitespace().collect::<Vec<_>>().join(" ");
            if let Some((offset, _)) = chars.char_indices().nth(105) {
                chars.truncate(offset);
                chars.push('…');
            }
            format!("{verb} {app}/{profile} failed: {chars}")
        });
    }

    pub(crate) fn menu(&self, base: &Path) -> Result<TrayMenu, Failure> {
        let mut menu = tray_menu(base)?;
        if let Some(error) = self.lock().error.clone() {
            menu.items.insert(1, TrayMenuItem::Header(error));
        }
        Ok(menu)
    }

    pub(crate) fn dispatch(&self, base: PathBuf, action: TrayAction) {
        let ticket = self.begin();
        let worker_ticket = ticket.clone();
        let worker_action = action.clone();
        let feedback = self.clone();
        // Assign tickets before spawning so an older worker cannot overwrite
        // the result for a newer click when its app exits later.
        if let Err(err) = std::thread::Builder::new().spawn(move || {
            let result = execute_tray_action(&base, &worker_action);
            feedback.complete(&worker_ticket, &worker_action, result);
        }) {
            self.complete(
                &ticket,
                &action,
                Err(Failure::EnvUnsupported {
                    missing: format!("could not start the tray action: {err}"),
                    fix: "close other unused applications and try again".into(),
                }),
            );
        }
    }
}

/// Starts the native tray on the current OS. It blocks until Quit is chosen
/// (or the session ends) and returns a typed failure if no tray host exists.
pub fn run_tray(base: &Path) -> Result<(), Failure> {
    let _ = tray_menu(base)?;
    crate::platform::run_tray(base)
}
