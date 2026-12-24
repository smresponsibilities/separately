use crate::Failure;
use std::ffi::OsStr;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

// VS Code checks these before --user-data-dir. Refuse rather than silently
// changing the user's portable installation or launching with shared state.
const DATA_OVERRIDES: [&str; 3] = ["VSCODE_APPDATA", "VSCODE_PORTABLE", "VSCODE_DEV"];

fn portable_marker(executable: &Path, os: &str) -> Option<PathBuf> {
    if os == "macos" {
        let bundle = executable.ancestors().find(|parent| {
            parent
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("app"))
                && parent.join("Contents/Resources/app/product.json").is_file()
        })?;
        return Some(bundle.parent()?.join("code-portable-data"));
    }
    let parent = executable.parent()?;
    // Linux packages may resolve through the vendor bin/code script; the
    // standalone editor and archive shims live at or directly below the root.
    let root = if parent.file_name() == Some(OsStr::new("bin")) {
        parent.parent()?
    } else {
        parent
    };
    root.join("resources/app/product.json")
        .is_file()
        .then(|| root.join("data"))
}

pub fn check_profile_data_override(executable: Option<&Path>) -> Result<(), Failure> {
    for key in DATA_OVERRIDES {
        if std::env::var_os(key).is_some_and(|value| !value.is_empty()) {
            return Err(Failure::EnvUnsupported {
                missing: format!("VS Code cannot guarantee profile isolation while {key} is set"),
                fix: format!("unset {key} in this shell and retry, or use the existing VS Code installation separately"),
            });
        }
    }
    let marker = executable
        .and_then(|path| fs::canonicalize(path).ok())
        .and_then(|path| portable_marker(&path, crate::os_key()));
    if let Some(path) = marker {
        match fs::symlink_metadata(&path) {
            Ok(_) => {
                return Err(Failure::EnvUnsupported {
                    missing: "VS Code Portable Mode takes precedence over Separately's profile directory".into(),
                    fix: "choose a non-portable VS Code installation; keep the portable data untouched".into(),
                });
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(_) => {
                return Err(Failure::EnvUnsupported {
                    missing: "VS Code Portable Mode could not be ruled out for this installation".into(),
                    fix: "check access to the VS Code installation directory or choose another non-portable copy".into(),
                });
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locates_only_official_layout_portable_markers() {
        let base =
            std::env::temp_dir().join(format!("separately-vscode-layout-{}", std::process::id()));
        let archive = base.join("archive with spaces");
        let mac = base.join("Visual Studio Code.app");
        assert_eq!(portable_marker(&archive.join("code"), "linux"), None);
        for product in [
            archive.join("resources/app/product.json"),
            mac.join("Contents/Resources/app/product.json"),
        ] {
            fs::create_dir_all(product.parent().unwrap()).unwrap();
            fs::write(product, "{}").unwrap();
        }
        for (candidate, os) in [
            (archive.join("code"), "linux"),
            (archive.join("bin/code"), "linux"),
            (archive.join("Code.exe"), "windows"),
        ] {
            assert_eq!(portable_marker(&candidate, os), Some(archive.join("data")));
        }
        assert_eq!(
            portable_marker(&mac.join("Contents/MacOS/Code"), "macos"),
            Some(base.join("code-portable-data"))
        );
        fs::remove_dir_all(base).unwrap();
    }
}
