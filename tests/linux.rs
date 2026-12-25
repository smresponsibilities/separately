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
    let entry = home
        .join("applications")
        .join("separately-cursor-p1.desktop");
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
        let entry = menu.join("applications/separately-vscode-work.desktop");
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
        fs::rename(&executable, install.join("moved-separately")).unwrap();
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
        fs::remove_file(fallback).unwrap();
    }
}
