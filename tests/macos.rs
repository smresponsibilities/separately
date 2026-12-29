#![cfg(target_os = "macos")]

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn tmp(name: &str) -> PathBuf {
    common::isolated_host_dirs();
    let d = std::env::temp_dir().join(format!("separately-macos-{name}-{}", std::process::id()));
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

fn code(o: &Output) -> i32 {
    o.status.code().unwrap_or(-1)
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn wrapper_for(apps: &Path, prefix: &str) -> PathBuf {
    let mut paths = fs::read_dir(apps)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with(prefix)
        });
    let path = paths.next().expect("an installed wrapper");
    assert!(paths.next().is_none(), "multiple wrappers matched {prefix}");
    path
}

#[test]
fn wrapper_apps_are_valid_unique_and_removed() {
    let base = tmp("wrappers");
    let apps = tmp("apps");
    let a = call(&base, &apps, &["add", "cursor", "p1"]);
    assert_eq!(code(&a), 0, "{}", stderr(&a));
    let b = call(&base, &apps, &["add", "cursor", "p2"]);
    assert_eq!(code(&b), 0, "{}", stderr(&b));

    let p1 = wrapper_for(&apps, "cursor-p1-").canonicalize().unwrap();
    let p2 = wrapper_for(&apps, "cursor-p2-").canonicalize().unwrap();
    for app in [&p1, &p2] {
        let plist = app.join("Contents").join("Info.plist");
        assert!(plist.is_file(), "{}", plist.display());
        let icns = app.join("Contents").join("Resources").join("icon.icns");
        assert!(icns.is_file(), "{}", icns.display());
        let launcher = app.join("Contents").join("MacOS").join("launcher");
        let script = fs::read_to_string(&launcher).unwrap();
        assert!(script.starts_with("#!/bin/sh\n"), "{script}");
        assert!(script.contains("SEPARATELY_HOME="), "{script}");
        assert!(!script.contains("command -v separately"), "{script}");
        let mode = fs::metadata(&launcher).unwrap().permissions().mode();
        assert_eq!(mode & 0o111, 0o111, "launcher is executable");
    }
    let id1 = fs::read_to_string(p1.join("Contents/Info.plist")).unwrap();
    let id2 = fs::read_to_string(p2.join("Contents/Info.plist")).unwrap();
    assert!(id1.contains("com.smresponsibilities.separately.cursor.p1"));
    assert!(id2.contains("com.smresponsibilities.separately.cursor.p2"));
    assert_ne!(id1, id2);

    for app in [&p1, &p2] {
        let plist = app.join("Contents").join("Info.plist");
        let lint = Command::new("plutil")
            .arg("-lint")
            .arg(&plist)
            .output()
            .unwrap();
        assert!(lint.status.success(), "{}", stderr(&lint));
    }

    let plan = call(&base, &apps, &["plan", "cursor", "p1", "--json"]);
    assert_eq!(code(&plan), 0, "{}", stderr(&plan));
    let json = String::from_utf8_lossy(&plan.stdout).into_owned();
    let expected = format!(",\"wrapper\":\"{}\"", p1.display());
    assert!(json.contains(&expected), "{json}");

    // Cleanup follows the stored owned wrapper, not a parent's latest
    // Application-directory override. A wrong path must not strand p1.
    let different_apps = tmp("different-apps");
    let unowned = different_apps.join(p1.file_name().unwrap());
    fs::create_dir(&unowned).unwrap();
    let removed = call(
        &base,
        &different_apps,
        &["remove", "cursor", "p1", "--purge"],
    );
    assert_eq!(code(&removed), 0, "{}", stderr(&removed));
    assert!(!p1.exists(), "the wrapper is removed with the profile");
    assert!(unowned.exists(), "an unrelated directory was not removed");
    assert!(p2.exists(), "the other profile's wrapper stays");
    let gone = call(&base, &apps, &["remove", "cursor", "p2"]);
    assert_eq!(code(&gone), 0, "{}", stderr(&gone));
    assert!(!p2.exists());
}

#[test]
fn mas_receipt_bundle_is_refused_and_a_plain_bundle_runs() {
    let base = tmp("receipt");
    let apps = tmp("receipt-apps");
    let home = tmp("receipt-home");
    let added = call(&base, &apps, &["add", "cursor", "p1"]);
    assert_eq!(code(&added), 0, "{}", stderr(&added));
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
    assert_eq!(code(&ok), 0, "{}", stderr(&ok));

    let receipt_dir = bundle.join("Contents").join("_MASReceipt");
    fs::create_dir_all(&receipt_dir).unwrap();
    fs::write(receipt_dir.join("receipt"), "b3-0").unwrap();
    let refused = run(&home);
    assert_eq!(code(&refused), 20, "{}", stderr(&refused));
    assert!(stderr(&refused).contains("error[APP_UNSUPPORTED]"));
}

