use std::path::PathBuf;

/// The canary fixture is a separate `publish = false` workspace member, so its
/// binary lives next to `separately` in the profile directory of the test exe
/// instead of being exposed through `CARGO_BIN_EXE_*` in this package.
pub fn canary_app() -> PathBuf {
    if let Some(path) = std::env::var_os("SEPARATELY_CANARY_BIN") {
        return PathBuf::from(path);
    }
    let exe = std::env::current_exe().expect("current test exe");
    let dir = exe
        .parent()
        .and_then(|p| p.parent())
        .expect("target profile dir");
    let name = if cfg!(windows) {
        "canary-app.exe"
    } else {
        "canary-app"
    };
    dir.join(name)
}
