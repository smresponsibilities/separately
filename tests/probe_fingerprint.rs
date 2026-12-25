use separately::*;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn tmp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("separately-probe-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_file(path: &Path, data: &[u8]) {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).unwrap();
    }
    fs::write(path, data).unwrap();
}

fn write_executable(path: &Path, data: &[u8]) {
    write_file(path, data);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
}

fn exe_path(root: &Path, name: &str) -> PathBuf {
    if cfg!(windows) {
        root.join(format!("{name}.exe"))
    } else {
        root.join(name)
    }
}

#[test]
fn fingerprints_a_generic_electron_bundle() {
    let root = tmp("electron");
    let exe = exe_path(&root, "electron-app");
    write_executable(&exe, b"MZ\x90\x00");
    write_file(
        &root.join("resources").join("app.asar"),
        b"not an asar payload",
    );
    write_file(&root.join("chrome_100_percent.pak"), b"pak");

    let fingerprint = probe_path(&exe).unwrap();
    assert_eq!(fingerprint.framework, Framework::Electron);
    assert_eq!(fingerprint.confidence, Confidence::High);
    assert!(!fingerprint.requires_verify);
    assert!(fingerprint
        .matched_markers
        .iter()
        .any(|marker| marker.ends_with("app.asar")));
    assert!(fingerprint.candidate_strategies[0]
        .args
        .contains(&"--user-data-dir={profile_dir}".to_string()));
}

#[test]
fn generic_electron_with_url_protocol_text_is_not_a_vscode_fork() {
    let root = tmp("electron-url-protocol");
    let exe = exe_path(&root, "note-app");
    write_executable(&exe, b"MZ\x90\x00");
    write_file(
        &root.join("resources").join("app.asar"),
        br#"{"files":{"main.js":{"size":64}},"urlProtocol":"note-app"}"#,
    );

    let fingerprint = probe_path(&exe).unwrap();
    assert_eq!(fingerprint.framework, Framework::Electron);
    let first = &fingerprint.candidate_strategies[0];
    assert_eq!(
        first.args,
        vec!["--user-data-dir={profile_dir}".to_string()]
    );
    assert!(!first.env.contains_key("VSCODE_CLI_DATA_DIR"));
    assert!(!first
        .args
        .iter()
        .any(|arg| arg == "--extensions-dir={profile_dir}/extensions"));
    for candidate in fingerprint.candidate_strategies.iter().skip(1) {
        assert!(candidate.env.contains_key("TMPDIR"), "{candidate:?}");
        assert!(candidate.env.contains_key("TEMP"), "{candidate:?}");
        assert!(candidate.env.contains_key("TMP"), "{candidate:?}");
        assert!(!candidate.env.contains_key("VSCODE_CLI_DATA_DIR"));
        assert!(!candidate
            .args
            .iter()
            .any(|arg| arg == "--extensions-dir={profile_dir}/extensions"));
    }
    #[cfg(target_os = "linux")]
    for candidate in fingerprint.candidate_strategies.iter().skip(1) {
        assert_eq!(
            candidate.env.get("XDG_STATE_HOME").map(String::as_str),
            Some("{profile_dir}/state")
        );
    }
    #[cfg(target_os = "windows")]
    for candidate in fingerprint.candidate_strategies.iter().skip(1) {
        assert_eq!(
            candidate.env.get("APPDATA").map(String::as_str),
            Some("{profile_dir}/appdata")
        );
    }
}

#[test]
fn fingerprints_a_vscode_fork_from_product_json() {
    let root = tmp("vscode");
    let exe = exe_path(&root, "code");
    write_executable(&exe, b"MZ\x90\x00");
    let product = root.join("resources").join("app").join("product.json");
    write_file(
        &product,
        br#"{"nameShort":"Code","urlProtocol":"vscode","dataFolderName":".vscode"}"#,
    );

    let fingerprint = probe_path(&exe).unwrap();
    assert_eq!(fingerprint.framework, Framework::VscodeFork);
    assert_eq!(fingerprint.confidence, Confidence::High);
    assert_eq!(fingerprint.detected_oauth_schemes, vec!["vscode"]);
    assert!(fingerprint
        .matched_markers
        .iter()
        .any(|marker| marker.ends_with("product.json")));
    let first = &fingerprint.candidate_strategies[0];
    assert_eq!(first.tier, 1);
    assert!(first
        .args
        .contains(&"--user-data-dir={profile_dir}".to_string()));
    assert!(first
        .args
        .contains(&"--extensions-dir={profile_dir}/extensions".to_string()));
    assert_eq!(
        first.env.get("VSCODE_CLI_DATA_DIR").map(String::as_str),
        Some("{profile_dir}/cli")
    );
    assert_eq!(fingerprint.candidate_strategies.len(), 3);

    let json = fingerprint.to_json();
    assert!(json.contains("\"schema\":1"), "{json}");
    assert!(json.contains("\"framework\":\"vscode_fork\""), "{json}");
    assert!(
        json.contains("\"detected_oauth_schemes\":[\"vscode\"]"),
        "{json}"
    );
    assert!(json.contains("VSCODE_CLI_DATA_DIR"), "{json}");
    assert!(json.contains("--user-data-dir={profile_dir}"), "{json}");
    assert!(json.ends_with('\n'));
    assert_eq!(json, probe_path(&exe).unwrap().to_json());
    let summary = fingerprint.summary_line();
    assert!(summary.starts_with("[1/1] fingerprint:"), "{summary}");
    assert!(summary.contains("framework=vscode_fork"), "{summary}");
    assert!(summary.contains("schemes=[vscode://]"), "{summary}");
    assert!(summary.contains("candidates=3"), "{summary}");
}