#[test]
fn user_local_vscode_bundle_launch_uses_recipe_name_not_display_name() {
    let base = tmp("user-bundle-store").canonicalize().unwrap();
    let home = tmp("user-bundle-home").canonicalize().unwrap();
    let recipes = base.join("recipes");
    let profiles = base.join("profiles");
    let apps = base.join("wrappers");
    fs::create_dir_all(&recipes).unwrap();
    // Unique bundle name: an existing system copy must not satisfy this test.
    let bundle = format!("User Install Fixture {}.app", std::process::id());
    let recipe = include_str!("../recipes/vscode.yaml").replace("Visual Studio Code.app", &bundle);
    fs::write(recipes.join("vscode.yaml"), recipe).unwrap();
    let macos = home
        .join("Applications")
        .join(&bundle)
        .join("Contents/MacOS");
    fs::create_dir_all(&macos).unwrap();
    let marker = base.join("started.txt");
    let exe = macos.join("Code");
    fs::write(
        &exe,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$SEPARATELY_RECEIPT\"\n",
    )
    .unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();
    let cmd = |args: &[&str]| {
        bin()
            .args(args)
            .env("HOME", &home)
            .env("SEPARATELY_HOME", &profiles)
            .env("SEPARATELY_APPS_DIR", &apps)
            .env("SEPARATELY_RECIPES_DIR", &recipes)
            .env("SEPARATELY_RECEIPT", &marker)
            .env("PATH", &base)
            .env_remove("VSCODE_PORTABLE")
            .env_remove("VSCODE_APPDATA")
            .env_remove("VSCODE_DEV")
            .output()
            .unwrap()
    };
    let added = cmd(&["add", "vscode", "alpha"]);
    assert_eq!(code(&added), 0, "{}", stderr(&added));
    let ran = cmd(&["run", "vscode", "alpha"]);
    assert_eq!(code(&ran), 0, "{}", stderr(&ran));
    let args = fs::read_to_string(marker).unwrap();
    let mut lines = args.lines();
    let data = lines
        .find_map(|x| x.strip_prefix("--user-data-dir="))
        .unwrap();
    assert!(Path::new(data).starts_with(&profiles), "{args}");
    assert!(
        args.lines()
            .any(|x| x == format!("--extensions-dir={data}/extensions")),
        "{args}"
    );
}

#[test]
fn duplicate_profile_names_in_distinct_stores_launch_their_own_data() {
    let root = tmp("bound-root").canonicalize().unwrap();
    let own = root.join("store one's ✓");
    let other = root.join("store two");
    let recipes = root.join("explicit recipe's location");
    let apps = root.join("apps");
    let home = root.join("home");
    let marker = root.join("command-arguments");
    fs::create_dir_all(&recipes).unwrap();
    let bundle = format!("Wrapper Fixture {}.app", std::process::id());
    let recipe = include_str!("../recipes/vscode.yaml")
        .replace("Visual Studio Code.app", &bundle)
        .replace("name: VS Code", "name: VS Code & Tools");
    fs::write(recipes.join("vscode.yaml"), recipe).unwrap();
    let macos = home
        .join("Applications")
        .join(bundle)
        .join("Contents/MacOS");
    fs::create_dir_all(&macos).unwrap();
    let exe = macos.join("Code");
    fs::write(
        &exe,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$SEPARATELY_RECEIPT\"\n",
    )
    .unwrap();
    fs::set_permissions(&exe, fs::Permissions::from_mode(0o755)).unwrap();

    let add = |base: &Path| {
        let result = bin()
            .args(["add", "vscode", "alpha"])
            .env("SEPARATELY_HOME", base)
            .env("SEPARATELY_RECIPES_DIR", &recipes)
            .env("SEPARATELY_APPS_DIR", &apps)
            .output()
            .unwrap();
        assert_eq!(code(&result), 0, "{}", stderr(&result));
        let registration =
            fs::read_to_string(base.join("profiles/vscode/alpha/macos-wrapper.path")).unwrap();
        PathBuf::from(registration)
    };
    let a = add(&own);
    let b = add(&other);
    assert_ne!(a, b, "same name in separate stores must not share a bundle");
    assert!(a.is_dir() && b.is_dir());
    let plist = fs::read_to_string(a.join("Contents/Info.plist")).unwrap();
    assert!(plist.contains("VS Code &amp; Tools"), "{plist}");
    for (wrapper, expected, ambient) in [(&a, &own, &other), (&b, &other, &own)] {
        let result = Command::new(wrapper.join("Contents/MacOS/launcher"))
            .env("HOME", &home)
            .env("SEPARATELY_HOME", ambient)
            .env("SEPARATELY_RECIPES_DIR", root.join("wrong recipes"))
            .env("SEPARATELY_RECEIPT", &marker)
            .env("PATH", &root)
            .env_remove("VSCODE_PORTABLE")
            .env_remove("VSCODE_APPDATA")
            .env_remove("VSCODE_DEV")
            .output()
            .unwrap();
        assert_eq!(code(&result), 0, "{}", stderr(&result));
        let args = fs::read_to_string(&marker).unwrap();
        let data = args
            .lines()
            .find_map(|x| x.strip_prefix("--user-data-dir="))
            .unwrap();
        assert_eq!(
            Path::new(data),
            expected.join("profiles/vscode/alpha/data"),
            "{args}"
        );
    }
}

