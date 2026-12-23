use std::path::PathBuf;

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