#[test]
fn macos_receipt_bundle_is_blocked_before_any_executable_check() {
    let root = tmp("receipt");
    let bundle = root.join("Code.app");
    let receipt = bundle.join("Contents").join("_MASReceipt").join("receipt");
    write_file(&receipt, b"b3-0");
    let nested_exe = bundle.join("Contents").join("MacOS").join("Code");
    write_executable(&nested_exe, b"MZ\x90\x00");

    let error = probe_path(&bundle).unwrap_err();
    assert_eq!(error.code(), 20);
    assert_eq!(error.class(), "APP_UNSUPPORTED");
    let text = error.to_string();
    assert!(text.contains("_MASReceipt"), "{text}");
    assert!(text.contains("receipt"), "{text}");

    let nested = probe_path(&nested_exe).unwrap_err();
    assert_eq!(nested.code(), 20);
}

#[test]
fn flatpak_and_snap_wrappers_are_blocked() {
    let root = tmp("wrappers");
    let flatpak = root.join("flatpak-app");
    write_executable(
        &flatpak,
        b"#!/bin/sh\nexec flatpak run org.example.App \"$@\"\n",
    );
    let error = probe_path(&flatpak).unwrap_err();
    assert_eq!(error.code(), 20);
    assert_eq!(error.class(), "APP_UNSUPPORTED");
    let canonical = fs::canonicalize(&flatpak).unwrap();
    assert!(error
        .to_string()
        .contains(canonical.display().to_string().as_str()));

    let snap = root.join("snap-app");
    write_executable(&snap, b"#!/bin/sh\nexec snap run example-app \"$@\"\n");
    let error = probe_path(&snap).unwrap_err();
    assert_eq!(error.code(), 20);
    assert!(error.to_string().contains("Flatpak/Snap"));
}

#[test]
fn appimage_magic_sets_the_fuse_flag_and_caveat() {
    let root = tmp("appimage");
    let app = root.join("demo.AppImage");
    let mut bytes = vec![0u8; 12];
    bytes[..4].copy_from_slice(b"\x7fELF");
    bytes[8..11].copy_from_slice(b"AI\x02");
    write_file(&app, &bytes);

    let fingerprint = probe_path(&app).unwrap();
    assert!(fingerprint
        .container_flags
        .contains(&"appimage_fuse".to_string()));
    assert!(fingerprint.requires_verify);
    assert!(fingerprint
        .matched_markers
        .iter()
        .any(|marker| marker.ends_with("demo.AppImage")));
    assert!(fingerprint
        .warnings
        .iter()
        .any(|warning| warning.contains("--appimage-extract")));
    assert!(fingerprint
        .candidate_strategies
        .iter()
        .all(|candidate| candidate
            .caveats
            .iter()
            .any(|caveat| caveat.contains("appimage_fuse"))));
}

#[test]
fn webview2_is_detected_from_sibling_loader() {
    let root = tmp("webview2");
    let exe = exe_path(&root, "tauri-app");
    write_executable(&exe, b"MZ\x90\x00");
    let loader = root.join("WebView2Loader.dll");
    write_file(&loader, b"dll");

    let fingerprint = probe_path(&exe).unwrap();
    assert_eq!(fingerprint.framework, Framework::WebView2);
    assert_eq!(fingerprint.confidence, Confidence::High);
    assert!(fingerprint
        .matched_markers
        .iter()
        .any(|marker| marker.ends_with("WebView2Loader.dll")));
    assert_eq!(
        fingerprint.candidate_strategies[0]
            .env
            .get("WEBVIEW2_USER_DATA_FOLDER")
            .map(String::as_str),
        Some("{profile_dir}")
    );
    assert!(fingerprint.to_json().contains("WEBVIEW2_USER_DATA_FOLDER"));
}

