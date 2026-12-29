mod common;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn bin() -> Command {
    Command::new(env!("CARGO_BIN_EXE_separately"))
}

fn home(name: &str) -> PathBuf {
    common::isolated_host_dirs();
    let d = std::env::temp_dir().join(format!("separately-cli-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn call(home: &Path, args: &[&str]) -> Output {
    bin()
        .args(args)
        .env("SEPARATELY_HOME", home)
        .env("XDG_DATA_HOME", home)
        .env("SEPARATELY_APPS_DIR", home)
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

#[cfg(target_os = "windows")]
#[test]
fn wrapper_refresh_is_unsupported_on_windows_and_does_not_create_a_store() {
    let h = home("wrapper-linux-macos");
    let absent = h.join("not-a-store");
    let result = call(&absent, &["wrapper-refresh", "cursor", "alpha"]);
    assert_eq!(code(&result), 20, "{}", stderr(&result));
    assert!(stderr(&result).contains("available on Linux and macOS"));
    assert!(
        !absent.exists(),
        "unsupported command touched the profile store"
    );
}

#[test]
fn plan_outputs_hide_authenticated_proxy_secrets() {
    let h = home("private-proxy-preview");
    let proxy = "http://test-proxy-user:masked%40value@127.0.0.1:39115/?token=fixture-query";
    let secret_fragments = ["test-proxy-user", "masked%40value", "fixture-query"];
    let create = call(&h, &["add", "cursor", "work", "--proxy", proxy]);
    assert_eq!(code(&create), 0, "{}", stderr(&create));
    for args in [
        vec!["plan", "cursor", "work"],
        vec!["plan", "cursor", "work", "--json"],
        vec!["run", "cursor", "work", "--dry-run"],
        vec!["run", "cursor", "work", "--dry-run", "--json"],
    ] {
        let result = call(&h, &args);
        assert_eq!(code(&result), 0, "{}", stderr(&result));
        let preview = String::from_utf8(result.stdout).unwrap();
        assert!(
            preview.contains("127.0.0.1:39115"),
            "keep the endpoint useful"
        );
        for secret in secret_fragments {
            assert!(
                !preview.contains(secret),
                "preview printed a credential or token"
            );
        }
    }
    let invalid_proxy = call(
        &h,
        &[
            "add",
            "cursor",
            "invalid",
            "--proxy",
            "ftp://user:fixture-bad-password@127.0.0.1",
        ],
    );
    assert_eq!(code(&invalid_proxy), 12);
    assert!(!stderr(&invalid_proxy).contains("fixture-bad-password"));
}

#[test]
fn malformed_profile_edits_leave_catalog_and_data_unchanged() {
    let h = home("data-edit-options");
    assert_eq!(code(&call(&h, &["add", "cursor", "work"])), 0);
    let profile = h.join("profiles/cursor/work");
    let marker = profile.join("data/keep-until-explicit-purge.txt");
    std::fs::write(&marker, "private fixture data").unwrap();
    let catalog = std::fs::read(h.join("profiles.json")).unwrap();
    for args in [
        vec!["remove", "cursor", "work", "--purge", "--retain-data"],
        vec!["remove", "cursor", "work", "--purgee"],
        vec!["remove", "cursor", "work", "--purge=false"],
        vec!["remove", "cursor", "work", "--purge", "--purge"],
        vec!["remove", "cursor", "work", "unexpected"],
        vec!["add", "cursor", "new", "--proxy"],
        vec!["add", "cursor", "new", "--proyx", "http://127.0.0.1:8810"],
        vec!["add", "cursor", "new", "--proxy=", "--badge", "#005588"],
        vec!["ack-oauth", "cursor", "work", "--wrong-target"],
    ] {
        let result = call(&h, &args);
        let bytes = std::fs::read(&marker).ok();
        assert_eq!(
            code(&result),
            2,
            "{args:?}: {}; data retained: {}",
            stderr(&result),
            bytes.is_some()
        );
        assert!(stderr(&result).contains("error[USAGE]"), "{args:?}");
        assert_eq!(bytes.as_deref(), Some(b"private fixture data".as_slice()));
        assert_eq!(std::fs::read(h.join("profiles.json")).unwrap(), catalog);
        assert!(!h.join("profiles/cursor/new").exists());
    }
    let add = call(
        &h,
        &[
            "add",
            "cursor",
            "new",
            "--proxy=http://127.0.0.1:8810",
            "--badge=#005588",
        ],
    );
    assert_eq!(code(&add), 0, "{}", stderr(&add));
    let catalog = separately::load_store(&h).unwrap();
    assert_eq!(
        catalog[&("cursor".into(), "new".into())].proxy.as_deref(),
        Some("http://127.0.0.1:8810")
    );
    let purge = call(&h, &["remove", "cursor", "work", "--purge"]);
    assert_eq!(code(&purge), 0, "{}", stderr(&purge));
    assert!(!profile.exists());
    assert!(h.join("profiles/cursor/new").is_dir());
}

#[test]
fn concurrent_native_cli_writers_keep_all_catalog_updates() {
    let base = home("parallel-catalog");
    let add = (0..8)
        .map(|index| {
            let name = format!("catalog-{index}");
            let store = base.clone();
            std::thread::spawn(move || {
                let result = call(&store, &["add", "cursor", &name]);
                assert_eq!(code(&result), 0, "{name}: {}", stderr(&result));
            })
        })
        .collect::<Vec<_>>();
    for process in add {
        process.join().unwrap();
    }
    let catalog = separately::load_store(&base).unwrap();
    assert_eq!(catalog.len(), 8);
    let mut change = vec![];
    for index in [0, 2, 4, 6, 8, 9, 10, 11] {
        let name = format!("catalog-{index}");
        let store = base.clone();
        change.push(std::thread::spawn(move || {
            let result = if index < 8 {
                call(&store, &["remove", "cursor", &name, "--purge"])
            } else {
                call(&store, &["add", "cursor", &name])
            };
            assert_eq!(code(&result), 0, "{name}: {}", stderr(&result));
        }));
    }
    for process in change {
        process.join().unwrap();
    }
    let catalog = separately::load_store(&base).unwrap();
    assert_eq!(catalog.len(), 8);
    for index in 0..12 {
        let profile = format!("catalog-{index}");
        let retained = index >= 8 || index % 2 == 1;
        let key = ("cursor".into(), profile.clone());
        assert_eq!(catalog.contains_key(&key), retained, "{profile}");
        assert_eq!(
            base.join("profiles/cursor").join(profile).is_dir(),
            retained
        );
    }
    assert!(base.join("store.lease").is_file());
    assert!(!base.join("store.lock").exists());
    for (_, name) in catalog.keys() {
        let removed = call(&base, &["remove", "cursor", name, "--purge"]);
        assert_eq!(code(&removed), 0, "{name}: {}", stderr(&removed));
    }
    std::fs::remove_dir_all(base).unwrap();
}

#[test]
fn readding_unregistered_profile_preserves_retained_data_and_store() {
    let h = home("retained-profile-no-overwrite");
    let name = format!("retained-{}", std::process::id());
    let add = call(&h, &["add", "cursor", &name]);
    assert_eq!(code(&add), 0, "{}", stderr(&add));
    let dir = h.join("profiles/cursor").join(&name);
    let retained = dir.join("data/account-state");
    std::fs::write(&retained, b"retained profile bytes").unwrap();
    let remove = call(&h, &["remove", "cursor", &name]);
    assert_eq!(code(&remove), 0, "{}", stderr(&remove));
    let before = std::fs::read(h.join("profiles.json")).unwrap();

    let add = call(&h, &["add", "cursor", &name]);
    assert_eq!(code(&add), 21, "{}", stderr(&add));
    assert!(
        stderr(&add).contains("choose a new name"),
        "{}",
        stderr(&add)
    );
    assert_eq!(std::fs::read(&retained).unwrap(), b"retained profile bytes");
    assert_eq!(std::fs::read(h.join("profiles.json")).unwrap(), before);
    assert_eq!(std::fs::read_dir(dir.parent().unwrap()).unwrap().count(), 1);

    let archive = h.join("retained-archive");
    std::fs::rename(&dir, &archive).unwrap();
    let add = call(&h, &["add", "cursor", &name]);
    assert_eq!(code(&add), 0, "{}", stderr(&add));
    assert!(
        !retained.exists(),
        "a newly registered profile must start fresh"
    );
    let remove = call(&h, &["remove", "cursor", &name, "--purge"]);
    assert_eq!(code(&remove), 0, "{}", stderr(&remove));
    assert_eq!(
        std::fs::read(archive.join("data/account-state")).unwrap(),
        b"retained profile bytes"
    );
}

#[cfg(unix)]
#[test]
fn add_refuses_a_dangling_profile_link_without_replacing_it() {
    let h = home("retained-profile-dangling");
    let parent = h.join("profiles/cursor");
    std::fs::create_dir_all(&parent).unwrap();
    let path = parent.join("linked");
    let target = h.join("missing");
    link_dir(&target, &path);
    let out = call(&h, &["add", "cursor", "linked"]);
    assert_eq!(code(&out), 21, "{}", stderr(&out));
    assert_eq!(std::fs::read_link(path).unwrap(), target);
    assert!(!h.join("profiles.json").exists());
}

#[test]
fn usage_without_args_exits_2() {
    let h = home("usage");
    let out = call(&h, &[]);
    assert_eq!(code(&out), 2);
    assert!(out.stdout.is_empty());
    assert!(stderr(&out).contains("USAGE"));
}

#[test]
fn explicit_help_uses_stdout_and_usage_errors_use_stderr() {
    let h = home("help-streams");
    let no_args = call(&h, &[]);
    assert_eq!(code(&no_args), 2);
    assert!(no_args.stdout.is_empty());
    assert!(stderr(&no_args).contains("USAGE"));
    assert!(stderr(&no_args).contains("separately list-recipes"));

    let unknown = call(&h, &["not-a-command"]);
    assert_eq!(code(&unknown), 2);
    assert!(unknown.stdout.is_empty());
    assert_eq!(unknown.stderr, no_args.stderr);

    for flag in ["-h", "--help"] {
        let help = call(&h, &[flag]);
        assert_eq!(code(&help), 0, "{flag}: {}", stderr(&help));
        assert!(help.stderr.is_empty(), "{flag}: {}", stderr(&help));
        assert_eq!(help.stdout, no_args.stderr, "{flag}");
        assert!(String::from_utf8_lossy(&help.stdout).contains("separately list-recipes"));
    }
}

#[test]
fn list_exits_0() {
    let h = home("list");
    let out = call(&h, &["list"]);
    assert_eq!(code(&out), 0);
    assert!(String::from_utf8_lossy(&out.stdout).contains("cursor"));
}

#[test]
fn doctor_reports_healthy_with_tools() {
    let h = home("doctor-ok");
    let tools = home("doctor-tools");
    for name in ["bwrap", "xdg-dbus-proxy"] {
        let p = tools.join(name);
        std::fs::write(&p, "#!/bin/sh\nexit 0\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
    }
    let out = bin()
        .args(["doctor"])
        .env("SEPARATELY_HOME", &h)
        .env("SEPARATELY_APPS_DIR", &h)
        .env("PATH", &tools)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(code(&out), 0, "{text}{}", stderr(&out));
    assert!(text.contains("ok   recipes: 7 valid"), "{text}");
    assert!(text.contains("ok   store file: no profiles yet"), "{text}");
}

#[cfg(target_os = "linux")]
#[test]
fn doctor_exits_11_without_bubblewrap() {
    let h = home("doctor-missing");
    let tools = home("doctor-empty");
    let out = bin()
        .args(["doctor"])
        .env("SEPARATELY_HOME", &h)
        .env("PATH", &tools)
        .output()
        .unwrap();
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert_eq!(code(&out), 11, "{text}");
    assert!(text.contains("fail bwrap:"), "{text}");
}

#[test]
fn plan_prints_deterministic_json() {
    let h = home("plan-json");
    let a = call(&h, &["plan", "cursor", "plan", "--dry-run", "--json"]);
    assert_eq!(code(&a), 0, "{}", stderr(&a));
    let b = call(&h, &["run", "cursor", "plan", "--dry-run", "--json"]);
    assert_eq!(code(&b), 0, "{}", stderr(&b));
    assert_eq!(a.stdout, b.stdout);
    let text = String::from_utf8_lossy(&a.stdout).into_owned();
    assert!(text.starts_with("{\"app\":\"cursor\",\"args\":["), "{text}");
    assert!(text.contains("\"oauth_mode\":\"custom-scheme\""), "{text}");
    assert!(text.contains("\"isolation_mode\":\"flag-only\""), "{text}");
    assert_eq!(text.lines().count(), 1, "{text}");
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
    let added = call(&h, &["add", "cursor", "dryrun"]);
    assert_eq!(code(&added), 0, "{}", stderr(&added));
    let out = call(&h, &["run", "cursor", "dryrun", "--dry-run"]);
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
            "binary",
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
    assert_eq!(code(&call(&h, &["add", "cursor", "escape"])), 0);
    let outside = home("escape-outside");
    let dir = h.join("profiles").join("cursor").join("escape");
    std::fs::remove_dir_all(&dir).unwrap();
    link_dir(&outside, &dir);
    let out = call(&h, &["remove", "cursor", "escape", "--purge"]);
    assert_eq!(code(&out), 21, "{}", stderr(&out));
    assert!(stderr(&out).contains("error[ISOLATION_BREACH_RISK]"));
    assert!(outside.exists());
    // Without --purge the entry is dropped and the external target survives.
    let out = call(&h, &["remove", "cursor", "escape"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(outside.exists());
    assert!(dir.symlink_metadata().is_ok());
}

#[test]
fn purge_refuses_running_profile_exits_30() {
    let h = home("locked");
    assert_eq!(code(&call(&h, &["add", "cursor", "locked"])), 0);
    let dir = h.join("profiles").join("cursor").join("locked");
    std::fs::write(dir.join("lock"), format!("{}\n", std::process::id())).unwrap();
    let out = call(&h, &["remove", "cursor", "locked", "--purge"]);
    assert_eq!(code(&out), 30, "{}", stderr(&out));
    assert!(stderr(&out).contains("error[PROFILE_LOCKED]"));
    assert!(dir.exists());
    std::fs::remove_file(dir.join("lock")).unwrap();
    let out = call(&h, &["remove", "cursor", "locked", "--purge"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    assert!(!dir.exists());
}

#[test]
fn purge_dry_run_is_read_only_and_lists_exact_targets() {
    let h = home("purge-dry-run");
    assert_eq!(code(&call(&h, &["add", "cursor", "alpha"])), 0);
    let dir = h.join("profiles").join("cursor").join("alpha");
    let data_file = dir.join("data/account-state");
    std::fs::write(&data_file, b"profile data").unwrap();
    let catalog = std::fs::read(h.join("profiles.json")).unwrap();
    let before_entries: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name())
        .collect();
    let out = call(&h, &["remove", "cursor", "alpha", "--purge", "--dry-run"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(
        text.contains(&format!("profile: {}", dir.display())),
        "{text}"
    );
    assert!(
        text.contains(&format!("data: {}", dir.join("data").display())),
        "{text}"
    );
    #[cfg(windows)]
    {
        assert!(
            text.contains("alpha.lnk") || text.contains("cursor-alpha.lnk"),
            "{text}"
        );
        assert!(
            text.contains(
                r"registry: HKCU\Software\Classes\AppUserModelId\Separately.StoreV1.cursor.alpha."
            ),
            "{text}"
        );
    }
    #[cfg(target_os = "macos")]
    assert!(text.contains("wrapper: "), "{text}");
    #[cfg(target_os = "linux")]
    assert!(text.contains("launcher: "), "{text}");
    assert_eq!(std::fs::read(h.join("profiles.json")).unwrap(), catalog);
    assert_eq!(std::fs::read(&data_file).unwrap(), b"profile data");
    let after_entries: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .map(|entry| entry.file_name())
        .collect();
    assert_eq!(before_entries.len(), after_entries.len());
    assert!(
        !h.join("store.lock").exists(),
        "dry-run created a store marker"
    );
    assert!(!std::fs::read_dir(&h).unwrap().flatten().any(|entry| entry
        .file_name()
        .to_string_lossy()
        .starts_with(".separately-purge-")));
    let removed = call(&h, &["remove", "cursor", "alpha", "--purge"]);
    assert_eq!(code(&removed), 0, "{}", stderr(&removed));
    assert!(!dir.exists());
}

#[cfg(any(unix, windows))]
#[test]
fn purge_dry_run_and_purge_preserve_external_canary_dirs() {
    let h = home("purge-dry-run-redirect");
    let outside = home("purge-dry-run-redirect-outside");
    assert_eq!(code(&call(&h, &["add", "cursor", "alpha"])), 0);
    let dir = h.join("profiles").join("cursor").join("alpha");
    let data = dir.join("data");
    std::fs::write(data.join("owned.txt"), b"owned").unwrap();
    let canary = outside.join("canary.txt");
    std::fs::write(&canary, b"external canary").unwrap();
    std::fs::rename(&data, dir.join("original-data")).unwrap();
    link_dir(&outside, &data);
    let catalog = std::fs::read(h.join("profiles.json")).unwrap();
    let preview = call(&h, &["remove", "cursor", "alpha", "--purge", "--dry-run"]);
    assert_eq!(code(&preview), 0, "{}", stderr(&preview));
    let text = String::from_utf8_lossy(&preview.stdout).into_owned();
    assert!(
        text.contains(&format!("profile: {}", dir.display())),
        "{text}"
    );
    assert_eq!(std::fs::read(&canary).unwrap(), b"external canary");
    assert_eq!(
        std::fs::read(dir.join("original-data/owned.txt")).unwrap(),
        b"owned"
    );
    assert_eq!(std::fs::read(h.join("profiles.json")).unwrap(), catalog);
    let purged = call(&h, &["remove", "cursor", "alpha", "--purge"]);
    assert_eq!(code(&purged), 0, "{}", stderr(&purged));
    assert!(!dir.exists());
    assert_eq!(std::fs::read(&canary).unwrap(), b"external canary");
    assert_eq!(
        std::fs::read_dir(&outside).unwrap().count(),
        1,
        "purge followed a nested symlink or junction"
    );
}

#[test]
fn remove_works_after_a_local_recipe_is_deleted() {
    let h = home("remove-missing-recipe");
    let recipes = h.join("recipes");
    std::fs::create_dir_all(&recipes).unwrap();
    let recipe = recipes.join("local-app.yaml");
    std::fs::write(
        &recipe,
        "schema: 1\nid: local-app\nname: Local App\nstatus: untested\noauth_mode: none\n\
         detect:\n  linux: [/opt/local-app]\n  macos: [/Applications/Local App.app]\n  windows: ['C:\\Local App\\Local.exe']\n\
         executables:\n  linux: [local-app]\n  macos: [/Applications/Local App.app/Contents/MacOS/Local]\n  windows: [Local.exe]\n\
         verification:\n  tier: untested\n  verified_os: []\n  last_verified: null\n",
    )
    .unwrap();
    let with_recipes = |args: &[&str]| {
        bin()
            .args(args)
            .env("SEPARATELY_HOME", &h)
            .env("XDG_DATA_HOME", &h)
            .env("SEPARATELY_APPS_DIR", &h)
            .env("SEPARATELY_RECIPES_DIR", &recipes)
            .output()
            .unwrap()
    };
    for name in ["work", "home"] {
        let added = with_recipes(&["add", "local-app", name]);
        assert_eq!(code(&added), 0, "{}", stderr(&added));
    }
    std::fs::remove_file(&recipe).unwrap();
    let preview = with_recipes(&["remove", "local-app", "work", "--purge", "--dry-run"]);
    assert_eq!(code(&preview), 0, "{}", stderr(&preview));
    let removed = with_recipes(&["remove", "local-app", "work", "--purge"]);
    assert_eq!(code(&removed), 0, "{}", stderr(&removed));
    assert!(!h.join("profiles/local-app/work").exists());
    let retained = with_recipes(&["remove", "local-app", "home"]);
    assert_eq!(code(&retained), 0, "{}", stderr(&retained));
    assert!(h.join("profiles/local-app/home/data").is_dir());
    assert!(separately::load_store(&h).unwrap().is_empty());
}

#[test]
fn child_exit_codes_do_not_collide_with_separately_failure_codes() {
    let h = home("child-exit-codes");
    assert_eq!(code(&call(&h, &["add", "cursor", "alpha"])), 0);
    let canary = common::canary_app();
    let run = |exit_code: &str| {
        bin()
            .args([
                "run",
                "cursor",
                "alpha",
                "--binary-path",
                canary.to_str().unwrap(),
            ])
            .env("SEPARATELY_HOME", &h)
            .env("XDG_DATA_HOME", &h)
            .env("SEPARATELY_APPS_DIR", &h)
            .env("CANARY_EXIT_CODE", exit_code)
            .output()
            .unwrap()
    };
    let colliding = run("10");
    assert_eq!(code(&colliding), 74, "{}", stderr(&colliding));
    assert!(
        stderr(&colliding).contains("launched app exited with status 10"),
        "{}",
        stderr(&colliding)
    );
    assert!(
        !stderr(&colliding).contains("error["),
        "{}",
        stderr(&colliding)
    );
    let non_colliding = run("5");
    assert_eq!(code(&non_colliding), 5, "{}", stderr(&non_colliding));
    assert!(!stderr(&non_colliding).contains("launched app exited with status"));
}

#[test]
fn commands_reject_unknown_flags_and_extra_positional_arguments() {
    let h = home("cli-fail-closed");
    assert_eq!(code(&call(&h, &["add", "cursor", "work"])), 0);
    let canary = common::canary_app();
    let canary_text = canary.to_string_lossy().into_owned();
    let cases: Vec<Vec<&str>> = vec![
        vec!["list", "--bogus"],
        vec!["list", "extra"],
        vec!["list-recipes", "--bogus"],
        vec!["doctor", "--bogus"],
        vec!["doctor", "--probe-env", "extra"],
        vec!["tray", "--bogus"],
        vec!["diff", "cursor", "work", "--bogus"],
        vec!["diff", "cursor", "work", "extra"],
        vec!["docs-gen", "--bogus"],
        vec!["docs-gen", "extra"],
        vec!["plan", "cursor", "work", "--sandbxo"],
        vec!["run", "cursor", "work", "--dry-run", "--sandbxo"],
        vec!["run", "cursor", "work", "extra", "--dry-run"],
        vec!["remove", "cursor", "work", "--dry-run", "--bogus"],
        vec!["wrapper-refresh", "cursor", "work", "extra"],
        vec!["--version", "extra"],
        vec!["--help", "extra"],
        vec!["probe", canary_text.as_str(), "--bogus"],
        vec!["probe", canary_text.as_str(), "--verify", "extra"],
        vec![
            "probe",
            canary_text.as_str(),
            "--verify",
            "--report",
            "a.json",
            "extra",
        ],
    ];
    let catalog = std::fs::read(h.join("profiles.json")).unwrap();
    for args in cases {
        let out = call(&h, &args);
        assert_eq!(code(&out), 2, "{args:?}: {}", stderr(&out));
        assert!(
            stderr(&out).contains("error[USAGE]"),
            "{args:?}: {}",
            stderr(&out)
        );
        assert_eq!(
            std::fs::read(h.join("profiles.json")).unwrap(),
            catalog,
            "{args:?}"
        );
    }
}

#[test]
fn failed_add_rolls_back_exits_31() {
    let h = home("rollback");
    let app_dir = h.join("profiles").join("cursor");
    std::fs::create_dir_all(&app_dir).unwrap();
    std::fs::write(app_dir.join("rollback"), "in the way").unwrap();
    let out = call(&h, &["add", "cursor", "rollback"]);
    assert_eq!(code(&out), 31, "{}", stderr(&out));
    let err = stderr(&out);
    assert!(err.contains("error[PARTIAL_SETUP_ROLLED_BACK]"), "{err}");
    let store = std::fs::read_to_string(h.join("profiles.json")).unwrap_or_default();
    assert!(!store.contains("\"rollback\""), "{store}");
}

#[test]
fn catalog_recovery_never_moves_a_directory_or_its_contents() {
    let h = home("catalog-is-a-directory");
    let catalog = h.join("profiles.json");
    std::fs::create_dir(&catalog).unwrap();
    let owned = catalog.join("user-file.txt");
    std::fs::write(&owned, b"keep this folder intact").unwrap();
    for args in [
        vec!["add", "cursor", "new"],
        vec!["tray"],
        vec!["diff", "cursor", "work"],
    ] {
        let result = call(&h, &args);
        let bytes = std::fs::read(&owned).ok();
        assert_eq!(
            code(&result),
            21,
            "{args:?}: {}; original folder retained: {}",
            stderr(&result),
            bytes.is_some()
        );
        assert_eq!(
            bytes.as_deref(),
            Some(b"keep this folder intact".as_slice())
        );
        assert!(corrupt_backups(&h).is_empty());
        assert!(!h.join("profiles/cursor/new").exists());
    }
}

#[test]
fn corrupt_store_is_reported_and_backed_up() {
    let h = home("corrupt");
    std::fs::write(h.join("profiles.json"), "{ not json").unwrap();
    let out = call(&h, &["add", "cursor", "corrupt"]);
    assert_eq!(code(&out), 13, "{}", stderr(&out));
    assert!(stderr(&out).contains("error[STORE_CORRUPT]"));
    let backups = corrupt_backups(&h);
    assert_eq!(backups.len(), 1, "{backups:?}");
    assert_eq!(std::fs::read_to_string(&backups[0]).unwrap(), "{ not json");
    let again = call(&h, &["add", "cursor", "corrupt"]);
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
    let plan = call(&h, &["run", "cursor", "readonly", "--dry-run"]);
    assert_eq!(code(&plan), 0, "{}", stderr(&plan));
    assert_eq!(
        std::fs::read_to_string(h.join("profiles.json")).unwrap(),
        "{ not json yet"
    );
    assert!(corrupt_backups(&h).is_empty());
}

#[test]
fn docs_gen_writes_and_checks_the_site() {
    let h = home("docsgen");
    let out_path = h.to_str().unwrap().to_string();
    let out = call(&h, &["docs-gen", "--out", out_path.as_str()]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let page = h.join("site/separately/apps/cursor/index.html");
    assert!(page.is_file());
    assert!(h.join("docs/generated/compatibility.md").is_file());
    assert!(h.join("site/separately/sitemap.xml").is_file());
    let check = call(&h, &["docs-gen", "--check", "--out", out_path.as_str()]);
    assert_eq!(code(&check), 0, "{}", stderr(&check));
    let html = std::fs::read_to_string(&page).unwrap();
    assert!(html.contains("separately add cursor work"), "{html}");
    let stale = format!("{html}\n<!-- stale -->\n");
    std::fs::write(&page, stale).unwrap();
    let check = call(&h, &["docs-gen", "--check", "--out", out_path.as_str()]);
    assert_eq!(code(&check), 12, "{}", stderr(&check));
    assert!(stderr(&check).contains("error[INVALID_INPUT]"));
    let regen = call(&h, &["docs-gen", "--out", out_path.as_str()]);
    assert_eq!(code(&regen), 0, "{}", stderr(&regen));
    let check = call(&h, &["docs-gen", "--check", "--out", out_path.as_str()]);
    assert_eq!(code(&check), 0, "{}", stderr(&check));
}

#[test]
fn docs_gen_reads_any_recipe_directory_and_updates_it() {
    fn recipe(id: &str, name: &str) -> String {
        format!(
            "schema: 1\nid: {id}\nname: {name}\nstatus: untested\noauth_mode: none\nverification:\n  tier: untested\n  verified_os: []\n  last_verified: null\nexecutables:\n  linux: [{id}]\ndetect:\n  linux: [/opt/{id}]\n"
        )
    }
    let h = home("docsgen-any-recipes");
    let recipes = h.join("recipes");
    std::fs::create_dir_all(&recipes).unwrap();
    let add_recipe = |file: &str, id: &str, label: &str| {
        std::fs::write(recipes.join(file), recipe(id, label)).unwrap();
    };
    add_recipe("random-notes.yaml", "random-notes", "Random Notes");
    let out_path = h.to_str().unwrap().to_string();
    let stale = call(&h, &["docs-gen", "--check", "--out", out_path.as_str()]);
    assert_eq!(code(&stale), 12, "{}", stderr(&stale));
    let out = call(&h, &["docs-gen", "--out", out_path.as_str()]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let page = h.join("site/separately/apps/random-notes/index.html");
    let html = std::fs::read_to_string(&page).unwrap();
    assert!(html.contains("Random Notes"), "{html}");
    let matrix = std::fs::read_to_string(h.join("docs/generated/compatibility.md")).unwrap();
    assert!(
        matrix.contains("| Random Notes | `random-notes` |"),
        "{matrix}"
    );
    let check = call(&h, &["docs-gen", "--check", "--out", out_path.as_str()]);
    assert_eq!(code(&check), 0, "{}", stderr(&check));

    add_recipe("random-draw.yaml", "random-draw", "Random Draw");
    let stale = call(&h, &["docs-gen", "--check", "--out", out_path.as_str()]);
    assert_eq!(code(&stale), 12, "{}", stderr(&stale));
    let updated = call(&h, &["docs-gen", "--out", out_path.as_str()]);
    assert_eq!(code(&updated), 0, "{}", stderr(&updated));
    assert!(h
        .join("site/separately/apps/random-draw/index.html")
        .is_file());
    let sitemap = std::fs::read_to_string(h.join("site/separately/sitemap.xml")).unwrap();
    assert!(
        sitemap.contains("/separately/apps/random-draw/"),
        "{sitemap}"
    );
}

#[test]
fn tray_refuses_a_corrupt_store_before_opening_the_ui() {
    let h = home("tray-corrupt");
    std::fs::write(h.join("profiles.json"), "{ not json").unwrap();
    let out = call(&h, &["tray"]);
    assert_eq!(code(&out), 13, "{}", stderr(&out));
    assert!(stderr(&out).contains("error[STORE_CORRUPT]"));
    assert_eq!(corrupt_backups(&h).len(), 1);
}

#[cfg(unix)]
#[test]
fn relative_binary_override_runs_the_installation_shown_in_the_preview() {
    use std::os::unix::fs::PermissionsExt;

    let root = home("relative-binary-selection");
    let store = root.join("store");
    let selected = root.join("selected installation");
    let alternate = root.join("another installation");
    let receipt = root.join("launch.txt");
    for (directory, name) in [(&selected, "selected"), (&alternate, "other")] {
        std::fs::create_dir(directory).unwrap();
        let executable = directory.join("cursor");
        std::fs::write(
            &executable,
            format!("#!/bin/sh\nprintf '%s' {name} > \"$APP_TEST_RECEIPT\"\n"),
        )
        .unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    let invoke = |args: &[&str]| {
        bin()
            .current_dir(&selected)
            .env("SEPARATELY_HOME", &store)
            .env("SEPARATELY_APPS_DIR", &root)
            .env("XDG_DATA_HOME", &root)
            .env("APP_TEST_RECEIPT", &receipt)
            .env("PATH", &alternate)
            .args(args)
            .output()
            .unwrap()
    };
    let setup = invoke(&["add", "cursor", "alpha"]);
    assert_eq!(code(&setup), 0, "{}", stderr(&setup));

    let launched = invoke(&["run", "cursor", "alpha", "--binary-path", "cursor"]);
    assert_eq!(code(&launched), 0, "{}", stderr(&launched));
    assert_eq!(
        std::fs::read_to_string(&receipt).unwrap(),
        "selected",
        "launch must use the selected installation, not a same-named installation from PATH"
    );
    std::fs::remove_file(&receipt).unwrap();

    for args in [
        vec![
            "plan",
            "cursor",
            "alpha",
            "--binary-path",
            "cursor",
            "--json",
        ],
        vec![
            "run",
            "cursor",
            "alpha",
            "--binary-path=cursor",
            "--dry-run",
            "--json",
        ],
    ] {
        let preview = invoke(&args);
        assert_eq!(code(&preview), 0, "{}", stderr(&preview));
        let output = String::from_utf8(preview.stdout).unwrap();
        assert!(
            output.contains(selected.join("cursor").to_str().unwrap()),
            "{output}"
        );
        assert!(!receipt.exists(), "preview launched the app");
    }

    let draft = invoke(&[
        "plan",
        "cursor",
        "alpha",
        "--binary-path",
        "not-installed",
        "--json",
    ]);
    assert_eq!(code(&draft), 0, "{}", stderr(&draft));
    assert!(String::from_utf8(draft.stdout)
        .unwrap()
        .contains(selected.join("not-installed").to_str().unwrap()));
    let missing = invoke(&["run", "cursor", "alpha", "--binary-path", "not-installed"]);
    assert_eq!(code(&missing), 10, "{}", stderr(&missing));
    assert!(!receipt.exists());
}

#[cfg(target_os = "linux")]
#[test]
fn path_discovery_preserves_native_filename_bytes() {
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::PermissionsExt;

    let root = home("native-path-selection");
    let store = root.join("store");
    let install = std::ffi::OsStr::from_bytes(b"install-\xff");
    let receipt = root.join("launch.txt");
    let actual = root.join(install);
    std::fs::create_dir(&actual).unwrap();
    let executable = actual.join("cursor");
    std::fs::write(
        &executable,
        b"#!/bin/sh\nprintf 'selected' > \"$APP_TEST_RECEIPT\"\n",
    )
    .unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    let invoke = |args: &[&str]| {
        bin()
            .current_dir(&root)
            .env("SEPARATELY_HOME", &store)
            .env("XDG_DATA_HOME", &root)
            .env("APP_TEST_RECEIPT", &receipt)
            .env("PATH", install)
            .args(args)
            .output()
            .unwrap()
    };
    let setup = invoke(&["add", "cursor", "alpha"]);
    assert_eq!(code(&setup), 0, "{}", stderr(&setup));
    let launched = invoke(&["run", "cursor", "alpha"]);
    assert_eq!(code(&launched), 0, "{}", stderr(&launched));
    assert_eq!(std::fs::read_to_string(&receipt).unwrap(), "selected");
    std::fs::remove_file(&receipt).unwrap();

    // The current sandbox plan accepts UTF-8 only. It must not substitute a
    // different filename or fall through to the ordinary launcher.
    let sandbox = invoke(&["run", "cursor", "alpha", "--sandbox"]);
    assert_eq!(code(&sandbox), 11, "{}", stderr(&sandbox));
    assert!(stderr(&sandbox).contains("executable path is not valid Unicode"));
    assert!(!receipt.exists());
}

#[test]
fn version_flag_prints_the_package_version() {
    let h = home("version");
    let out = call(&h, &["--version"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    assert!(text.starts_with("separately "), "{text}");
    assert!(text.trim().ends_with(env!("CARGO_PKG_VERSION")), "{text}");
}

#[test]
fn vscode_refuses_known_shared_data_overrides_without_touching_data() {
    let h = home("vscode-profile-overrides");
    assert_eq!(code(&call(&h, &["add", "vscode", "work"])), 0);
    let archive = h.join("portable VS Code");
    let (binary, product, marker) = if cfg!(target_os = "macos") {
        let bundle = archive.join("Visual Studio Code.app");
        (
            bundle.join("Contents/MacOS/Code"),
            bundle.join("Contents/Resources/app/product.json"),
            archive.join("code-portable-data"),
        )
    } else {
        (
            archive.join(if cfg!(windows) { "Code.exe" } else { "code" }),
            archive.join("resources/app/product.json"),
            archive.join("data"),
        )
    };
    std::fs::create_dir_all(binary.parent().unwrap()).unwrap();
    std::fs::create_dir_all(product.parent().unwrap()).unwrap();
    std::fs::write(&binary, b"not a runnable file").unwrap();
    std::fs::write(product, "{}").unwrap();
    let args = [
        "run",
        "vscode",
        "work",
        "--binary-path",
        binary.to_str().unwrap(),
    ];
    let command = |verb: &str| {
        let mut cmd = bin();
        cmd.arg(verb)
            .args(&args[1..])
            .env("SEPARATELY_HOME", &h)
            .env("SEPARATELY_APPS_DIR", &h)
            .env_remove("VSCODE_PORTABLE")
            .env_remove("VSCODE_APPDATA")
            .env_remove("VSCODE_DEV");
        cmd
    };

    let clean = command("plan").output().unwrap();
    assert_eq!(code(&clean), 0, "{}", stderr(&clean));
    for var in ["VSCODE_PORTABLE", "VSCODE_APPDATA", "VSCODE_DEV"] {
        for verb in ["run", "plan"] {
            let refused = command(verb)
                .env(var, "private-marker-not-for-output")
                .output()
                .unwrap();
            assert_eq!(code(&refused), 11, "{}", stderr(&refused));
            assert!(stderr(&refused).contains(var));
            assert!(!stderr(&refused).contains("private-marker-not-for-output"));
        }
    }
    std::fs::create_dir_all(&marker).unwrap();
    let sentinel = marker.join("existing-settings");
    std::fs::write(&sentinel, b"keep these bytes").unwrap();
    for verb in ["run", "plan"] {
        let refused = command(verb).output().unwrap();
        assert_eq!(code(&refused), 11, "{}", stderr(&refused));
        assert!(stderr(&refused).contains("Portable Mode"));
    }
    assert_eq!(std::fs::read(sentinel).unwrap(), b"keep these bytes");
    assert!(!h.join("profiles/vscode/work/lock").exists());
}

fn register_fixture_links(base: &Path, files: &[(&str, &Path)]) {
    let mut entries = separately::load_store(base).unwrap();
    let p = entries.get_mut(&("vscode".into(), "alpha".into())).unwrap();
    p.links.extend(
        files
            .iter()
            .map(|(path, src)| ((*path).into(), src.to_string_lossy().into_owned())),
    );
    separately::save_store(base, &entries).unwrap();
}

#[test]
fn unlink_refuses_to_delete_untracked_settings_or_replace_owned_bytes() {
    let base = home("unlink-untracked");
    let add = call(&base, &["add", "vscode", "alpha"]);
    assert_eq!(code(&add), 0, "{}", stderr(&add));
    let data = base.join("profiles/vscode/alpha/data");
    std::fs::create_dir_all(data.join("local")).unwrap();
    std::fs::write(data.join("local/settings.json"), b"private").unwrap();
    for suffix in [&[][..], &["--copy"][..]] {
        let mut cmd = vec!["unlink", "vscode", "alpha", "--share", "local"];
        cmd.extend(suffix);
        let result = call(&base, &cmd);
        assert_eq!(code(&result), 21, "{}", stderr(&result));
        assert_eq!(
            std::fs::read(data.join("local/settings.json")).unwrap(),
            b"private"
        );
    }
    let source = base.join("shared-settings.json");
    std::fs::write(&source, b"private").unwrap();
    register_fixture_links(&base, &[("local/settings.json", &source)]);
    let result = call(&base, &["unlink", "vscode", "alpha"]);
    assert_eq!(code(&result), 21, "{}", stderr(&result));
    assert_eq!(
        std::fs::read(data.join("local/settings.json")).unwrap(),
        b"private"
    );
    assert_eq!(std::fs::read(source).unwrap(), b"private");
}

#[test]
fn unlink_rejects_the_entire_mixed_batch_and_stages_an_independent_copy() {
    let base = home("unlink-managed");
    let add = call(&base, &["add", "vscode", "alpha"]);
    assert_eq!(code(&add), 0, "{}", stderr(&add));
    let data = base.join("profiles/vscode/alpha/data");
    let src = base.join("shared-settings.json");
    std::fs::write(&src, b"shared").unwrap();
    let target = data.join("settings.json");
    std::fs::hard_link(&src, &target).unwrap();
    std::fs::write(
        data.join("settings.separately-tmp"),
        b"legacy scratch is not ours",
    )
    .unwrap();
    register_fixture_links(&base, &[("settings.json", &src)]);
    let catalog = std::fs::read(base.join("profiles.json")).unwrap();
    let mixed = call(
        &base,
        &[
            "unlink",
            "vscode",
            "alpha",
            "--share",
            "settings.json,unregistered.json",
            "--copy",
        ],
    );
    assert_eq!(code(&mixed), 21, "{}", stderr(&mixed));
    assert_eq!(std::fs::read(base.join("profiles.json")).unwrap(), catalog);
    assert_eq!(std::fs::read(&target).unwrap(), b"shared");
    let guard = separately::ProfileRun::acquire(&base, "vscode", "alpha").unwrap();
    let busy = call(&base, &["unlink", "vscode", "alpha", "--copy"]);
    assert_eq!(code(&busy), 30, "{}", stderr(&busy));
    drop(guard);
    let copied = call(&base, &["unlink", "vscode", "alpha", "--copy"]);
    assert_eq!(code(&copied), 0, "{}", stderr(&copied));
    assert_eq!(std::fs::read(&target).unwrap(), b"shared");
    std::fs::write(&target, b"profile only").unwrap();
    assert_eq!(std::fs::read(src).unwrap(), b"shared");
    assert_eq!(
        std::fs::read(data.join("settings.separately-tmp")).unwrap(),
        b"legacy scratch is not ours"
    );
    assert!(!std::fs::read_dir(data).unwrap().flatten().any(|f| f
        .file_name()
        .to_string_lossy()
        .starts_with(".separately-unlink-")));
}

#[cfg(any(unix, windows))]
#[test]
fn unlink_refuses_redirected_parents_even_with_a_matching_hardlink() {
    let base = home("unlink-redirect");
    let add = call(&base, &["add", "vscode", "alpha"]);
    assert_eq!(code(&add), 0, "{}", stderr(&add));
    // mklink treats forward slashes in cmd.exe arguments as switches.
    let data = base
        .join("profiles")
        .join("vscode")
        .join("alpha")
        .join("data");
    let outside = base.join("not-profile-data");
    std::fs::create_dir(&outside).unwrap();
    let src = base.join("shared-settings.json");
    std::fs::write(&src, b"shared").unwrap();
    let outside_file = outside.join("settings.json");
    std::fs::hard_link(&src, &outside_file).unwrap();
    link_dir(&outside, &data.join("redirect"));
    register_fixture_links(&base, &[("redirect/settings.json", &src)]);
    let catalog = std::fs::read(base.join("profiles.json")).unwrap();
    let refused = call(&base, &["unlink", "vscode", "alpha"]);
    assert_eq!(code(&refused), 21, "{}", stderr(&refused));
    assert_eq!(std::fs::read(outside_file).unwrap(), b"shared");
    assert_eq!(std::fs::read(base.join("profiles.json")).unwrap(), catalog);
}

#[cfg(unix)]
#[test]
fn unlink_removes_only_the_original_registered_symlink_including_broken_links() {
    let base = home("unlink-owned-symlink");
    let add = call(&base, &["add", "vscode", "alpha"]);
    assert_eq!(code(&add), 0, "{}", stderr(&add));
    let data = base.join("profiles/vscode/alpha/data");
    let source = base.join("common-settings.json");
    let unrelated = base.join("other-settings.json");
    std::fs::write(&unrelated, b"unrelated").unwrap();
    let target = data.join("settings.json");
    std::os::unix::fs::symlink(&unrelated, &target).unwrap();
    register_fixture_links(&base, &[("settings.json", &source)]);
    let refused = call(&base, &["unlink", "vscode", "alpha"]);
    assert_eq!(code(&refused), 21, "{}", stderr(&refused));
    assert_eq!(std::fs::read_link(&target).unwrap(), unrelated);
    std::fs::remove_file(&target).unwrap();
    std::os::unix::fs::symlink(&source, &target).unwrap();
    let removed = call(&base, &["unlink", "vscode", "alpha"]);
    assert_eq!(code(&removed), 0, "{}", stderr(&removed));
    assert!(std::fs::symlink_metadata(&target).is_err());
    assert_eq!(std::fs::read(unrelated).unwrap(), b"unrelated");
}

#[cfg(any(unix, windows))]
#[test]
fn purge_refuses_redirected_profiles_root_without_touching_catalog_or_foreign_bytes() {
    let base = home("purge-redirected-root");
    let foreign = home("purge-redirected-root-outside");
    let out = call(&base, &["add", "cursor", "alpha"]);
    assert_eq!(code(&out), 0, "{}", stderr(&out));
    let profiles = base.join("profiles");
    let owned = base.join("profiles-before-test");
    std::fs::write(
        profiles
            .join("cursor")
            .join("alpha")
            .join("data")
            .join("owner.txt"),
        b"registered owner",
    )
    .unwrap();
    std::fs::rename(&profiles, &owned).unwrap();
    let outside = foreign.join("cursor").join("alpha");
    std::fs::create_dir_all(&outside).unwrap();
    let sentinel = outside.join("outside.txt");
    std::fs::write(&sentinel, b"unrelated profile").unwrap();
    link_dir(&foreign, &profiles);
    let catalog = std::fs::read(base.join("profiles.json")).unwrap();

    let preview = call(
        &base,
        &["remove", "cursor", "alpha", "--purge", "--dry-run"],
    );
    assert_eq!(code(&preview), 21, "{}", stderr(&preview));
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"unrelated profile");
    assert_eq!(std::fs::read(base.join("profiles.json")).unwrap(), catalog);

    let refused = call(&base, &["remove", "cursor", "alpha", "--purge"]);
    assert_eq!(code(&refused), 21, "{}", stderr(&refused));
    assert_eq!(std::fs::read(&sentinel).unwrap(), b"unrelated profile");
    assert_eq!(std::fs::read(base.join("profiles.json")).unwrap(), catalog);
    assert!(owned
        .join("cursor")
        .join("alpha")
        .join("data")
        .join("owner.txt")
        .is_file());

    let drop_entry = call(&base, &["remove", "cursor", "alpha"]);
    assert_eq!(code(&drop_entry), 0, "{}", stderr(&drop_entry));
    assert_eq!(std::fs::read(sentinel).unwrap(), b"unrelated profile");
    assert!(profiles.symlink_metadata().is_ok());
    assert!(separately::load_store(&base).unwrap().is_empty());
}

#[cfg(any(unix, windows))]
#[test]
fn purge_refuses_even_an_in_store_app_redirect_and_preserves_both_profiles() {
    let base = home("purge-redirected-app");
    assert_eq!(code(&call(&base, &["add", "cursor", "same"])), 0);
    assert_eq!(code(&call(&base, &["add", "vscode", "same"])), 0);
    let profiles = base.join("profiles");
    let archived = profiles.join("original-cursor");
    std::fs::rename(profiles.join("cursor"), &archived).unwrap();
    link_dir(&profiles.join("vscode"), &profiles.join("cursor"));
    let untouched = profiles
        .join("vscode")
        .join("same")
        .join("data")
        .join("sentinel.txt");
    std::fs::write(&untouched, b"vscode account").unwrap();
    let catalog = std::fs::read(base.join("profiles.json")).unwrap();
    let refused = call(&base, &["remove", "cursor", "same", "--purge"]);
    assert_eq!(code(&refused), 21, "{}", stderr(&refused));
    assert_eq!(std::fs::read(untouched).unwrap(), b"vscode account");
    assert_eq!(std::fs::read(base.join("profiles.json")).unwrap(), catalog);
    assert!(archived.join("same").exists());
}

#[cfg(any(unix, windows))]
#[test]
fn safely_purges_regular_profile_and_never_follows_its_nested_redirect() {
    let base = home("purge-regular-tree");
    let outside = home("purge-regular-tree-outside");
    assert_eq!(code(&call(&base, &["add", "cursor", "alpha"])), 0);
    assert_eq!(code(&call(&base, &["add", "cursor", "beta"])), 0);
    let data = base
        .join("profiles")
        .join("cursor")
        .join("alpha")
        .join("data");
    std::fs::write(data.join("ordinary.txt"), b"alpha data").unwrap();
    let sentinel = outside.join("not-ours.txt");
    std::fs::write(&sentinel, b"outside data").unwrap();
    link_dir(&outside, &data.join("nested-junction"));
    let success = call(&base, &["remove", "cursor", "alpha", "--purge"]);
    assert_eq!(code(&success), 0, "{}", stderr(&success));
    assert!(!data.exists());
    assert_eq!(std::fs::read(sentinel).unwrap(), b"outside data");
    let catalog = separately::load_store(&base).unwrap();
    assert!(catalog.contains_key(&("cursor".to_string(), "beta".to_string())));
    assert_eq!(catalog.len(), 1);
    assert!(!std::fs::read_dir(&base).unwrap().flatten().any(|v| v
        .file_name()
        .to_string_lossy()
        .starts_with(".separately-purge-")));
}

#[cfg(unix)]
#[test]
fn purge_accepts_the_explicit_store_alias_but_not_redirected_managed_children() {
    let base = home("purge-owned-alias");
    let alias = home("purge-owned-alias-name");
    std::fs::remove_dir(&alias).unwrap();
    link_dir(&base, &alias);
    assert_eq!(code(&call(&alias, &["add", "cursor", "alpha"])), 0);
    let removed = call(&alias, &["remove", "cursor", "alpha", "--purge"]);
    assert_eq!(code(&removed), 0, "{}", stderr(&removed));
    assert!(alias.symlink_metadata().unwrap().is_symlink());
    assert!(!base.join("profiles").join("cursor").join("alpha").exists());
    assert!(separately::load_store(&base).unwrap().is_empty());
}

#[test]
fn launch_refuses_an_unrecognized_hardlinked_marker_without_touching_the_foreign_file() {
    let store = home("launch-foreign-hardlink");
    assert_eq!(code(&call(&store, &["add", "cursor", "alpha"])), 0);
    let profile = store.join("profiles").join("cursor").join("alpha");
    let foreign = store.join("unrelated-receipt");
    std::fs::write(&foreign, b"unrelated original bytes").unwrap();
    std::fs::hard_link(&foreign, profile.join("lock")).unwrap();
    let binary = common::canary_app();
    let out = call(
        &store,
        &[
            "run",
            "cursor",
            "alpha",
            "--binary-path",
            binary.to_str().unwrap(),
        ],
    );
    assert_eq!(code(&out), 21, "{}", stderr(&out));
    assert_eq!(
        std::fs::read(&foreign).unwrap(),
        b"unrelated original bytes"
    );
    assert_eq!(
        std::fs::read(profile.join("lock")).unwrap(),
        b"unrelated original bytes"
    );
}

#[cfg(unix)]
#[test]
fn launch_refuses_a_symbolic_marker_without_overwriting_its_target() {
    let store = home("launch-redirected-marker");
    assert_eq!(code(&call(&store, &["add", "cursor", "alpha"])), 0);
    let profile = store.join("profiles").join("cursor").join("alpha");
    let foreign = store.join("separate-owner-file");
    std::fs::write(&foreign, b"foreign original bytes").unwrap();
    let lock = profile.join("lock");
    std::os::unix::fs::symlink(&foreign, &lock).unwrap();
    let binary = common::canary_app();
    let out = call(
        &store,
        &[
            "run",
            "cursor",
            "alpha",
            "--binary-path",
            binary.to_str().unwrap(),
        ],
    );
    assert_eq!(code(&out), 21, "{}", stderr(&out));
    assert_eq!(std::fs::read(&foreign).unwrap(), b"foreign original bytes");
    assert_eq!(std::fs::read_link(lock).unwrap(), foreign);
}

#[cfg(any(unix, windows))]
#[test]
fn launch_refuses_redirected_data_and_does_not_publish_a_runtime_marker() {
    let store = home("launch-redirected-data");
    let foreign = home("launch-redirected-data-outside");
    assert_eq!(code(&call(&store, &["add", "cursor", "alpha"])), 0);
    let profile = store.join("profiles").join("cursor").join("alpha");
    let data = profile.join("data");
    std::fs::rename(&data, profile.join("original-data")).unwrap();
    let sentinel = foreign.join("outside");
    std::fs::write(&sentinel, b"foreign data").unwrap();
    link_dir(&foreign, &data);
    let binary = common::canary_app();
    let out = call(
        &store,
        &[
            "run",
            "cursor",
            "alpha",
            "--binary-path",
            binary.to_str().unwrap(),
        ],
    );
    assert_eq!(code(&out), 21, "{}", stderr(&out));
    assert!(!profile.join("lock").exists());
    assert_eq!(std::fs::read(sentinel).unwrap(), b"foreign data");
    assert_eq!(std::fs::read_dir(foreign).unwrap().count(), 1);
}

#[test]
fn recognized_legacy_markers_block_live_owners_but_stale_ones_can_be_replaced() {
    let store = home("launch-legacy-marker");
    assert_eq!(code(&call(&store, &["add", "cursor", "alpha"])), 0);
    let lock = store
        .join("profiles")
        .join("cursor")
        .join("alpha")
        .join("lock");
    let legacy = format!("{}\n", std::process::id());
    std::fs::write(&lock, &legacy).unwrap();
    let binary = common::canary_app();
    let launch = || {
        call(
            &store,
            &[
                "run",
                "cursor",
                "alpha",
                "--binary-path",
                binary.to_str().unwrap(),
            ],
        )
    };
    let live = launch();
    assert_eq!(code(&live), 30, "{}", stderr(&live));
    assert_eq!(std::fs::read_to_string(&lock).unwrap(), legacy);
    std::fs::write(&lock, "2147483646\n").unwrap();
    let stale = launch();
    assert_eq!(code(&stale), 0, "{}", stderr(&stale));
    assert!(
        !lock.exists(),
        "runner should remove its own exact runtime marker"
    );
}

#[test]
fn completed_runner_leaves_a_replacement_runtime_marker_untouched() {
    let store = home("launch-replaced-marker");
    assert_eq!(code(&call(&store, &["add", "cursor", "alpha"])), 0);
    let lock = store
        .join("profiles")
        .join("cursor")
        .join("alpha")
        .join("lock");
    let guard = separately::ProfileRun::acquire(&store, "cursor", "alpha").unwrap();
    let original = std::fs::read_to_string(&lock).unwrap();
    assert_eq!(original.trim(), std::process::id().to_string());
    let old = lock.with_file_name("old-lock");
    std::fs::rename(&lock, &old).unwrap();
    // Identical text alone still does not prove file ownership.
    std::fs::write(&lock, &original).unwrap();
    drop(guard);
    assert_eq!(std::fs::read_to_string(&lock).unwrap(), original);
    assert_eq!(std::fs::read_to_string(&old).unwrap(), original);
}

#[cfg(any(unix, windows))]
#[test]
fn add_refuses_a_redirected_profiles_root_without_catalog_or_external_changes() {
    let store = home("add-redirected-profiles");
    let unrelated = home("add-redirected-profiles-unrelated");
    assert_eq!(code(&call(&store, &["add", "cursor", "baseline"])), 0);
    let profiles = store.join("profiles");
    let original = store.join("original-profiles");
    std::fs::rename(&profiles, &original).unwrap();
    std::fs::write(unrelated.join("sentinel"), b"separate data").unwrap();
    link_dir(&unrelated, &profiles);
    let before = std::fs::read(store.join("profiles.json")).unwrap();
    let prevented = call(&store, &["add", "cursor", "new-profile"]);
    assert_eq!(code(&prevented), 21, "{}", stderr(&prevented));
    assert_eq!(std::fs::read(store.join("profiles.json")).unwrap(), before);
    assert_eq!(
        std::fs::read(unrelated.join("sentinel")).unwrap(),
        b"separate data"
    );
    assert_eq!(std::fs::read_dir(&unrelated).unwrap().count(), 1);
    assert!(original
        .join("cursor")
        .join("baseline")
        .join("data")
        .is_dir());
}

#[cfg(any(unix, windows))]
#[test]
fn add_refuses_an_app_directory_redirect_even_to_another_managed_app() {
    let store = home("add-redirected-app");
    assert_eq!(code(&call(&store, &["add", "cursor", "existing"])), 0);
    assert_eq!(code(&call(&store, &["add", "vscode", "existing"])), 0);
    let profiles = store.join("profiles");
    let cursor = profiles.join("cursor");
    let vscode = profiles.join("vscode");
    std::fs::rename(&cursor, profiles.join("original-cursor")).unwrap();
    link_dir(&vscode, &cursor);
    let before = std::fs::read(store.join("profiles.json")).unwrap();
    let prevented = call(&store, &["add", "cursor", "other-profile"]);
    assert_eq!(code(&prevented), 21, "{}", stderr(&prevented));
    assert_eq!(std::fs::read(store.join("profiles.json")).unwrap(), before);
    assert!(!vscode.join("other-profile").exists());
    assert!(vscode.join("existing").join("data").is_dir());
}

#[test]
fn add_never_overwrites_an_existing_unregistered_empty_directory() {
    let store = home("add-existing-empty");
    assert_eq!(code(&call(&store, &["add", "cursor", "baseline"])), 0);
    let foreign = store.join("profiles").join("cursor").join("unregistered");
    std::fs::create_dir(&foreign).unwrap();
    let before = std::fs::read(store.join("profiles.json")).unwrap();
    let prevented = call(&store, &["add", "cursor", "unregistered"]);
    assert_eq!(code(&prevented), 21, "{}", stderr(&prevented));
    assert!(foreign.is_dir());
    assert_eq!(std::fs::read_dir(&foreign).unwrap().count(), 0);
    assert_eq!(std::fs::read(store.join("profiles.json")).unwrap(), before);
}

#[cfg(target_os = "linux")]
fn temp_recipe_run(base: &Path, args: &[&str]) -> Output {
    let recipes = base.join("recipes");
    std::fs::create_dir_all(&recipes).unwrap();
    std::fs::write(
        recipes.join("temp-demo.yaml"),
        "schema: 1\nid: temp-demo\nname: Temp demo\nstatus: untested\noauth_mode: none\n\
         detect:\n  linux: [/usr/bin/mktemp]\nexecutables:\n  linux: [/usr/bin/mktemp]\n\
         env:\n  TMPDIR: \"{profile_dir}/tmp/nested path\"\n\
         verification:\n  tier: untested\n  verified_os: []\n  last_verified: null\n",
    )
    .unwrap();
    bin()
        .args(args)
        .env("SEPARATELY_HOME", base)
        .env("XDG_DATA_HOME", base)
        .env("SEPARATELY_APPS_DIR", base)
        .env("SEPARATELY_RECIPES_DIR", recipes)
        .output()
        .unwrap()
}

#[cfg(target_os = "linux")]
#[test]
fn real_launch_initializes_distinct_profile_temp_dirs_but_dry_run_does_not() {
    let base = home("private-temp-init");
    for profile in ["alpha", "beta"] {
        let added = temp_recipe_run(&base, &["add", "temp-demo", profile]);
        assert_eq!(code(&added), 0, "{}", stderr(&added));
        let temp = base.join(format!("profiles/temp-demo/{profile}/data/tmp/nested path"));
        let plan = temp_recipe_run(&base, &["run", "temp-demo", profile, "--dry-run", "--json"]);
        assert_eq!(code(&plan), 0, "{}", stderr(&plan));
        assert!(String::from_utf8_lossy(&plan.stdout).contains(&*temp.to_string_lossy()));
        assert!(!temp.exists(), "dry run provisioned a temp directory");
        let first = temp_recipe_run(&base, &["run", "temp-demo", profile]);
        assert_eq!(code(&first), 0, "{}", stderr(&first));
        let created =
            |result: &Output| PathBuf::from(String::from_utf8_lossy(&result.stdout).trim());
        let first_path = created(&first);
        assert_eq!(first_path.parent(), Some(temp.as_path()));
        assert!(first_path.is_file());
        let again = temp_recipe_run(&base, &["run", "temp-demo", profile]);
        assert_eq!(code(&again), 0, "{}", stderr(&again));
        let again_path = created(&again);
        assert_eq!(again_path.parent(), Some(temp.as_path()));
        assert!(again_path.is_file());
        assert_ne!(again_path, first_path);
        assert!(
            first_path.is_file(),
            "reopen removed existing temp-state data"
        );
    }
    std::fs::remove_dir_all(base).unwrap();
}

#[cfg(target_os = "linux")]
#[test]
fn private_temp_launch_does_not_provision_a_redirected_directory() {
    let base = home("private-temp-redirect");
    let added = temp_recipe_run(&base, &["add", "temp-demo", "alpha"]);
    assert_eq!(code(&added), 0, "{}", stderr(&added));
    let other = base.join("unrelated");
    std::fs::create_dir(&other).unwrap();
    link_dir(&other, &base.join("profiles/temp-demo/alpha/data/tmp"));
    let start = temp_recipe_run(&base, &["run", "temp-demo", "alpha"]);
    assert_eq!(code(&start), 21, "{}", stderr(&start));
    assert!(!other.join("nested path").exists());
    assert!(!base.join("profiles/temp-demo/alpha/lock").exists());
    std::fs::remove_dir_all(base).unwrap();
}
