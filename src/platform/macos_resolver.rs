use crate::Recipe;
use std::ffi::OsStr;
use std::path::{Component, Path, PathBuf};

fn leaf(exe: &str) -> String {
    Path::new(exe)
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| exe.to_string())
}

pub(super) fn resolve_in(
    recipe: &Recipe,
    user_apps: Option<&Path>,
    path: Option<&OsStr>,
    is_file: impl Fn(&Path) -> bool,
) -> (Option<PathBuf>, Vec<PathBuf>) {
    let mut checked = vec![];
    let mut probe = |p: PathBuf| -> Option<PathBuf> {
        checked.push(p.clone());
        if is_file(&p) {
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
    if let Some(user_apps) = user_apps {
        // A recipe's display label need not be its bundle name ("VS Code"
        // vs "Visual Studio Code.app"). Keep the system install first and
        // preserve the actual recipe path for a per-user installation.
        for pattern in recipe.detect.get("macos").into_iter().flatten() {
            let Ok(relative) = Path::new(pattern).strip_prefix("/Applications") else {
                continue;
            };
            if relative.extension() != Some(OsStr::new("app"))
                || !relative
                    .components()
                    .all(|c| matches!(c, Component::Normal(_)))
            {
                continue;
            }
            for exe in &exes {
                if let Some(hit) = probe(
                    user_apps
                        .join(relative)
                        .join("Contents/MacOS")
                        .join(leaf(exe)),
                ) {
                    return (Some(hit), checked);
                }
            }
        }
        roots.push(user_apps.to_path_buf());
    }
    for root in roots {
        let app = root.join(format!("{}.app", recipe.name));
        for exe in &exes {
            if let Some(hit) = probe(app.join("Contents").join("MacOS").join(leaf(exe))) {
                return (Some(hit), checked);
            }
        }
    }
    if let Some(paths) = path {
        for exe in &exes {
            for dir in std::env::split_paths(paths) {
                if let Some(hit) = probe(dir.join(leaf(exe))) {
                    return (Some(hit), checked);
                }
            }
        }
    }
    (None, checked)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn vscode() -> Recipe {
        crate::builtin_recipes()
            .into_iter()
            .find(|r| r.id == "vscode")
            .unwrap()
    }

    #[test]
    fn user_install_uses_the_declared_bundle_not_the_display_label() {
        let apps = Path::new("/Users/Test Name/Applications");
        for exe in ["Code", "Electron"] {
            let expected = apps.join("Visual Studio Code.app/Contents/MacOS").join(exe);
            let (actual, checked) = resolve_in(&vscode(), Some(apps), None, |p| p == expected);
            assert_eq!(actual.as_ref(), Some(&expected));
            assert_eq!(checked.last(), Some(&expected));
        }
    }

    #[test]
    fn existing_system_install_keeps_priority_and_absent_install_stays_absent() {
        let apps = Path::new("/Users/Test Name/Applications");
        let system = Path::new("/Applications/Visual Studio Code.app/Contents/MacOS/Code");
        let user = apps.join("Visual Studio Code.app/Contents/MacOS/Code");
        assert_eq!(
            resolve_in(&vscode(), Some(apps), None, |p| p == system || p == user)
                .0
                .as_deref(),
            Some(system)
        );
        assert_eq!(resolve_in(&vscode(), None, None, |p| p == user).0, None);
    }

    #[test]
    fn does_not_mirror_non_application_or_parent_components_into_home() {
        let mut recipe = vscode();
        recipe.detect.insert(
            "macos".into(),
            vec![
                "/private/Other.app".into(),
                "/Applications/../Other.app".into(),
            ],
        );
        let apps = Path::new("/Users/Test Name/Applications");
        let (_, checked) = resolve_in(&recipe, Some(apps), None, |_| false);
        assert!(!checked
            .iter()
            .any(|p| p.starts_with(apps) && p.to_string_lossy().contains("Other.app")));
    }
}
