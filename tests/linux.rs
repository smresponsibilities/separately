#![cfg(target_os = "linux")]

mod common;

use separately::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn tmp(name: &str) -> PathBuf {
    common::isolated_host_dirs();
    let d = std::env::temp_dir().join(format!("separately-linux-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn telegram_launcher_uses_private_cwd_and_preserves_callers_files() {
    use std::os::unix::fs::PermissionsExt;

    let root = tmp("telegram-private-cwd");
    let cwd = root.join("caller with files");
    let store = root.join("private profile store");
    let menu = root.join("menu");
    let recipes = root.join("recipes");
    fs::create_dir_all(cwd.join("tdata")).unwrap();
    for item in ["data", "data_config", "tdata/config"] {
        fs::write(cwd.join(item), format!("unrelated caller: {item}")).unwrap();
    }
    let bin = cwd.join("telegram-fixture");
    fs::write(
        &bin,
        "#!/bin/sh\n[ \"$1\" = -workdir ] && [ \"$PWD\" = \"$2\" ] || exit 7\n\
         [ ! -f data ] && [ ! -f data_config ] && [ ! -f tdata/config ] || exit 8\n\
         printf '%s\\n' \"$PWD\" > launch-receipt\n",
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
    let invoke = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_separately"))
            .current_dir(&cwd)
            .args(args)
            .env("SEPARATELY_HOME", &store)
            .env("SEPARATELY_RECIPES_DIR", &recipes)
            .env("XDG_DATA_HOME", &menu)
            .output()
            .unwrap()
    };
    for profile in ["work", "personal"] {
        let expected = store.join("profiles/telegram").join(profile).join("data");
        let add = invoke(&["add", "telegram", profile]);
        assert!(add.status.success(), "{add:?}");
        let plan = invoke(&[
            "plan",
            "telegram",
            profile,
            "--json",
            "--binary-path",
            "./telegram-fixture",
        ]);
        assert!(plan.status.success(), "{plan:?}");
        assert!(
            String::from_utf8_lossy(&plan.stdout)
                .contains(&format!("\"binary\":\"{}\"", bin.display())),
            "{plan:?}"
        );
        assert!(
            String::from_utf8_lossy(&plan.stdout)
                .contains(&format!("\"working_dir\":\"{}\"", expected.display())),
            "{plan:?}"
        );
        for _ in 0..2 {
            let run = invoke(&[
                "run",
                "telegram",
                profile,
                "--binary-path",
                "./telegram-fixture",
            ]);
            assert!(run.status.success(), "{run:?}");
        }
        assert_eq!(
            fs::read_to_string(expected.join("launch-receipt"))
                .unwrap()
                .trim(),
            expected.to_str().unwrap()
        );
    }
    let protected = store.join("profiles/telegram/work/data");
    let retained = protected.with_file_name("retained");
    fs::rename(&protected, &retained).unwrap();
    std::os::unix::fs::symlink(&cwd, &protected).unwrap();
    let refused = invoke(&[
        "run",
        "telegram",
        "work",
        "--binary-path",
        "./telegram-fixture",
    ]);
    assert_eq!(refused.status.code(), Some(21), "{refused:?}");
    assert!(!cwd.join("launch-receipt").exists());
    for item in ["data", "data_config", "tdata/config"] {
        assert_eq!(
            fs::read_to_string(cwd.join(item)).unwrap(),
            format!("unrelated caller: {item}")
        );
    }
}

#[test]
fn telegram_sandbox_explicitly_chooses_the_mounted_private_working_dir() {
    let data = PathBuf::from("/tmp/separately-test/private-data");
    let home = data.join("home");
    let args = sandbox_args(&SandboxInputs {
        home,
        data_dir: data.clone(),
        working_dir: Some(data.clone()),
        exe: "/usr/bin/telegram-desktop".into(),
        args: vec!["-workdir".into(), data.to_string_lossy().into_owned()],
        wayland: None,
        x11: false,
        dri: false,
        dbus_host: None,
        dbus_sandbox: None,
        exe_ro_bind: None,
        extra_binds: vec![],
        lang: "C.UTF-8".into(),
        env: vec![],
    });
    let cwd = args.iter().position(|arg| arg == "--chdir").unwrap();
    assert_eq!(args[cwd + 1], data.to_str().unwrap());
    assert_eq!(args[cwd + 2], "--");
    assert!(args[..cwd]
        .windows(3)
        .any(|args| { args == ["--bind", data.to_str().unwrap(), data.to_str().unwrap()] }));
}

/// Parallel tests can inherit a writable descriptor while another test copies
/// the binary, so exec can briefly return ETXTBSY after fs::copy returns.
fn run_copied_binary(
    executable: &Path,
    args: &[&str],
    store: &Path,
    menu: &Path,
) -> std::process::Output {
    use std::io::ErrorKind;
    use std::time::{Duration, Instant};
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let output = Command::new(executable)
            .args(args)
            .env("SEPARATELY_HOME", store)
            .env("XDG_DATA_HOME", menu)
            .output();
        match output {
            Ok(output) => return output,
            Err(error)
                if error.kind() == ErrorKind::ExecutableFileBusy && Instant::now() < deadline =>
            {
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(error) => panic!("run copied separately executable: {error}"),
        }
    }
}

#[test]
fn failed_purge_keeps_registered_native_launcher_and_profile_reopens() {
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    let lab = tmp("purge-keeps-native-launcher");
    let store = lab.join("store");
    let recipes = lab.join("recipes");
    let menu = lab.join("menu");
    let vendor = lab.join("safe-editor");
    fs::create_dir(&recipes).unwrap();
    fs::write(
        &vendor,
        "#!/bin/sh\nprintf 'reopened' > \"$PRIVATE_DATA/reopened\"\n",
    )
    .unwrap();
    fs::set_permissions(&vendor, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        recipes.join("safe-editor.yaml"),
        format!(
            "schema: 1\nid: safe-editor\nname: Safe Editor\nstatus: untested\noauth_mode: none\n\
             detect:\n  linux: [{}]\nexecutables:\n  linux: [{}]\n\
             env:\n  PRIVATE_DATA: \"{{profile_dir}}\"\n\
             verification:\n  tier: untested\n  verified_os: []\n  last_verified: null\n",
            vendor.display(),
            vendor.display()
        ),
    )
    .unwrap();
    let invoke = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_separately"))
            .args(args)
            .env("SEPARATELY_HOME", &store)
            .env("SEPARATELY_RECIPES_DIR", &recipes)
            .env("XDG_DATA_HOME", &menu)
            .output()
            .unwrap()
    };
    let result = invoke(&["add", "safe-editor", "work"]);
    assert!(result.status.success(), "{result:?}");
    let parent = store.join("profiles/safe-editor");
    let data = parent.join("work/data");
    let catalog = fs::read(store.join("profiles.json")).unwrap();
    fs::write(data.join("account-state"), b"original account state").unwrap();
    let launcher = fs::read_dir(menu.join("applications"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|entry| entry.extension().is_some_and(|ext| ext == "desktop"))
        .unwrap();
    let launcher_bytes = fs::read(&launcher).unwrap();
    let original_mode = fs::metadata(&parent).unwrap().permissions();
    // Only this disposable profile's parent denies renames. Both the catalog
    // and the launcher stay writable, so a partial rollback would be visible.
    fs::set_permissions(&parent, fs::Permissions::from_mode(0o555)).unwrap();
    let denied = fs::create_dir(parent.join("permission-check"));
    if denied.is_ok() {
        // A root test process can bypass this OS condition.
        fs::set_permissions(&parent, original_mode).unwrap();
        fs::remove_dir_all(lab).unwrap();
        return;
    }
    assert_eq!(
        denied.unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    let failed = invoke(&["remove", "safe-editor", "work", "--purge"]);
    fs::set_permissions(&parent, original_mode).unwrap();
    assert_eq!(failed.status.code(), Some(31), "{failed:?}");
    assert!(String::from_utf8_lossy(&failed.stderr).contains("purge quarantine move"));
    assert_eq!(fs::read(store.join("profiles.json")).unwrap(), catalog);
    assert_eq!(
        fs::read(data.join("account-state")).unwrap(),
        b"original account state"
    );
    assert_eq!(
        fs::read(&launcher).expect("rollback must preserve the native launcher"),
        launcher_bytes
    );
    let gio = which("gio");
    if std::env::var_os("GITHUB_ACTIONS").is_some() {
        assert!(gio.is_some(), "hosted Linux must install gio");
    }
    if let Some(gio) = gio {
        let launch = Command::new(gio)
            .args(["launch", launcher.to_str().unwrap()])
            .output()
            .unwrap();
        assert!(launch.status.success(), "{launch:?}");
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut reopened = false;
        while Instant::now() < deadline {
            let marker = fs::read(data.join("reopened")).ok();
            if marker.as_deref() == Some(b"reopened") && !parent.join("work/lock").exists() {
                reopened = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        assert!(
            reopened,
            "same native launcher must reopen the original profile"
        );
    }
    let purged = invoke(&["remove", "safe-editor", "work", "--purge"]);
    assert!(purged.status.success(), "{purged:?}");
    assert!(!launcher.exists());
    assert!(!data.exists());
    assert!(load_store(&store).unwrap().is_empty());
    fs::remove_dir_all(lab).unwrap();
}

#[test]
fn desktop_profile_stays_locked_after_its_launcher_exits() {
    check_desktop_handoff_lease(false);
}

#[test]
fn desktop_worker_keeps_profile_locked_if_separately_crashes() {
    check_desktop_handoff_lease(true);
}

fn check_desktop_handoff_lease(crash_controller: bool) {
    use std::os::unix::fs::PermissionsExt;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    let lab = tmp(if crash_controller {
        "launcher-crash-lease"
    } else {
        "launcher-handoff-lease"
    });
    let store = lab.join("store");
    let recipes = lab.join("recipes");
    let vendor = lab.join("editor-launcher");
    let leader = lab.join("leader-pid");
    let ready = lab.join("worker-ready");
    let release = lab.join("release-worker");
    struct ReleaseOnDrop(PathBuf);
    impl Drop for ReleaseOnDrop {
        fn drop(&mut self) {
            let _ = fs::write(&self.0, b"stop fixture");
        }
    }
    let _cleanup = ReleaseOnDrop(release.clone());
    fs::create_dir(&recipes).unwrap();
    fs::write(
        &vendor,
        r#"#!/bin/sh
printf '%s' "$$" > "$FIXTURE_LEADER"
(
    printf 'ready' > "$FIXTURE_READY"
    while [ ! -e "$FIXTURE_RELEASE" ]; do /bin/sleep 0.02; done
    printf 'worker finished' > "$PRIVATE_DATA/finished"
) </dev/null >/dev/null 2>&1 &
exit 0
"#,
    )
    .unwrap();
    fs::set_permissions(&vendor, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        recipes.join("cursor.yaml"),
        format!(
            "schema: 1\nid: cursor\nname: Handoff Editor\nstatus: untested\noauth_mode: none\n\
         detect:\n  linux: [{}]\nexecutables:\n  linux: [{}]\n\
         env:\n  PRIVATE_DATA: \"{{profile_dir}}\"\n\
         verification:\n  tier: untested\n  verified_os: []\n  last_verified: null\n",
            vendor.display(),
            vendor.display()
        ),
    )
    .unwrap();
    let invoker = |args: &[&str]| {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_separately"));
        cmd.args(args)
            .env("SEPARATELY_HOME", &store)
            .env("SEPARATELY_RECIPES_DIR", &recipes)
            .env("XDG_DATA_HOME", lab.join("menu"))
            .env("FIXTURE_LEADER", &leader)
            .env("FIXTURE_READY", &ready)
            .env("FIXTURE_RELEASE", &release)
            .stdin(Stdio::null());
        cmd
    };
    let added = invoker(&["add", "cursor", "work"]).output().unwrap();
    assert!(added.status.success(), "{added:?}");
    let mut running = invoker(&["run", "cursor", "work"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let until = Instant::now() + Duration::from_secs(8);
    let await_event = |f: &dyn Fn() -> bool| {
        while !f() {
            assert!(Instant::now() < until, "timed out in handoff fixture");
            std::thread::sleep(Duration::from_millis(15));
        }
    };
    await_event(&|| ready.exists());
    let pid = fs::read_to_string(&leader).unwrap();
    await_event(&|| !Path::new("/proc").join(pid.as_str()).exists());
    std::thread::sleep(Duration::from_millis(100));
    let assert_menu = |active: bool| {
        let menu = tray_menu(&store).unwrap();
        let state = if active { " - running" } else { " - stopped" };
        assert!(
            menu.items.iter().any(|item| matches!(
                item, TrayMenuItem::Header(text)
                    if text.starts_with("Cursor / work") && text.ends_with(state)
            )),
            "{menu:?}"
        );
        for label in ["Launch Cursor (work)", "Purge Cursor (work)"] {
            assert!(
                menu.items.iter().any(|item| matches!(
                    item, TrayMenuItem::Action { label: actual, enabled, .. }
                        if actual == label && *enabled != active
                )),
                "{menu:?}"
            );
        }
    };
    let controller_stat = PathBuf::from(format!("/proc/{}/stat", running.id()));
    let controller_is_zombie = || {
        fs::read_to_string(&controller_stat)
            .ok()
            .and_then(|stat| {
                stat.rsplit_once(") ")
                    .map(|(_, fields)| fields.starts_with("Z "))
            })
            .unwrap_or(false)
    };
    if crash_controller {
        running.kill().unwrap();
        // Do not call wait/try_wait until after recovery. The kernel still
        // exposes this PID, but the controller can no longer hold resources.
        await_event(&controller_is_zombie);
        assert_eq!(running_profiles(&store, "cursor"), ["work"]);
        assert_menu(true);
        let oauth = oauth_run_warning(&store, &find_recipe("cursor").unwrap(), "second")
            .expect("first login warning");
        assert!(oauth.contains("profile is running: work"), "{oauth}");
    }
    let refused = invoker(&["remove", "cursor", "work", "--purge"])
        .output()
        .unwrap();
    assert_eq!(
        refused.status.code(),
        Some(30),
        "purge while worker runs: {refused:?}"
    );
    let mut duplicate = invoker(&["run", "cursor", "work"])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let duplicate_status = loop {
        if let Some(status) = duplicate.try_wait().unwrap() {
            break status;
        }
        if Instant::now() >= until {
            let _ = duplicate.kill();
            let _ = duplicate.wait();
            panic!("duplicate launch started instead of rejecting the active worker");
        }
        std::thread::sleep(Duration::from_millis(15));
    };
    assert_eq!(
        duplicate_status.code(),
        Some(30),
        "duplicate launch: {duplicate_status}"
    );
    let purge = invoker(&["remove", "cursor", "work", "--purge"])
        .output()
        .unwrap();
    let data = store.join("profiles/cursor/work/data");
    let retained = data.exists();
    fs::write(&release, b"finish").unwrap();
    let until_done = Instant::now() + Duration::from_secs(8);
    if !crash_controller {
        let status = loop {
            if let Some(status) = running.try_wait().unwrap() {
                break status;
            }
            if Instant::now() >= until_done {
                let _ = running.kill();
                let _ = running.wait();
                panic!("desktop profile guard did not release after worker exit");
            }
            std::thread::sleep(Duration::from_millis(15));
        };
        assert!(status.success());
    }
    assert_eq!(purge.status.code(), Some(30),
        "purge must keep the profile locked while the ordinary worker is alive; retained={retained}; {purge:?}");
    assert!(retained);
    // The crash case has no controller to wait on. Observe the worker's
    // final write, then allow the OS to close its inherited lease.
    let finished = data.join("finished");
    await_event(&|| fs::read_to_string(&finished).is_ok_and(|text| text == "worker finished"));
    if crash_controller {
        let worker_lease = store.join("lifecycle-locks/cursor/.work.desktop-worker");
        await_event(&|| fs::File::open(&worker_lease).is_ok_and(|lease| lease.try_lock().is_ok()));
        let reopened = invoker(&["run", "cursor", "work"]).output().unwrap();
        assert!(reopened.status.success(), "{reopened:?}");
        assert_eq!(fs::read(&finished).unwrap(), b"worker finished");
        assert!(locked_pids(&store, "cursor", "work").is_empty());
        assert!(running_profiles(&store, "cursor").is_empty());
        assert_menu(false);
        let oauth = oauth_run_warning(&store, &find_recipe("cursor").unwrap(), "second")
            .expect("first login warning");
        assert!(!oauth.contains("profile is running: work"), "{oauth}");
    }
    let after = loop {
        let outcome = invoker(&["remove", "cursor", "work", "--purge"])
            .output()
            .unwrap();
        if outcome.status.code() != Some(30) || Instant::now() >= until_done {
            break outcome;
        }
        std::thread::sleep(Duration::from_millis(15));
    };
    assert!(after.status.success(), "{after:?}");
    assert!(!data.exists());
    if crash_controller {
        assert!(
            controller_is_zombie(),
            "must recover before the original PID is reaped"
        );
    }
    assert_eq!(running.wait().unwrap().success(), !crash_controller);
}

#[test]
fn profile_reopens_after_a_stale_non_executable_installation() {
    use std::os::unix::fs::{symlink, PermissionsExt};

    let home = tmp("profile-executable-fallback");
    let store = home.join("store");
    let menu = home.join("menu");
    let recipes = home.join("recipes");
    let stale = home.join("stale");
    let installed = home.join("installed");
    for dir in [&recipes, &stale, &installed] {
        fs::create_dir(dir).unwrap();
    }
    let disabled = stale.join("disabled-install");
    let shadow = stale.join("vendor-editor");
    for path in [&disabled, &shadow] {
        fs::write(path, "retired installation").unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o644)).unwrap();
    }
    let vendor = installed.join("actual-editor");
    fs::write(
        &vendor,
        "#!/bin/sh\nprintf '%s\\n' reopened >> \"$PRIVATE_DATA/receipt\"\n",
    )
    .unwrap();
    fs::set_permissions(&vendor, fs::Permissions::from_mode(0o755)).unwrap();
    let sh = installed.join("vendor-editor");
    symlink(&vendor, &sh).unwrap();
    fs::write(
        recipes.join("vendor-editor.yaml"),
        format!(
            "schema: 1\nid: vendor-editor\nname: Vendor Editor\nstatus: untested\noauth_mode: none\n\
             detect:\n  linux: [{}]\nexecutables:\n  linux: [{}, vendor-editor]\n\
             env:\n  PRIVATE_DATA: \"{{profile_dir}}\"\n\
             verification:\n  tier: untested\n  verified_os: []\n  last_verified: null\n",
            installed.display(),
            disabled.display(),
        ),
    )
    .unwrap();
    let path = std::env::join_paths([&stale, &installed]).unwrap();
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_separately"))
            .args(args)
            .env("HOME", &home)
            .env("XDG_DATA_HOME", &menu)
            .env("SEPARATELY_HOME", &store)
            .env("SEPARATELY_RECIPES_DIR", &recipes)
            .env("PATH", &path)
            .output()
            .unwrap()
    };
    let added = run(&["add", "vendor-editor", "work"]);
    assert!(added.status.success(), "{:?}", added);
    for _ in 0..2 {
        let opened = run(&["run", "vendor-editor", "work"]);
        assert!(opened.status.success(), "{:?}", opened);
    }
    let receipt = store.join("profiles/vendor-editor/work/data/receipt");
    assert_eq!(
        fs::read_to_string(&receipt).unwrap(),
        "reopened\nreopened\n"
    );
    assert_eq!(
        fs::read_to_string(&disabled).unwrap(),
        "retired installation"
    );
    assert_eq!(fs::read_to_string(&shadow).unwrap(), "retired installation");

    // An explicit user-selected path is never substituted with a different
    // executable, and losing all usable installs leaves existing data alone.
    let explicit = run(&[
        "run",
        "vendor-editor",
        "work",
        "--binary-path",
        disabled.to_str().unwrap(),
    ]);
    assert_eq!(explicit.status.code(), Some(11), "{:?}", explicit);
    fs::set_permissions(&vendor, fs::Permissions::from_mode(0o644)).unwrap();
    let missing = run(&["run", "vendor-editor", "work"]);
    assert_eq!(missing.status.code(), Some(10), "{:?}", missing);
    let error = String::from_utf8(missing.stderr).unwrap();
    assert!(error.contains("BINARY_NOT_FOUND"), "{error}");
    for checked in [&disabled, &shadow, &sh] {
        assert!(error.contains(checked.to_str().unwrap()), "{error}");
    }
    assert_eq!(
        fs::read_to_string(&receipt).unwrap(),
        "reopened\nreopened\n"
    );
}

#[test]
fn malformed_launch_options_never_start_an_app_or_fall_back_to_its_default() {
    use std::os::unix::fs::PermissionsExt;

    let lab = tmp("launch-invalid-options");
    let store = lab.join("store");
    let recipes = lab.join("recipes");
    fs::create_dir(&recipes).unwrap();
    let target = lab.join("requested-app");
    let receipt = lab.join("actual-launch");
    fs::write(
        &target,
        "#!/bin/sh\nprintf 'launched\\n' >> \"$LAUNCH_RECEIPT\"\n",
    )
    .unwrap();
    fs::set_permissions(&target, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        recipes.join("launch-fixture.yaml"),
        format!(
            "schema: 1\nid: launch-fixture\nname: Launch Fixture\nstatus: untested\noauth_mode: none\n\
             detect:\n  linux: [{}]\nexecutables:\n  linux: [{}]\n\
             verification:\n  tier: untested\n  verified_os: []\n  last_verified: null\n",
            target.display(),
            target.display(),
        ),
    )
    .unwrap();
    let invoke = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_separately"))
            .args(args)
            .env("SEPARATELY_HOME", &store)
            .env("SEPARATELY_RECIPES_DIR", &recipes)
            .env("XDG_DATA_HOME", lab.join("menu"))
            .env("LAUNCH_RECEIPT", &receipt)
            .output()
            .unwrap()
    };
    let add = invoke(&["add", "launch-fixture", "work"]);
    assert!(add.status.success(), "{add:?}");
    let catalog = fs::read(store.join("profiles.json")).unwrap();
    let path = target.to_str().unwrap();
    for (args, option) in [
        (
            vec![
                "run",
                "launch-fixture",
                "work",
                "--sandox",
                "--binary-path",
                path,
            ],
            "--sandox",
        ),
        (
            vec!["run", "launch-fixture", "work", "--binary-path"],
            "--binary-path",
        ),
        (
            vec![
                "run",
                "launch-fixture",
                "work",
                "--binary-path",
                "--dry-run",
            ],
            "--binary-path",
        ),
        (
            vec!["run", "launch-fixture", "work", "--binary-path", ""],
            "--binary-path",
        ),
        (
            vec![
                "run",
                "launch-fixture",
                "work",
                "--binary-path",
                path,
                "--binary-path",
                path,
            ],
            "--binary-path",
        ),
        (vec!["run", "launch-fixture", "work", "--json"], "--json"),
        (
            vec!["run", "launch-fixture", "work", "--sandbox=false"],
            "--sandbox",
        ),
        (
            vec![
                "run",
                "launch-fixture",
                "work",
                "--class=separately-other-profile",
            ],
            "--class",
        ),
        (
            vec!["plan", "launch-fixture", "work", "--sandox"],
            "--sandox",
        ),
    ] {
        let result = invoke(&args);
        assert_eq!(result.status.code(), Some(2), "{args:?}: {result:?}");
        let error = String::from_utf8(result.stderr).unwrap();
        assert!(
            error.contains("USAGE") && error.contains(option),
            "{error}"
        );
        assert!(
            !receipt.exists(),
            "invalid options started an app: {args:?}"
        );
        assert_eq!(fs::read(store.join("profiles.json")).unwrap(), catalog);
        assert!(locked_pids(&store, "launch-fixture", "work").is_empty());
    }

    let preview = invoke(&[
        "run",
        "launch-fixture",
        "work",
        "--binary-path",
        path,
        "--dry-run",
        "--json",
    ]);
    assert!(preview.status.success(), "{preview:?}");
    let inline = format!("--binary-path={path}");
    let planned = invoke(&["plan", "launch-fixture", "work", &inline, "--json"]);
    assert!(planned.status.success(), "{planned:?}");
    assert_eq!(planned.stdout, preview.stdout);
    assert!(String::from_utf8(preview.stdout).unwrap().contains(path));
    assert!(!receipt.exists());
    let opened = invoke(&["run", "launch-fixture", "work", "--binary-path", path]);
    assert!(opened.status.success(), "{opened:?}");
    assert_eq!(fs::read(&receipt).unwrap(), b"launched\n");
    fs::remove_dir_all(lab).unwrap();
}

#[test]
fn checked_profile_proxy_wins_in_actual_launch_and_sandbox_plan() {
    use std::os::unix::fs::PermissionsExt;

    let lab = tmp("profile-proxy-precedence");
    let store = lab.join("store");
    let recipes = lab.join("recipes");
    let vendor = lab.join("editor");
    fs::create_dir(&recipes).unwrap();
    fs::write(
        &vendor,
        "#!/bin/sh\nprintf '%s\\n' \"$HTTP_PROXY\" \"$HTTPS_PROXY\" \"$http_proxy\" \"$https_proxy\" \"$NO_PROXY\" \"$AUX_SETTING\"\n",
    )
    .unwrap();
    fs::set_permissions(&vendor, fs::Permissions::from_mode(0o755)).unwrap();
    fs::write(
        recipes.join("proxy-editor.yaml"),
        format!(
            "schema: 1\nid: proxy-editor\nname: Proxy Editor\nstatus: untested\noauth_mode: none\n\
             detect:\n  linux: [{}]\nexecutables:\n  linux: [{}]\n\
             env:\n  HTTP_PROXY: http://z-recipe.test:8080\n\
             verification:\n  tier: untested\n  verified_os: []\n  last_verified: null\n",
            vendor.display(),
            vendor.display(),
        ),
    )
    .unwrap();
    let invoke = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_separately"))
            .args(args)
            .env("SEPARATELY_HOME", &store)
            .env("SEPARATELY_RECIPES_DIR", &recipes)
            .env("XDG_DATA_HOME", lab.join("menu"))
            .env("HTTP_PROXY", "http://ambient-upper.test:8080")
            .env("HTTPS_PROXY", "http://ambient-upper.test:8080")
            .env("http_proxy", "http://ambient-lower.test:8080")
            .env("https_proxy", "http://ambient-lower.test:8080")
            .env("NO_PROXY", "localhost,.private.test")
            .env("AUX_SETTING", "preserved")
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .output()
            .unwrap()
    };
    const SELECTED: &str = "http://synthetic-proxy-user:fixture%40password@127.0.0.1:3128";
    const PREVIEW: &str = "http://<redacted>@127.0.0.1:3128";
    for (name, proxy) in [("proxied", Some(SELECTED)), ("plain", None)] {
        let mut args = vec!["add", "proxy-editor", name];
        if let Some(proxy) = proxy {
            args.extend(["--proxy", proxy]);
        }
        let add = invoke(&args);
        assert!(add.status.success(), "{add:?}");
    }

    let proxied = invoke(&["run", "proxy-editor", "proxied"]);
    assert!(proxied.status.success(), "{proxied:?}");
    let stdout = String::from_utf8(proxied.stdout).unwrap();
    assert_eq!(
        stdout.lines().collect::<Vec<_>>(),
        [
            SELECTED,
            SELECTED,
            SELECTED,
            SELECTED,
            "localhost,.private.test",
            "preserved"
        ],
        "the launched app must see the selected profile proxy, with exceptions unchanged"
    );
    let plain = invoke(&["run", "proxy-editor", "plain"]);
    assert!(plain.status.success(), "{plain:?}");
    let stdout = String::from_utf8(plain.stdout).unwrap();
    assert_eq!(
        stdout.lines().collect::<Vec<_>>(),
        [
            "http://z-recipe.test:8080",
            "http://ambient-upper.test:8080",
            "http://ambient-lower.test:8080",
            "http://ambient-lower.test:8080",
            "localhost,.private.test",
            "preserved",
        ],
        "an unproxied profile still follows its recipe and inherited defaults"
    );

    if preflight_sandbox().is_ok() {
        let plan = invoke(&["plan", "proxy-editor", "proxied", "--sandbox", "--json"]);
        assert!(plan.status.success(), "{plan:?}");
        let json = String::from_utf8(plan.stdout).unwrap();
        for name in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"] {
            assert!(
                json.contains(&format!(r#"["{name}","{PREVIEW}"]"#)),
                "sandbox preview must show the effective endpoint without credentials"
            );
            assert!(
                !json.contains(&format!(r#""--setenv","{name}","#)),
                "proxy belongs in the sandbox process environment, not its arguments"
            );
        }
        assert!(!json.contains("recipe.test"), "{json}");
        assert!(
            !json.contains("fixture%40password"),
            "sandbox preview leaked a credential"
        );

        // Use the installed bwrap in a minimal read-only child namespace.
        // The production profile's stronger mounts are checked elsewhere.
        let inherited = Command::new("bwrap")
            .args([
                "--ro-bind",
                "/",
                "/",
                "--",
                "/bin/sh",
                "-c",
                "test -n \"$HTTP_PROXY\" && test \"$HTTP_PROXY\" = \"$EXPECTED_PROXY\"",
            ])
            .env("HTTP_PROXY", SELECTED)
            .env("EXPECTED_PROXY", SELECTED)
            .status()
            .unwrap();
        assert!(
            inherited.success(),
            "bwrap must inherit the command environment"
        );
    } else {
        assert!(std::env::var_os("CI").is_none(), "Linux CI requires bwrap");
    }
    fs::remove_dir_all(lab).unwrap();
}

#[test]
fn tray_fails_closed_without_a_session_bus() {
    let home = tmp("tray-no-bus");
    let out = Command::new(env!("CARGO_BIN_EXE_separately"))
        .arg("tray")
        .env("SEPARATELY_HOME", &home)
        .env_remove("DBUS_SESSION_BUS_ADDRESS")
        .env_remove("XDG_RUNTIME_DIR")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(11));
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(err.contains("error[ENV_UNSUPPORTED]"), "{err}");
    assert!(err.contains("session bus"), "{err}");
}

#[test]
fn tray_handshakes_with_a_real_session_bus_and_reports_missing_watcher() {
    if Command::new("dbus-run-session")
        .arg("--version")
        .output()
        .is_err()
    {
        return;
    }
    let home = tmp("tray-dbus");
    let out = Command::new("timeout")
        .args(["10", "dbus-run-session", "--"])
        .arg(env!("CARGO_BIN_EXE_separately"))
        .arg("tray")
        .env("SEPARATELY_HOME", &home)
        .env("XDG_DATA_HOME", &home)
        .output()
        .unwrap();
    let err = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(out.status.code(), Some(11), "{err}");
    assert!(err.contains("error[ENV_UNSUPPORTED]"), "{err}");
    assert!(err.contains("StatusNotifierWatcher"), "{err}");
}

#[test]
fn sandbox_args_are_a_golden_snapshot() {
    let i = SandboxInputs {
        working_dir: None,
        home: PathBuf::from("/s/home"),
        data_dir: PathBuf::from("/s/data"),
        exe: "cursor".into(),
        args: vec![
            "--user-data-dir=/s/data".into(),
            "--class=separately-cursor-work".into(),
        ],
        wayland: Some(PathBuf::from("/run/user/1000/wayland-0")),
        x11: true,
        dri: true,
        dbus_host: Some(PathBuf::from("/s/data/dbus-proxy.sock")),
        dbus_sandbox: Some(PathBuf::from("/run/user/1000/bus")),
        exe_ro_bind: None,
        extra_binds: vec![],
        lang: "C.UTF-8".into(),
        env: vec![],
    };
    let plan = sandbox_args(&i);
    let expected = vec![
        "--ro-bind",
        "/",
        "/",
        "--dev",
        "/dev",
        "--proc",
        "/proc",
        "--tmpfs",
        "/home",
        "--tmpfs",
        "/root",
        "--tmpfs",
        "/tmp",
        "--tmpfs",
        "/run",
        "--die-with-parent",
        "--new-session",
        "--setenv",
        "HOME",
        "/home/separately",
        "--setenv",
        "XDG_CONFIG_HOME",
        "/home/separately/.config",
        "--setenv",
        "XDG_DATA_HOME",
        "/home/separately/.local/share",
        "--setenv",
        "XDG_CACHE_HOME",
        "/home/separately/.cache",
        "--setenv",
        "XDG_STATE_HOME",
        "/home/separately/.local/state",
        "--setenv",
        "TMPDIR",
        "/tmp",
        "--setenv",
        "TEMP",
        "/tmp",
        "--setenv",
        "TMP",
        "/tmp",
        "--bind",
        "/s/home",
        "/home/separately",
        "--bind",
        "/s/data",
        "/s/data",
        "--bind",
        "/run/user/1000/wayland-0",
        "/run/user/1000/wayland-0",
        "--ro-bind",
        "/tmp/.X11-unix",
        "/tmp/.X11-unix",
        "--ro-bind",
        "/dev/dri",
        "/dev/dri",
        "--bind",
        "/s/data/dbus-proxy.sock",
        "/run/user/1000/bus",
        "--setenv",
        "DBUS_SESSION_BUS_ADDRESS",
        "unix:path=/run/user/1000/bus",
        "--setenv",
        "LANG",
        "C.UTF-8",
        "--",
        "cursor",
        "--user-data-dir=/s/data",
        "--class=separately-cursor-work",
    ];
    assert_eq!(plan, expected);

    let home_file = PathBuf::from("/home/runner/.config/settings.json");
    let mut with_link = SandboxInputs {
        working_dir: None,
        extra_binds: vec![home_file.clone()],
        ..i
    };
    let linked = sandbox_args(&with_link);
    let bind_at = linked
        .windows(3)
        .position(|w| w[0] == "--bind" && w[1] == "/home/runner/.config/settings.json")
        .expect("linked home file is bound back in");
    let mask_at = linked
        .windows(2)
        .position(|w| w[0] == "--tmpfs" && w[1] == "/home")
        .unwrap();
    assert!(
        bind_at + 2 > mask_at,
        "bind must come after the /tmpfs /home mask"
    );
    assert_eq!(linked[bind_at + 2], "/home/runner/.config/settings.json");
    with_link.extra_binds.clear();
}

#[test]
fn sandbox_args_forward_recipe_env_via_setenv() {
    let i = SandboxInputs {
        working_dir: None,
        home: PathBuf::from("/s/home"),
        data_dir: PathBuf::from("/s/data"),
        exe: "code".into(),
        args: vec![],
        wayland: None,
        x11: false,
        dri: false,
        dbus_host: None,
        dbus_sandbox: None,
        exe_ro_bind: None,
        extra_binds: vec![],
        lang: "C.UTF-8".into(),
        env: vec![("VSCODE_CLI_DATA_DIR".into(), "/s/data/cli".into())],
    };
    let plan = sandbox_args(&i);
    let at = plan
        .windows(3)
        .position(|w| w[0] == "--setenv" && w[1] == "VSCODE_CLI_DATA_DIR" && w[2] == "/s/data/cli")
        .expect("recipe env is forwarded via --setenv");
    let end = plan
        .iter()
        .position(|arg| arg == "--")
        .expect("bwrap argv has a -- separator");
    assert!(at < end, "env setenv must precede the command");
}

#[test]
fn sandbox_previews_do_not_create_a_store_or_profile_home() {
    if preflight_sandbox().is_err() {
        assert!(
            std::env::var_os("CI").is_none(),
            "Linux CI must support bubblewrap"
        );
        return;
    }
    let lab = tmp("sandbox-preview-read-only");
    let store = lab.join("fresh-store");
    let menu = lab.join("menu");
    let invoke = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_separately"))
            .args(args)
            .env("SEPARATELY_HOME", &store)
            .env("XDG_DATA_HOME", &menu)
            .output()
            .unwrap()
    };
    let plan = invoke(&["plan", "cursor", "work", "--sandbox", "--json"]);
    assert!(plan.status.success(), "{plan:?}");
    assert!(
        !store.exists(),
        "plan created an unregistered profile store"
    );
    let plain_recipe = String::from_utf8_lossy(&plan.stdout);
    assert!(
        !plain_recipe.contains(r#""--ro-bind","","""#),
        "a bare recipe executable has no parent directory to bind"
    );
    let fresh_dry_run = invoke(&["run", "cursor", "work", "--sandbox", "--dry-run", "--json"]);
    assert!(fresh_dry_run.status.success(), "{fresh_dry_run:?}");
    assert_eq!(
        plan.stdout, fresh_dry_run.stdout,
        "preview forms must agree"
    );
    assert!(
        !store.exists(),
        "dry run created an unregistered profile store"
    );

    let added = invoke(&["add", "cursor", "work"]);
    assert!(added.status.success(), "{added:?}");
    let sandbox_home = store.join("profiles/cursor/work/data/home");
    assert!(!sandbox_home.exists());
    let dry_run = invoke(&["run", "cursor", "work", "--sandbox", "--dry-run", "--json"]);
    assert!(dry_run.status.success(), "{dry_run:?}");
    assert!(!sandbox_home.exists(), "dry run provisioned a sandbox home");
    fs::remove_dir_all(lab).unwrap();
}

#[test]
fn sandbox_preview_reports_bwrap_not_the_explicit_app_as_its_program() {
    if preflight_sandbox().is_err() {
        assert!(
            std::env::var_os("CI").is_none(),
            "Linux CI must support bubblewrap"
        );
        return;
    }
    let store = tmp("sandbox-preview-program");
    let args = [
        "run",
        "cursor",
        "work",
        "--sandbox",
        "--dry-run",
        "--binary-path",
        "/bin/true",
    ];
    let print = |opts: &[&str]| {
        let result = Command::new(env!("CARGO_BIN_EXE_separately"))
            .args(args)
            .args(opts)
            .env("SEPARATELY_HOME", &store)
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        String::from_utf8(result.stdout).unwrap()
    };
    let text = print(&[]);
    assert!(text.starts_with("bwrap --ro-bind "), "{text}");
    assert!(text.contains(" -- /bin/true "), "{text}");
    let json = print(&["--json"]);
    assert!(json.contains("\"binary\":\"bwrap\""), "{json}");
    assert!(json.contains("\"--\",\"/bin/true\""), "{json}");
    fs::remove_dir_all(store).unwrap();
}

#[test]
fn sandbox_helpers_skip_stale_path_entries_and_keep_the_verified_launcher_after_chdir() {
    use std::os::unix::fs::symlink;

    let Some(bwrap) = which("bwrap") else {
        assert!(std::env::var_os("CI").is_none(), "Linux CI requires bwrap");
        return;
    };
    let Some(proxy) = which("xdg-dbus-proxy") else {
        assert!(
            std::env::var_os("CI").is_none(),
            "Linux CI requires the bus proxy"
        );
        return;
    };
    if preflight_sandbox().is_err() {
        assert!(
            std::env::var_os("CI").is_none(),
            "Linux CI requires bwrap preflight"
        );
        return;
    }
    let lab = tmp("sandbox-helper-path");
    let stale = lab.join("stale");
    let valid = lab.join("valid");
    fs::create_dir(&stale).unwrap();
    fs::create_dir(&valid).unwrap();
    for name in ["bwrap", "xdg-dbus-proxy", "xvfb-run"] {
        fs::write(stale.join(name), "old non-executable helper").unwrap();
    }
    symlink(fs::canonicalize(bwrap).unwrap(), valid.join("bwrap")).unwrap();
    symlink(
        fs::canonicalize(proxy).unwrap(),
        valid.join("xdg-dbus-proxy"),
    )
    .unwrap();

    let store = lab.join("store");
    let invoke_on_path = |path: &str, args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_separately"))
            .args(args)
            .current_dir(&lab)
            .env("PATH", path)
            .env("SEPARATELY_HOME", &store)
            .env("XDG_DATA_HOME", lab.join("menu"))
            .env_remove("DBUS_SESSION_BUS_ADDRESS")
            .output()
            .unwrap()
    };
    let invoke = |args: &[&str]| invoke_on_path("stale:valid", args);
    let doctor = invoke(&["doctor"]);
    let report = String::from_utf8(doctor.stdout).unwrap();
    assert!(report.contains("ok   bwrap: valid/bwrap"), "{report}");
    assert!(
        report.contains("ok   bwrap probe: sandbox works"),
        "{report}"
    );
    assert!(
        report.contains("ok   dbus-proxy: valid/xdg-dbus-proxy"),
        "{report}"
    );
    let probe = invoke(&["doctor", "--probe-env"]);
    let report = String::from_utf8(probe.stdout).unwrap();
    assert!(report.contains("ok   probe bwrap: valid/bwrap"), "{report}");
    assert!(
        report.contains("fail probe xvfb-run: not found"),
        "{report}"
    );
    assert!(!report.contains("ok   probe xvfb-run:"), "{report}");

    let opts = ["--sandbox", "--binary-path", "/bin/true"];
    let plan_args = [&["plan", "telegram", "work", "--json"][..], &opts].concat();
    let missing = invoke_on_path("stale", &plan_args);
    assert_eq!(missing.status.code(), Some(11), "{missing:?}");
    assert!(String::from_utf8_lossy(&missing.stderr).contains("bubblewrap (bwrap) is required"));
    assert!(!store.exists());
    let plan = invoke(&plan_args);
    assert!(plan.status.success(), "{plan:?}");
    assert!(String::from_utf8_lossy(&plan.stdout).contains(r#""binary":"bwrap""#));
    assert!(!store.exists());

    let added = invoke(&["add", "telegram", "work"]);
    assert!(added.status.success(), "{added:?}");
    let run = invoke(&[&["run", "telegram", "work"][..], &opts].concat());
    let error = String::from_utf8_lossy(&run.stderr);
    // The fixed launcher reaches real bwrap even though the recipe changes
    // the child's working directory. Restricted build hosts may reject its
    // full mounts, unlike the small preflight.
    if std::env::var_os("CI").is_some() {
        assert!(run.status.success(), "{run:?}");
    } else if !run.status.success() {
        assert!(error.contains("bwrap:"), "{run:?}");
        assert!(!error.contains("could not launch"), "{run:?}");
    }
    fs::remove_dir_all(lab).unwrap();
}

#[test]
fn sandbox_reopens_without_touching_a_retained_profile_socket_path() {
    if preflight_sandbox().is_err() || which("xdg-dbus-proxy").is_none() {
        assert!(
            std::env::var_os("CI").is_none(),
            "Linux CI must provide sandbox tools"
        );
        return;
    }
    let lab = tmp("dbus-preserve");
    let store = lab.join("store");
    let menu = lab.join("menu");
    let invoke = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_separately"))
            .args(args)
            .env("SEPARATELY_HOME", &store)
            .env("XDG_DATA_HOME", &menu)
            .env("XDG_RUNTIME_DIR", &lab)
            .env(
                "DBUS_SESSION_BUS_ADDRESS",
                format!("unix:path={}/no-host-bus", lab.display()),
            )
            .output()
            .unwrap()
    };
    let add = invoke(&["add", "cursor", "work"]);
    assert!(add.status.success(), "{add:?}");
    let file = store.join("profiles/cursor/work/data/dbus-proxy.sock");
    fs::write(&file, b"keep these existing profile bytes").unwrap();
    for _ in 0..2 {
        let run = invoke(&[
            "run",
            "cursor",
            "work",
            "--binary-path",
            "/bin/true",
            "--sandbox",
        ]);
        assert_eq!(
            fs::read(&file).ok().as_deref(),
            Some(b"keep these existing profile bytes".as_slice()),
            "sandbox reopen must not modify an old profile pathname"
        );
        let stderr = String::from_utf8_lossy(&run.stderr);
        assert!(!stderr.contains("already exists"), "{run:?}");
        if std::env::var_os("CI").is_some() {
            assert!(run.status.success(), "{run:?}");
        } else if !run.status.success() {
            assert!(
                stderr.contains("Operation not permitted")
                    || stderr.contains("bwrap: Can't create file /root: Read-only file system"),
                "{run:?}"
            );
        }
        assert!(locked_pids(&store, "cursor", "work").is_empty());
    }
    fs::remove_dir_all(lab).unwrap();
}

#[test]
fn sandbox_hides_real_paths_and_shows_the_profile() {
    if preflight_sandbox().is_err() {
        return;
    }
    let home = tmp("home");
    let real = tmp("real");
    fs::create_dir_all(real.join(".ssh")).unwrap();
    fs::write(real.join(".ssh").join("canary_secret"), "s").unwrap();
    let add = Command::new(env!("CARGO_BIN_EXE_separately"))
        .args(["add", "cursor", "p1"])
        .env("SEPARATELY_HOME", &home)
        .env("XDG_DATA_HOME", &home)
        .output()
        .unwrap();
    assert_eq!(
        add.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&add.stderr)
    );
    let secret = real.join(".ssh").join("canary_secret");
    let canary_bin = common::canary_app().to_string_lossy().into_owned();
    let run = Command::new(env!("CARGO_BIN_EXE_separately"))
        .args([
            "run",
            "cursor",
            "p1",
            "--binary-path",
            canary_bin.as_str(),
            "--sandbox",
        ])
        .env("SEPARATELY_HOME", &home)
        .env("CANARY_PROBE_READ", &secret)
        .env("CANARY_TOKEN", "sandboxed")
        .output()
        .unwrap();
    assert_eq!(
        run.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let data = home.join("profiles").join("cursor").join("p1").join("data");
    assert_eq!(
        fs::read_to_string(data.join("token.txt")).unwrap().trim(),
        "sandboxed"
    );
    assert_eq!(
        fs::read_to_string(data.join("probe.txt")).unwrap().trim(),
        "ENOENT"
    );
}

fn installed_menu(store: &Path, app: &str, profile: &str) -> PathBuf {
    PathBuf::from(
        fs::read_to_string(profile_dir(store, app, profile).join("linux-menu.path"))
            .expect("read installed Linux menu registration"),
    )
}

#[test]
fn desktop_file_validates_when_the_tool_is_present() {
    let Some(validator) = which("desktop-file-validate") else {
        return;
    };
    let home = tmp("desktop");
    let add = Command::new(env!("CARGO_BIN_EXE_separately"))
        .args(["add", "cursor", "p1"])
        .env("SEPARATELY_HOME", &home)
        .env("XDG_DATA_HOME", &home)
        .output()
        .unwrap();
    assert_eq!(add.status.code(), Some(0));
    let entry = installed_menu(&home, "cursor", "p1");
    assert!(entry.is_file(), "{}", entry.display());
    let text = fs::read_to_string(&entry).unwrap();
    assert!(text.contains("StartupWMClass=separately-cursor-p1"));
    assert!(text.contains("--class=separately-cursor-p1"));
    let check = Command::new(validator).arg(&entry).output().unwrap();
    assert!(
        check.status.success(),
        "{}{}",
        String::from_utf8_lossy(&check.stdout),
        String::from_utf8_lossy(&check.stderr)
    );
}

fn which(name: &str) -> Option<PathBuf> {
    let paths = std::env::var_os("PATH")?;
    std::env::split_paths(&paths)
        .map(|dir| dir.join(name))
        .find(|p| p.is_file())
}

#[test]
fn sandbox_keeps_a_linked_home_file_and_hides_its_sibling() {
    if preflight_sandbox().is_err() {
        return;
    }
    let base = tmp("seam");
    let real = tmp("seam-home");
    let source = real.join("shared");
    fs::create_dir_all(&source).unwrap();
    fs::write(source.join("settings.json"), "{\"theme\":\"dark\"}").unwrap();
    fs::write(source.join("secret.txt"), "top-secret").unwrap();
    let add = Command::new(env!("CARGO_BIN_EXE_separately"))
        .args(["add", "cursor", "p1"])
        .env("SEPARATELY_HOME", &base)
        .env("XDG_DATA_HOME", &base)
        .output()
        .unwrap();
    assert_eq!(add.status.code(), Some(0));
    let link = Command::new(env!("CARGO_BIN_EXE_separately"))
        .args([
            "link",
            "cursor",
            "p1",
            "--share",
            "settings.json",
            "--source",
            source.to_str().unwrap(),
        ])
        .env("SEPARATELY_HOME", &base)
        .env("XDG_DATA_HOME", &base)
        .output()
        .unwrap();
    assert_eq!(
        link.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&link.stderr)
    );
    let settings = source.join("settings.json");
    let secret = source.join("secret.txt");
    let canary_bin = common::canary_app().to_string_lossy().into_owned();
    let run = Command::new(env!("CARGO_BIN_EXE_separately"))
        .args([
            "run",
            "cursor",
            "p1",
            "--binary-path",
            canary_bin.as_str(),
            "--sandbox",
        ])
        .env("SEPARATELY_HOME", &base)
        .env("HOME", &real)
        .env("CANARY_PROBE_READ", &settings)
        .env("CANARY_PROBE_SECRET", &secret)
        .env("CANARY_TOKEN", "linked")
        .output()
        .unwrap();
    assert_eq!(
        run.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let data = base.join("profiles").join("cursor").join("p1").join("data");
    assert_eq!(
        fs::read_to_string(data.join("probe.txt")).unwrap().trim(),
        "FOUND"
    );
    assert_eq!(
        fs::read_to_string(data.join("secret-probe.txt"))
            .unwrap()
            .trim(),
        "ENOENT"
    );
    // A linked source deleted on the host must not make bwrap abort.
    fs::remove_file(&settings).unwrap();
    let gone = Command::new(env!("CARGO_BIN_EXE_separately"))
        .args([
            "run",
            "cursor",
            "p1",
            "--binary-path",
            canary_bin.as_str(),
            "--sandbox",
        ])
        .env("SEPARATELY_HOME", &base)
        .env("HOME", &real)
        .env("CANARY_PROBE_READ", &settings)
        .output()
        .unwrap();
    assert_eq!(
        gone.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&gone.stderr)
    );
    assert_eq!(
        fs::read_to_string(data.join("probe.txt")).unwrap().trim(),
        "ENOENT"
    );
}

#[test]
fn gio_launch_uses_installed_cli_even_without_cargo_on_desktop_path() {
    let Some(gio) = which("gio") else {
        assert!(
            std::env::var_os("CI").is_none(),
            "hosted Linux must install gio"
        );
        return;
    };
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};

    let lab = tmp("desktop-self-path");
    let vendor = lab.join("vendor");
    fs::create_dir_all(&vendor).unwrap();
    let editor = vendor.join("code");
    fs::write(
        &editor,
        "#!/bin/sh\nprintf '%s\\n' \"$@\" > \"$LAUNCH_RECORDED_ARGS\"\n",
    )
    .unwrap();
    fs::set_permissions(editor, fs::Permissions::from_mode(0o755)).unwrap();

    for (index, install_name) in [
        "cargo prefix with spaces and \"$star\"",
        "alternate=%f quote\" dollar$ slash\\ and ticks \x60 %u",
    ]
    .into_iter()
    .enumerate()
    {
        let install = lab.join(install_name).join("bin");
        fs::create_dir_all(&install).unwrap();
        let executable = install.join("separately");
        fs::copy(env!("CARGO_BIN_EXE_separately"), &executable).unwrap();
        let store = lab.join(format!("store-{index}"));
        let menu = lab.join(format!("menus-{index}"));
        let recorded = lab.join(format!("argv-{index}"));
        let setup = run_copied_binary(&executable, &["add", "vscode", "work"], &store, &menu);
        assert!(setup.status.success(), "{setup:?}");
        let entry = installed_menu(&store, "vscode", "work");
        if let Some(validate) = which("desktop-file-validate") {
            let result = Command::new(validate).arg(&entry).output().unwrap();
            assert!(result.status.success(), "{result:?}");
        }

        let launch = || {
            Command::new(&gio)
                .arg("launch")
                .arg(&entry)
                .env("PATH", &vendor)
                .env("SEPARATELY_HOME", &store)
                .env("XDG_DATA_HOME", &menu)
                .env("LAUNCH_RECORDED_ARGS", &recorded)
                .output()
                .unwrap()
        };
        let result = launch();
        assert!(result.status.success(), "{result:?}");
        let deadline = Instant::now() + Duration::from_secs(3);
        let args = loop {
            if let Ok(text) = fs::read_to_string(&recorded) {
                if !text.is_empty() {
                    break text;
                }
            }
            assert!(Instant::now() < deadline, "launcher did not reach editor");
            std::thread::sleep(Duration::from_millis(20));
        };
        let profile = store.join("profiles/vscode/work/data");
        let expected = format!("--user-data-dir={}", profile.display());
        assert!(args.lines().any(|arg| arg == expected), "{args}");

        // A moved binary must not silently fall back to a same-named command
        // on anyone's desktop PATH or remove the user's existing profile.
        let moved = install.join("moved-separately");
        fs::rename(&executable, &moved).unwrap();
        fs::remove_file(&recorded).unwrap();
        let fallback = vendor.join("separately");
        fs::write(
            &fallback,
            "#!/bin/sh\nprintf 'wrong executable' > \"$LAUNCH_RECORDED_ARGS\"\n",
        )
        .unwrap();
        fs::set_permissions(&fallback, fs::Permissions::from_mode(0o755)).unwrap();
        let result = launch();
        assert!(!result.status.success(), "{result:?}");
        assert!(!recorded.exists());
        assert!(profile.is_dir());

        fs::write(profile.join("existing-settings"), b"preserve exact bytes").unwrap();
        let catalog = fs::read(store.join("profiles.json")).unwrap();
        let icon = fs::read(profile.parent().unwrap().join("icon.png")).unwrap();
        let changed_menu = lab.join("not-the-original-menu");
        let repair = || {
            run_copied_binary(
                &moved,
                &["wrapper-refresh", "vscode", "work"],
                &store,
                &changed_menu,
            )
        };
        let before_repair = fs::read(&entry).unwrap();
        let result = repair();
        assert!(result.status.success(), "{result:?}");
        assert_eq!(installed_menu(&store, "vscode", "work"), entry);
        assert!(!changed_menu.exists());
        assert!(launch().status.success());
        let deadline = Instant::now() + Duration::from_secs(3);
        loop {
            if let Ok(text) = fs::read_to_string(&recorded) {
                if text.lines().any(|arg| arg == expected) {
                    break;
                }
            }
            assert!(
                Instant::now() < deadline,
                "refreshed menu did not open the original data"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        assert_eq!(fs::read(store.join("profiles.json")).unwrap(), catalog);
        assert_eq!(
            fs::read(profile.parent().unwrap().join("icon.png")).unwrap(),
            icon
        );
        assert_eq!(
            fs::read(profile.join("existing-settings")).unwrap(),
            b"preserve exact bytes"
        );
        assert!(!profile
            .parent()
            .unwrap()
            .join("linux-menu.pending")
            .exists());
        let launcher = fs::read(&entry).unwrap();
        assert!(repair().status.success(), "repeat repair must be harmless");
        assert_eq!(fs::read(&entry).unwrap(), launcher);
        let dir = profile.parent().unwrap();
        let copy = dir.join("linux-menu.desktop");
        let pending = dir.join("linux-menu.pending");
        for installed in [&before_repair, &launcher] {
            // Interrupted on either side of the desktop file rename.
            fs::write(&entry, installed).unwrap();
            fs::write(&copy, &before_repair).unwrap();
            fs::write(&pending, &launcher).unwrap();
            assert!(
                repair().status.success(),
                "interrupted refresh must recover"
            );
            assert!(!pending.exists());
            assert_eq!(fs::read(&entry).unwrap(), launcher);
            assert_eq!(fs::read(&copy).unwrap(), launcher);
        }

        fs::write(&entry, b"foreign replacement").unwrap();
        let refused = repair();
        assert_eq!(refused.status.code(), Some(32), "{refused:?}");
        assert_eq!(fs::read(&entry).unwrap(), b"foreign replacement");
        fs::remove_file(fallback).unwrap();
    }
}

#[test]
fn shared_menu_keeps_equal_profiles_in_their_own_stores_and_never_deletes_a_foreign_entry() {
    let Some(gio) = which("gio") else {
        assert!(
            std::env::var_os("CI").is_none(),
            "hosted Linux must install gio"
        );
        return;
    };
    use std::os::unix::fs::PermissionsExt;
    use std::time::{Duration, Instant};
    let lab = tmp("desktop-cross-store");
    let menu = lab.join("xdg");
    let applications = menu.join("applications");
    let vendor = lab.join("vendor");
    let different_menu = lab.join("wrong-xdg");
    fs::create_dir_all(&applications).unwrap();
    fs::create_dir_all(&vendor).unwrap();
    let record = lab.join("launch-receipt");
    let editor = vendor.join("code");
    fs::write(
        &editor,
        "#!/bin/sh\nprintf '%s\\n' \"$SEPARATELY_HOME\" \"$SEPARATELY_RECIPES_DIR\" \"$@\" > \"$LAUNCH_RECEIPT\"\n",
    ).unwrap();
    fs::set_permissions(&editor, fs::Permissions::from_mode(0o755)).unwrap();
    let legacy = applications.join("separately-vscode-work.desktop");
    fs::write(&legacy, "unowned legacy launcher").unwrap();
    let a = lab.join("store a=%f quote\" \u{20ac}");
    let b = lab.join("store b's $path%");
    let ar = lab.join("recipe A \x60 %u");
    let br = lab.join("recipe B slash\\");
    for dir in [&ar, &br] {
        fs::create_dir(dir).unwrap();
    }

    let call = |args: &[&str], store: &Path, recipes: &Path, menus: &Path| {
        Command::new(env!("CARGO_BIN_EXE_separately"))
            .args(args)
            .env("SEPARATELY_HOME", store)
            .env("SEPARATELY_RECIPES_DIR", recipes)
            .env("XDG_DATA_HOME", menus)
            .output()
            .unwrap()
    };
    let expect_ok = |out: std::process::Output| {
        assert!(out.status.success(), "{out:?}");
        String::from_utf8(out.stdout).unwrap()
    };
    for (store, recipes) in [(&a, &ar), (&b, &br)] {
        expect_ok(call(&["add", "vscode", "work"], store, recipes, &menu));
        fs::write(
            profile_dir(store, "vscode", "work").join("data/keep"),
            "profile data",
        )
        .unwrap();
    }
    let left = installed_menu(&a, "vscode", "work");
    let right = installed_menu(&b, "vscode", "work");
    assert_ne!(left, right);
    for (entry, store, recipes, ambient, ambient_recipes) in
        [(&left, &a, &ar, &b, &br), (&right, &b, &br, &a, &ar)]
    {
        assert!(entry.starts_with(&applications));
        if let Some(validate) = which("desktop-file-validate") {
            expect_ok(Command::new(validate).arg(entry).output().unwrap());
        }
        let registered = expect_ok(call(
            &["plan", "vscode", "work", "--json"],
            store,
            recipes,
            &different_menu,
        ));
        assert!(
            registered.contains(&format!("\"launcher\":\"{}\"", entry.display())),
            "{registered}"
        );
        let desktop = fs::read_to_string(entry).unwrap();
        let icon = profile_dir(store, "vscode", "work").join("icon.png");
        assert!(icon.is_file());
        assert!(
            desktop
                .lines()
                .any(|line| line == format!("Icon={}", icon.display())),
            "{desktop}"
        );
        let _ = fs::remove_file(&record);
        expect_ok(
            Command::new(&gio)
                .arg("launch")
                .arg(entry)
                .env("PATH", &vendor)
                .env("SEPARATELY_HOME", ambient)
                .env("SEPARATELY_RECIPES_DIR", ambient_recipes)
                .env("XDG_DATA_HOME", &menu)
                .env("LAUNCH_RECEIPT", &record)
                .output()
                .unwrap(),
        );
        let expected = format!(
            "--user-data-dir={}",
            profile_dir(store, "vscode", "work").join("data").display()
        );
        let deadline = Instant::now() + Duration::from_secs(3);
        let observed = loop {
            if let Ok(text) = fs::read_to_string(&record) {
                if text.lines().any(|line| line == expected) {
                    break text;
                }
            }
            assert!(
                Instant::now() < deadline,
                "menu did not reach its registered profile"
            );
            std::thread::sleep(Duration::from_millis(20));
        };
        let lines: Vec<_> = observed.lines().collect();
        assert_eq!(
            &lines[..2],
            &[store.to_str().unwrap(), recipes.to_str().unwrap()]
        );
    }
    let saved = fs::read(b.join("profiles.json")).unwrap();
    let right_entry = fs::read(&right).unwrap();
    expect_ok(call(
        &["remove", "vscode", "work", "--purge"],
        &a,
        &ar,
        &different_menu,
    ));
    assert!(
        !left.exists(),
        "changed XDG must still remove the owned menu"
    );
    assert_eq!(fs::read(&right).unwrap(), right_entry);
    assert_eq!(fs::read(b.join("profiles.json")).unwrap(), saved);
    assert_eq!(
        fs::read(profile_dir(&b, "vscode", "work").join("data/keep")).unwrap(),
        b"profile data"
    );

    // An occupied deterministic path is not permission to overwrite it;
    // failure rolls back the just-added profile and catalog entry.
    fs::write(&left, "foreign menu").unwrap();
    let a_before = fs::read(a.join("profiles.json")).unwrap();
    let occupied = call(&["add", "vscode", "work"], &a, &ar, &menu);
    assert_eq!(occupied.status.code(), Some(31), "{occupied:?}");
    assert_eq!(fs::read(&left).unwrap(), b"foreign menu");
    assert_eq!(fs::read(a.join("profiles.json")).unwrap(), a_before);
    assert!(!profile_dir(&a, "vscode", "work").exists());
    assert_eq!(
        fs::read_to_string(&legacy).unwrap(),
        "unowned legacy launcher"
    );

    // Replaced menu with a valid name and foreign contents is also not owned.
    fs::write(&right, "foreign replacement").unwrap();
    let plan = expect_ok(call(&["plan", "vscode", "work", "--json"], &b, &br, &menu));
    assert!(plan.contains("\"launcher\":null"), "{plan}");
    expect_ok(call(&["remove", "vscode", "work"], &b, &br, &menu));
    assert_eq!(fs::read(&right).unwrap(), b"foreign replacement");
    assert_eq!(
        fs::read(profile_dir(&b, "vscode", "work").join("data/keep")).unwrap(),
        b"profile data"
    );
}

#[test]
fn refresh_legacy_menu_preserves_data_and_never_adopts_an_unowned_launcher() {
    let lab = tmp("desktop-legacy-refresh");
    let store = lab.join("store");
    let menus = lab.join("menus");
    let executable = Path::new(env!("CARGO_BIN_EXE_separately"));
    let call = |args| run_copied_binary(executable, args, &store, &menus);
    let refresh = || call(&["wrapper-refresh", "vscode", "work"]);
    assert_eq!(refresh().status.code(), Some(12));
    assert!(!store.exists());
    assert!(call(&["add", "vscode", "work", "--badge", "blue"])
        .status
        .success());
    let dir = profile_dir(&store, "vscode", "work");
    let entry = installed_menu(&store, "vscode", "work");
    let old_menu = menus.join("applications/separately-vscode-work.desktop");
    fs::rename(&entry, &old_menu).unwrap();
    fs::remove_file(dir.join("linux-menu.path")).unwrap();
    fs::remove_file(dir.join("linux-menu.desktop")).unwrap();
    let original_legacy = fs::read(&old_menu).unwrap();
    let store_bytes = fs::read(store.join("profiles.json")).unwrap();
    let icon = dir.join("icon.png");
    let icon_bytes = fs::read(&icon).unwrap();
    let legacy_icon = dir.join("icon.svg");
    let legacy_icon_bytes = fs::read(&legacy_icon).unwrap();
    fs::remove_file(&icon).unwrap(); // Published v0.3.0 had no PNG icon.
    let real_data = dir.join("data");
    let sentinel = real_data.join("account");
    fs::write(&sentinel, b"private profile data").unwrap();

    let lock_path = store.join("lifecycle-locks/vscode/work");
    // The profile lifecycle lock file is deliberately retained by add.
    let active = fs::File::options()
        .read(true)
        .write(true)
        .open(lock_path)
        .unwrap();
    active.try_lock().unwrap();
    assert_eq!(refresh().status.code(), Some(30));
    assert!(!entry.exists());
    // End our fixture-owned lock explicitly; a concurrent subprocess fork may
    // still hold a transient descriptor even though this File is closed.
    active.unlock().unwrap();
    drop(active);

    let redirected = lab.join("redirected-data");
    fs::rename(&real_data, &redirected).unwrap();
    std::os::unix::fs::symlink(&redirected, &real_data).unwrap();
    assert_eq!(refresh().status.code(), Some(21));
    assert_eq!(fs::read(&sentinel).unwrap(), b"private profile data");
    fs::remove_file(&real_data).unwrap();
    fs::rename(&redirected, &real_data).unwrap();

    let foreign = lab.join("foreign-menu");
    fs::write(&foreign, b"another application's bytes").unwrap();
    std::os::unix::fs::symlink(&foreign, &icon).unwrap();
    assert_eq!(refresh().status.code(), Some(31));
    assert_eq!(fs::read_link(&icon).unwrap(), foreign);
    assert!(!entry.exists());
    fs::remove_file(&icon).unwrap();
    std::os::unix::fs::symlink(&foreign, &entry).unwrap();
    assert_eq!(refresh().status.code(), Some(31));
    assert_eq!(fs::read_link(&entry).unwrap(), foreign);
    assert!(!dir.join("linux-menu.path").exists());
    assert!(!dir.join("linux-menu.desktop").exists());
    assert!(
        !icon.exists(),
        "failed registration must roll back its new PNG"
    );
    assert!(!fs::read_dir(&dir).unwrap().flatten().any(|entry| entry
        .file_name()
        .to_string_lossy()
        .starts_with(".legacy-icon.pending-")));
    fs::remove_file(&entry).unwrap();

    let installed = refresh();
    assert!(installed.status.success(), "{installed:?}");
    assert_eq!(installed_menu(&store, "vscode", "work"), entry);
    assert!(entry.is_file());
    assert_eq!(fs::read(&sentinel).unwrap(), b"private profile data");
    assert_eq!(fs::read(store.join("profiles.json")).unwrap(), store_bytes);
    assert_eq!(fs::read(&icon).unwrap(), icon_bytes);
    assert_eq!(fs::read(&legacy_icon).unwrap(), legacy_icon_bytes);
    assert_eq!(fs::read(&old_menu).unwrap(), original_legacy);
    assert_eq!(fs::read(&foreign).unwrap(), b"another application's bytes");
}
