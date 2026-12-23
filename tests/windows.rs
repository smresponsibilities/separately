#![cfg(target_os = "windows")]

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "separately-windows-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn call(home: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_separately"))
        .args(args)
        .env("SEPARATELY_HOME", home)
        .env("XDG_DATA_HOME", home)
        .output()
        .unwrap()
}

fn reg_query(key: &str, value: Option<&str>) -> Output {
    let mut c = Command::new("reg.exe");
    c.args(["query", key]);
    if let Some(v) = value {
        c.args(["/v", v]);
    }
    c.output().unwrap()
}

#[test]
fn app_user_model_id_key_is_registered_and_removed() {
    let h = tmp("aumid");
    let add = call(&h, &["add", "cursor", "p1"]);
    assert_eq!(
        add.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&add.stderr)
    );
    let key = r"HKCU\Software\Classes\AppUserModelId\Separately.cursor.p1";
    let name = reg_query(key, Some("DisplayName"));
    assert!(
        name.status.success(),
        "{}",
        String::from_utf8_lossy(&name.stderr)
    );
    let out = String::from_utf8_lossy(&name.stdout).into_owned();
    assert!(out.contains("Cursor (p1)"), "{out}");
    let icon = reg_query(key, Some("IconUri"));
    assert!(
        icon.status.success(),
        "{}",
        String::from_utf8_lossy(&icon.stderr)
    );
    let out = String::from_utf8_lossy(&icon.stdout).into_owned();
    assert!(out.contains("icon.ico"), "{out}");

    let rm = call(&h, &["remove", "cursor", "p1", "--purge"]);
    assert_eq!(
        rm.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&rm.stderr)
    );
    let gone = reg_query(key, None);
    assert!(!gone.status.success(), "the AppUserModelId key is deleted");
}

#[test]
fn stamp_windows_exits_cleanly_with_the_profile() {
    let h = tmp("stamp");
    assert_eq!(
        call(&h, &["add", "cursor", "stamp"]).status.code(),
        Some(0)
    );
    let data = h.join("profiles").join("cursor").join("stamp").join("data");
    let token = data.join("token.txt");
    let mut run = Command::new(env!("CARGO_BIN_EXE_separately"))
        .args([
            "run",
            "cursor",
            "stamp",
            "--binary-path",
            env!("CARGO_BIN_EXE_canary-app"),
            "--stamp-windows",
        ])
        .env("SEPARATELY_HOME", &h)
        .env("CANARY_TOKEN", "stamped")
        .env("CANARY_HOLD_MS", "250")
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    while !token.exists() {
        assert!(
            Instant::now() < deadline,
            "the canary never wrote its token"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(fs::read_to_string(&token).unwrap().trim(), "stamped");
    let deadline = Instant::now() + Duration::from_secs(2);
    let status = loop {
        if let Some(s) = run.try_wait().unwrap() {
            break s;
        }
        assert!(
            Instant::now() < deadline,
            "the run did not exit after the canary finished"
        );
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(status.code(), Some(0));
}