#[test]
fn legacy_refresh_keeps_profile_bytes_and_refuses_busy_or_redirected_data() {
    let base = tmp("refresh-store").canonicalize().unwrap();
    let apps = tmp("refresh-apps");
    let wrong = base.join("wrong-store");
    let run = |args: &[&str]| call(&base, &apps, args);
    let not_registered = call(&wrong, &apps, &["wrapper-refresh", "cursor", "alpha"]);
    assert_eq!(code(&not_registered), 12, "{}", stderr(&not_registered));
    assert!(!wrong.exists());
    let added = run(&["add", "cursor", "alpha", "--badge", "blue"]);
    assert_eq!(code(&added), 0, "{}", stderr(&added));
    let dir = base.join("profiles/cursor/alpha");
    let profile_index = base.join("profiles.json");
    let registration = dir.join("macos-wrapper.path");
    let original = PathBuf::from(fs::read_to_string(&registration).unwrap());
    let legacy = apps.join("Cursor (alpha).app");
    fs::rename(&original, &legacy).unwrap();
    fs::remove_file(&registration).unwrap();
    fs::remove_file(legacy.join("Contents/Resources/separately-owner-v1")).unwrap();
    let original_legacy = fs::read(legacy.join("Contents/MacOS/launcher")).unwrap();
    let legacy_icon = fs::read(legacy.join("Contents/Resources/icon.icns")).unwrap();
    let before = fs::read(&profile_index).unwrap();
    let data = dir.join("data");
    let private_marker = data.join("user-state");
    fs::write(&private_marker, b"owned profile data").unwrap();
    let receipt = || fs::read_to_string(&registration).unwrap();
    let refresh = || run(&["wrapper-refresh", "cursor", "alpha"]);

    let active = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(base.join("lifecycle-locks/cursor/alpha"))
        .unwrap();
    active.try_lock().unwrap();
    let refused = refresh();
    assert_eq!(code(&refused), 30, "{}", stderr(&refused));
    assert!(!registration.exists());
    assert!(!original.exists());
    // End our fixture-owned lock explicitly; a concurrent subprocess fork may
    // still hold a transient descriptor even though this File is closed.
    active.unlock().unwrap();
    drop(active);

    let detached = base.join("detached-data");
    fs::rename(&data, &detached).unwrap();
    std::os::unix::fs::symlink(&detached, &data).unwrap();
    let refused = refresh();
    assert_eq!(code(&refused), 21, "{}", stderr(&refused));
    assert!(!registration.exists());
    assert_eq!(fs::read(&private_marker).unwrap(), b"owned profile data");
    fs::remove_file(&data).unwrap();
    fs::rename(&detached, &data).unwrap();

    let refreshed = refresh();
    assert_eq!(code(&refreshed), 0, "{}", stderr(&refreshed));
    assert_eq!(PathBuf::from(receipt()), original);
    assert_eq!(
        fs::read(original.join("Contents/Resources/icon.icns")).unwrap(),
        legacy_icon,
        "stored badge must survive legacy refresh"
    );
    let registered_script = original.join("Contents/MacOS/launcher");
    let correct_script = fs::read(&registered_script).unwrap();
    // Simulate a prior install pinned to a now-moved executable; the dormant
    // bundle still belongs to this profile and keeps its identity/badge.
    fs::write(&registered_script, "#!/bin/sh\nexit 127\n").unwrap();
    let repinned = refresh();
    assert_eq!(code(&repinned), 0, "{}", stderr(&repinned));
    assert_eq!(fs::read(registered_script).unwrap(), correct_script);
    assert_eq!(
        fs::read(legacy.join("Contents/MacOS/launcher")).unwrap(),
        original_legacy
    );
    assert_eq!(fs::read(private_marker).unwrap(), b"owned profile data");
    assert_eq!(fs::read(profile_index).unwrap(), before);
}
