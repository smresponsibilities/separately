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

#[cfg(not(target_os = "macos"))]
#[test]
fn wrapper_refresh_is_explicitly_macos_only_and_never_creates_a_store() {
    let h = home("wrapper-only-macos");
    let absent = h.join("not-a-store");
    let result = call(&absent, &["wrapper-refresh", "cursor", "alpha"]);
    assert_eq!(code(&result), 20, "{}", stderr(&result));
    assert!(stderr(&result).contains("only available on macOS"));
    assert!(
        !absent.exists(),
        "unsupported command touched the profile store"
    );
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
