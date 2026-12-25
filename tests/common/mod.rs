#![allow(dead_code)]

use std::path::PathBuf;
use std::sync::OnceLock;

static ISOLATED_HOST_DIRS: OnceLock<PathBuf> = OnceLock::new();

/// Per-test-process temp directories for host launcher/config env vars so a
/// panicking test never writes into the developer's real launcher folders.
pub fn isolated_host_dirs() -> &'static PathBuf {
    ISOLATED_HOST_DIRS.get_or_init(|| {
        let root = std::env::temp_dir().join(format!("separately-host-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        for sub in ["apps", "xdg-data", "appdata", "recipes"] {
            std::fs::create_dir_all(root.join(sub)).expect("create isolated host dir");
        }
        std::env::set_var("SEPARATELY_APPS_DIR", root.join("apps"));
        std::env::set_var("XDG_DATA_HOME", root.join("xdg-data"));
        std::env::set_var("APPDATA", root.join("appdata"));
        std::env::set_var("SEPARATELY_RECIPES_DIR", root.join("recipes"));
        root
    })
}

/// The canary fixture is a separate `publish = false` workspace member, so its
/// binary is not exposed through `CARGO_BIN_EXE_*` in this package. The fixture's
/// smoke test makes Cargo build it alongside the workspace tests and uplift it
/// into the target profile directory, so walk up from the test executable until
/// it is found (`SEPARATELY_CANARY_BIN` overrides the lookup).
pub fn canary_app() -> PathBuf {
    if let Some(path) = std::env::var_os("SEPARATELY_CANARY_BIN") {
        return PathBuf::from(path);
    }
    let name = if cfg!(windows) {
        "canary-app.exe"
    } else {
        "canary-app"
    };
    let exe = std::env::current_exe().expect("current test exe");
    if let Some(found) = exe
        .ancestors()
        .skip(1)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
    {
        return found;
    }
    let dir = exe
        .parent()
        .and_then(|p| p.parent())
        .expect("target profile dir");
    dir.join(name)
}
