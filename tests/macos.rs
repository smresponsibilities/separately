#![cfg(target_os = "macos")]

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "separately-macos-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_separately"))
}

fn call(home: &Path, apps: &Path, args: &[&str]) -> Output {
    let mut c = bin();
    c.args(args)
        .env("SEPARATELY_HOME", home)
        .env("SEPARATELY_APPS_DIR", apps);
    c.output().unwrap()
}

#[test]
fn wrapper_apps_are_valid_unique_and_removed() {
    let base = tmp("wrappers");
    let apps = tmp("apps");
    let a = call(&base, &apps, &["add", "cursor", "p1"]);
    assert_eq!(
        a.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&a.stderr)
    );
    let b = call(&base, &apps, &["add", "cursor", "p2"]);
    assert_eq!(
        b.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&b.stderr)
    );

    let p1 = apps.join("Cursor (p1).app");
    let p2 = apps.join("Cursor (p2).app");
    for app in [&p1, &p2] {
        let plist = app.join("Contents").join("Info.plist");
        assert!(plist.is_file(), "{}", plist.display());
        assert!(app
            .join("Contents")
            .join("Resources")
            .join("icon.icns")
            .is_file());
        let launcher = app.join("Contents").join("MacOS").join("launcher");
        let script = fs::read_to_string(&launcher).unwrap();
        assert!(script.starts_with("#!/bin/sh\n"), "{script}");
        let mode = fs::metadata(&launcher).unwrap().permissions().mode();
        assert_eq!(mode & 0o111, 0o111, "launcher is executable");
    }
    let id1 = fs::read_to_string(p1.join("Contents/Info.plist")).unwrap();
    let id2 = fs::read_to_string(p2.join("Contents/Info.plist")).unwrap();
    assert!(id1.contains("com.smresponsibilities.separately.cursor.p1"));
    assert!(id2.contains("com.smresponsibilities.separately.cursor.p2"));
    assert_ne!(id1, id2);

    for app in [&p1, &p2] {
        let lint = Command::new("plutil")
            .arg("-lint")
            .arg(app.join("Contents").join("Info.plist"))
            .output()
            .unwrap();
        assert!(
            lint.status.success(),
            "plutil -lint failed: {}{}",
            String::from_utf8_lossy(&lint.stdout),
            String::from_utf8_lossy(&lint.stderr)
        );
    }

    let plan = call(&base, &apps, &["plan", "cursor", "p1", "--json"]);
    assert_eq!(
        plan.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&plan.stderr)
    );
    let json = String::from_utf8_lossy(&plan.stdout).into_owned();
    let expected = format!(",\"wrapper\":\"{}\"", p1.display());
    assert!(json.contains(&expected), "{json}");

    let removed = call(&base, &apps, &["remove", "cursor", "p1", "--purge"]);
    assert_eq!(
        removed.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&removed.stderr)
    );
    assert!(!p1.exists(), "the wrapper is removed with the profile");
    assert!(p2.exists(), "the other profile's wrapper stays");
    assert_eq!(
        call(&base, &apps, &["remove", "cursor", "p2"]).status.code(),
        Some(0)
    );
    assert!(!p2.exists());
}

#[test]
fn mas_receipt_bundle_is_refused_and_a_plain_bundle_runs() {
    let base = tmp("receipt");
    let apps = tmp("receipt-apps");
    let home = tmp("receipt-home");
    assert_eq!(
        call(&base, &apps, &["add", "cursor", "p1"]).status.code(),
        Some(0)
    );
    let bundle = home.join("Applications").join("Cursor.app");
    let macos = bundle.join("Contents").join("MacOS");
    fs::create_dir_all(&macos).unwrap();
    let exe = macos.join("Cursor");
    fs::write(&exe, "#!/bin/sh\nexit 0\n").unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();

    let run = |extra_home: &Path| {
        bin()
            .args(["run", "cursor", "p1"])
            .env("SEPARATELY_HOME", &base)
            .env("SEPARATELY_APPS_DIR", &apps)
            .env("HOME", extra_home)
            .output()
            .unwrap()
    };
    let ok = run(&home);
    assert_eq!(
        ok.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );

    let receipt_dir = bundle.join("Contents").join("_MASReceipt");
    fs::create_dir_all(&receipt_dir).unwrap();
    fs::write(receipt_dir.join("receipt"), "b3-0").unwrap();
    let refused = run(&home);
    assert_eq!(
        refused.status.code(),
        Some(20),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    assert!(String::from_utf8_lossy(&refused.stderr).contains("error[APP_UNSUPPORTED]"));
}