#[test]
fn gecko_is_detected_from_omni_ja_and_xul() {
    let root = tmp("gecko");
    let exe = exe_path(&root, "firefox");
    write_executable(&exe, b"MZ\x90\x00");
    write_file(&root.join("omni.ja"), b"jar");
    write_file(&root.join("libxul.so"), b"lib");

    let fingerprint = probe_path(&exe).unwrap();
    assert_eq!(fingerprint.framework, Framework::Gecko);
    assert_eq!(fingerprint.confidence, Confidence::High);
    let first = &fingerprint.candidate_strategies[0];
    assert_eq!(
        first.args,
        vec![
            "--profile".to_string(),
            "{profile_dir}".to_string(),
            "--no-remote".to_string()
        ]
    );
    assert!(first.args.contains(&"--profile".to_string()));
    assert!(first.args.contains(&"{profile_dir}".to_string()));
    assert!(first.args.contains(&"--no-remote".to_string()));
    for candidate in &fingerprint.candidate_strategies {
        assert!(!candidate.env.contains_key("VSCODE_CLI_DATA_DIR"));
        assert!(!candidate
            .args
            .iter()
            .any(|arg| arg.starts_with("--user-data-dir") || arg.starts_with("--extensions-dir")));
    }
    for candidate in fingerprint.candidate_strategies.iter().skip(1) {
        assert!(candidate.env.contains_key("TMPDIR"), "{candidate:?}");
        assert!(candidate.env.contains_key("TEMP"), "{candidate:?}");
        assert!(candidate.env.contains_key("TMP"), "{candidate:?}");
    }
}

#[test]
fn unknown_binary_reports_low_confidence_and_requires_verify() {
    let root = tmp("unknown");
    let exe = exe_path(&root, "mystery");
    write_executable(&exe, b"\x7fELF\x02\x01\x01\x00");

    let fingerprint = probe_path(&exe).unwrap();
    assert_eq!(fingerprint.framework, Framework::Unknown);
    assert_eq!(fingerprint.confidence, Confidence::Low);
    assert!(fingerprint.requires_verify);
    assert!(fingerprint.matched_markers.is_empty());
    assert!(!fingerprint.candidate_strategies.is_empty());
    let json = fingerprint.to_json();
    assert!(json.contains("\"confidence\":\"low\""), "{json}");
    assert!(json.contains("\"requires_verify\":true"), "{json}");
}

#[test]
fn app_bundle_unwraps_info_plist_schemes_and_executable() {
    let root = tmp("app-bundle");
    let bundle = root.join("MyApp.app");
    let exe = bundle.join("Contents").join("MacOS").join("MyApp");
    write_executable(&exe, b"\x7fELF\x02\x01\x01\x00");
    let plist = bundle.join("Contents").join("Info.plist");
    write_file(
        &plist,
        br#"<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>MyApp</string>
<key>CFBundleURLTypes</key><array><dict>
<key>CFBundleURLSchemes</key><array><string>myapp</string><string>MyApp://</string></array>
</dict></array>
</dict></plist>"#,
    );

    let fingerprint = probe_path(&bundle).unwrap();
    assert_eq!(
        fingerprint
            .resolved_binary
            .file_name()
            .and_then(|name| name.to_str()),
        Some("MyApp")
    );
    assert_eq!(fingerprint.detected_oauth_schemes, vec!["myapp"]);
    assert!(fingerprint
        .matched_markers
        .iter()
        .any(|marker| marker.ends_with("Info.plist")));
}

#[test]
fn msix_manifest_flags_the_container_and_sets_window_stamp_candidates() {
    let root = tmp("msix");
    let exe = exe_path(&root, "store-app");
    write_executable(&exe, b"MZ\x90\x00");
    let manifest = root.join("AppxManifest.xml");
    write_file(&manifest, b"<Package/>");

    let fingerprint = probe_path(&exe).unwrap();
    assert!(fingerprint
        .container_flags
        .contains(&"msix_container".to_string()));
    assert!(fingerprint
        .matched_markers
        .iter()
        .any(|marker| marker.ends_with("AppxManifest.xml")));
    assert!(fingerprint
        .candidate_strategies
        .iter()
        .all(|candidate| candidate.window_stamp));
}

#[test]
fn missing_and_non_executable_targets_fail_closed() {
    let root = tmp("errors");
    let missing = root.join("does-not-exist");
    let error = probe_path(&missing).unwrap_err();
    assert_eq!(error.code(), 10);
    assert_eq!(error.class(), "BINARY_NOT_FOUND");

    #[cfg(unix)]
    {
        let tool = root.join("not-executable");
        write_file(&tool, b"#!/bin/sh\nexit 0\n");
        let error = probe_path(&tool).unwrap_err();
        assert_eq!(error.code(), 12);
        assert_eq!(error.class(), "INVALID_INPUT");
    }
}

#[test]
fn cli_probe_emits_json_and_reports_errors() {
    let root = tmp("cli");
    let exe = exe_path(&root, "code");
    write_executable(&exe, b"MZ\x90\x00");
    write_file(
        &root.join("resources").join("app").join("product.json"),
        br#"{"urlProtocol":"vscode"}"#,
    );
    let output = Command::new(env!("CARGO_BIN_EXE_separately"))
        .args(["probe", exe.to_str().unwrap(), "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("\"framework\":\"vscode_fork\""), "{stdout}");
    assert!(
        stdout.contains("\"detected_oauth_schemes\":[\"vscode\"]"),
        "{stdout}"
    );

    let missing = root.join("missing");
    let output = Command::new(env!("CARGO_BIN_EXE_separately"))
        .args(["probe", missing.to_str().unwrap()])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(10));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("error[BINARY_NOT_FOUND]"), "{stderr}");
}
