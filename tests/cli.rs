use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_separately"))
}

fn home(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("separately-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn call(home: &Path, args: &[&str]) -> Output {
    bin()
        .args(args)
        .env("SEPARATELY_HOME", home)
        .output()
        .unwrap()
}

fn code(out: &Output) -> i32 {
    out.status.code().unwrap_or(-1)
}

fn stderr(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

#[cfg(unix)]
fn link_dir(target: &Path, link: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[cfg(windows)]
fn link_dir(target: &Path, link: &Path) {
    let ok = Command::new("cmd")
        .args(["/C", "mklink", "/J"])
        .arg(link)
        .arg(target)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);
    assert!(ok, "mklink /J failed");
}

#[cfg(not(any(unix, windows)))]
fn link_dir(_target: &Path, _link: &Path) {}

#[test]
fn usage_without_args_exits_2() {
    let h = home("usage");
    let out = call(&h, &[]);
    assert_eq!(code(&out), 2);
    assert!(stderr(&out).contains("USAGE"));
}

#[test]
fn list_exits_0() {
    let h = home("list");
    let out = call(&h, &["list"]);
    assert_eq!(code(&out), 0);
    assert!(String::from_utf8_lossy(&out.stdout).contains("cursor"));
}

#[test]
fn add_unsupported_exits_20() {
    let h = home("unsupported");
    let out = call(&h, &["add", "microsoft-teams", "work"]);
    assert_eq!(code(&out), 20, "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("error[APP_UNSUPPORTED]"), "{err}");
    assert!(err.contains("hint: "), "{err}");
}

#[test]
fn add_then_dry_run_exits_0() {
    let h = home("dryrun");
    let added = call(&h, &["add", "cursor", "work"]);
    assert_eq!(code(&added), 0, "{}", stderr(&added));
    let out = call(&h, &["run", "cursor", "work", "--dry-run"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(text.contains("--user-data-dir="), "{text}");
}

#[test]
fn run_with_missing_binary_exits_10() {
    let h = home("binary");
    let missing = h.join("missing").join("cursor");
    let out = call(
        &h,
        &[
            "run",
            "cursor",
            "work",
            "--binary-path",
            missing.to_str().unwrap(),
        ],
    );
    assert_eq!(code(&out), 10, "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("error[BINARY_NOT_FOUND]"), "{err}");
    assert!(err.contains("--binary-path"), "{err}");
}

#[test]
fn purge_refuses_escape_exits_21() {
    let h = home("escape");
    assert_eq!(code(&call(&h, &["add", "cursor", "work"])), 0);
    let outside = home("escape-outside");
    let dir = h.join("profiles").join("cursor").join("work");
    std::fs::remove_dir_all(&dir).unwrap();
    link_dir(&outside, &dir);
    let out = call(&h, &["remove", "cursor", "work", "--purge"]);
    assert_eq!(code(&out), 21, "{}", stderr(&out));
    assert!(stderr(&out).contains("error[ISOLATION_BREACH_RISK]"));
    assert!(outside.exists());
    // Without --purge the entry is dropped and the external target survives.
    let out = call(&h, &["remove", "cursor", "work"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(outside.exists());
    assert!(dir.symlink_metadata().is_ok());
}

#[test]
fn purge_refuses_running_profile_exits_30() {
    let h = home("locked");
    assert_eq!(code(&call(&h, &["add", "cursor", "work"])), 0);
    let dir = h.join("profiles").join("cursor").join("work");
    std::fs::write(dir.join("lock"), format!("{}\n", std::process::id())).unwrap();
    let out = call(&h, &["remove", "cursor", "work", "--purge"]);
    assert_eq!(code(&out), 30, "{}", stderr(&out));
    assert!(stderr(&out).contains("error[PROFILE_LOCKED]"));
    assert!(dir.exists());
    std::fs::remove_file(dir.join("lock")).unwrap();
    let out = call(&h, &["remove", "cursor", "work", "--purge"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(!dir.exists());
}

#[test]
fn failed_add_rolls_back_exits_31() {
    let h = home("rollback");
    let app_dir = h.join("profiles").join("cursor");
    std::fs::create_dir_all(&app_dir).unwrap();
    std::fs::write(app_dir.join("work"), "in the way").unwrap();
    let out = call(&h, &["add", "cursor", "work"]);
    assert_eq!(code(&out), 31, "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("error[PARTIAL_SETUP_ROLLED_BACK]"), "{err}");
    let store = std::fs::read_to_string(h.join("profiles.json")).unwrap_or_default();
    assert!(!store.contains("\"work\""), "{store}");
}

#[test]
fn corrupt_store_is_reported_and_backed_up() {
    let h = home("corrupt");
    std::fs::write(h.join("profiles.json"), "{ not json").unwrap();
    let out = call(&h, &["add", "cursor", "work"]);
    assert_eq!(code(&out), 13, "{}", stderr(&out));
    assert!(stderr(&out).contains("error[STORE_CORRUPT]"));
    let backups = corrupt_backups(&h);
    assert_eq!(backups.len(), 1, "{backups:?}");
    assert_eq!(std::fs::read_to_string(&backups[0]).unwrap(), "{ not json");
    let again = call(&h, &["add", "cursor", "work"]);
    assert_eq!(code(&again), 0, "{}", stderr(&again));
}

fn corrupt_backups(dir: &Path) -> Vec<PathBuf> {
    let mut found = vec![];
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with("profiles.json.corrupt.") {
            found.push(entry.path());
        }
    }
    found.sort();
    found
}

#[test]
fn read_only_commands_leave_the_store_alone() {
    let h = home("readonly");
    std::fs::write(h.join("profiles.json"), "{ not json yet").unwrap();
    let list = call(&h, &["list"]);
    assert_eq!(code(&list), 0, "{}", stderr(&list));
    let plan = call(&h, &["run", "cursor", "work", "--dry-run"]);
    assert_eq!(code(&plan), 0, "{}", stderr(&plan));
    assert_eq!(
        std::fs::read_to_string(h.join("profiles.json")).unwrap(),
        "{ not json yet"
    );
    assert!(corrupt_backups(&h).is_empty());
}
