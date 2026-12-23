mod common;

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

fn home(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("separately-canary-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn separately() -> Command {
    Command::new(env!("CARGO_BIN_EXE_separately"))
}

fn canary() -> Command {
    Command::new(common::canary_app())
}

fn wait_for(path: &Path, secs: u64) {
    let deadline = Instant::now() + Duration::from_secs(secs);
    while Instant::now() < deadline {
        if path.exists() {
            return;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("timed out waiting for {}", path.display());
}

fn wait_child(child: &mut Child) -> i32 {
    child.wait().unwrap().code().unwrap_or(-1)
}

#[test]
fn same_data_dir_hits_lock_collision() {
    let dir = home("collision");
    let mut first = canary()
        .arg("--user-data-dir")
        .arg(&dir)
        .args(["--token", "first", "--hold-ms", "2000"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    wait_for(&dir.join("token.txt"), 10);
    let second = canary()
        .arg("--user-data-dir")
        .arg(&dir)
        .args(["--token", "second"])
        .output()
        .unwrap();
    assert_eq!(second.status.code(), Some(1));
    assert!(String::from_utf8_lossy(&second.stdout).contains("LOCK_COLLISION"));
    assert_eq!(wait_child(&mut first), 0);
    assert!(!dir.join("lock").exists());
    assert_eq!(
        fs::read_to_string(dir.join("token.txt")).unwrap().trim(),
        "first"
    );
}

#[test]
fn two_profiles_run_concurrently_and_purge_respects_locks() {
    let h = home("two");
    let apps = h.join("apps");
    for profile in ["p1", "p2"] {
        let out = separately()
            .args(["add", "cursor", profile])
            .env("SEPARATELY_HOME", &h)
            .env("SEPARATELY_APPS_DIR", &apps)
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(0),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let canary_bin = common::canary_app().to_string_lossy().into_owned();
    let mut p1 = separately()
        .args(["run", "cursor", "p1", "--binary-path", canary_bin.as_str()])
        .env("SEPARATELY_HOME", &h)
        .env("SEPARATELY_APPS_DIR", &apps)
        .env("CANARY_TOKEN", "one")
        .env("CANARY_HOLD_MS", "8000")
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut p2 = separately()
        .args(["run", "cursor", "p2", "--binary-path", canary_bin.as_str()])
        .env("SEPARATELY_HOME", &h)
        .env("SEPARATELY_APPS_DIR", &apps)
        .env("CANARY_TOKEN", "two")
        .env("CANARY_HOLD_MS", "8000")
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let root = h.join("profiles").join("cursor");
    let p1_token = root.join("p1").join("data").join("token.txt");
    let p2_token = root.join("p2").join("data").join("token.txt");
    wait_for(&p1_token, 20);
    wait_for(&p2_token, 20);
    assert_eq!(fs::read_to_string(&p1_token).unwrap().trim(), "one");
    assert_eq!(fs::read_to_string(&p2_token).unwrap().trim(), "two");
    let pid1 = fs::read_to_string(root.join("p1").join("data").join("lock")).unwrap();
    let pid2 = fs::read_to_string(root.join("p2").join("data").join("lock")).unwrap();
    assert_ne!(pid1.trim(), pid2.trim(), "both profiles got one pid");
    let purge = separately()
        .args(["remove", "cursor", "p1", "--purge"])
        .env("SEPARATELY_HOME", &h)
        .env("SEPARATELY_APPS_DIR", &apps)
        .output()
        .unwrap();
    assert_eq!(
        purge.status.code(),
        Some(30),
        "{}",
        String::from_utf8_lossy(&purge.stderr)
    );
    assert_eq!(wait_child(&mut p1), 0);
    let purge = separately()
        .args(["remove", "cursor", "p1", "--purge"])
        .env("SEPARATELY_HOME", &h)
        .env("SEPARATELY_APPS_DIR", &apps)
        .output()
        .unwrap();
    assert_eq!(
        purge.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&purge.stderr)
    );
    assert!(!root.join("p1").exists());
    assert_eq!(fs::read_to_string(&p2_token).unwrap().trim(), "two");
    assert_eq!(wait_child(&mut p2), 0);
}
