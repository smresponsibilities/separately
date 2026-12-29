mod common;

use separately::*;
use std::fs;
use std::path::PathBuf;

fn tmp(name: &str) -> PathBuf {
    common::isolated_host_dirs();
    let d = std::env::temp_dir().join(format!("separately-tray-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn tray_menu_lists_profiles_usage_and_create_actions() {
    let base = tmp("menu");
    let empty = tray_menu(&base).unwrap();
    assert!(empty
        .items
        .contains(&TrayMenuItem::Header("Separately".into())));
    assert!(empty
        .items
        .contains(&TrayMenuItem::Header("No profiles yet".into())));
    let creates = empty
        .items
        .iter()
        .filter(|item| {
            matches!(
                item,
                TrayMenuItem::Action {
                    action: TrayAction::Create { .. },
                    ..
                }
            )
        })
        .count();
    assert_eq!(creates, 6);
    assert!(empty.items.iter().any(|item| matches!(
        item,
        TrayMenuItem::Action {
            action: TrayAction::Create { app, profile },
            enabled: true,
            ..
        } if app == "cursor" && profile == "work"
    )));
    assert!(!empty.items.iter().any(|item| matches!(
        item,
        TrayMenuItem::Action {
            action: TrayAction::Create { app, .. },
            ..
        } if app == "microsoft-teams"
    )));

    add_profile(&base, "cursor", "work", None, None).unwrap();
    let data = profile_dir(&base, "cursor", "work").join("data");
    fs::write(data.join("blob"), "x".repeat(1536)).unwrap();
    lock_profile(&base, "cursor", "work", std::process::id()).unwrap();
    let menu = tray_menu(&base).unwrap();
    assert!(menu.items.iter().any(|item| matches!(
        item,
        TrayMenuItem::Header(text) if text.contains("Cursor / work") && text.contains("running")
    )));
    assert!(menu.items.iter().any(|item| matches!(
        item,
        TrayMenuItem::Action {
            action: TrayAction::Launch { app, profile },
            enabled: false,
            ..
        } if app == "cursor" && profile == "work"
    )));
    assert!(menu.items.iter().any(|item| matches!(
        item,
        TrayMenuItem::Action {
            action: TrayAction::Create { app, profile },
            ..
        } if app == "cursor" && profile == "home"
    )));
    unlock_profile(&base, "cursor", "work").unwrap();
    let stopped = tray_menu(&base).unwrap();
    assert!(stopped.items.iter().any(|item| matches!(
        item,
        TrayMenuItem::Header(text) if text.contains("stopped")
    )));
}

#[test]
fn quick_create_skips_retained_and_occupied_profile_names() {
    let base = tmp("create-after-keep-data");
    add_profile(&base, "cursor", "work", None, None).unwrap();
    let preserved = profile_dir(&base, "cursor", "work").join("data/settings.json");
    fs::write(&preserved, b"retained original settings").unwrap();
    remove_profile(&base, "cursor", "work", false).unwrap();
    add_profile(&base, "cursor", "home", None, None).unwrap();
    let other_home = profile_dir(&base, "cursor", "home").join("data/untouched-settings");
    fs::write(&other_home, b"registered other account").unwrap();
    let occupied = profile_dir(&base, "cursor", "profile-2");
    fs::write(&occupied, b"an unrelated existing file").unwrap();

    let action = tray_menu(&base)
        .unwrap()
        .items
        .into_iter()
        .find_map(|item| match item {
            TrayMenuItem::Action {
                action: ref action @ TrayAction::Create { ref app, .. },
                enabled: true,
                ..
            } if app == "cursor" => Some(action.clone()),
            _ => None,
        })
        .expect("create action remains available");
    assert_eq!(
        action,
        TrayAction::Create {
            app: "cursor".into(),
            profile: "profile-3".into(),
        }
    );
    execute_tray_action(&base, &action).unwrap();
    let new_data = profile_dir(&base, "cursor", "profile-3").join("data");
    assert!(new_data.is_dir());
    let launch = TrayAction::Launch {
        app: "cursor".into(),
        profile: "profile-3".into(),
    };
    let options = RunOptions {
        binary_path: Some(common::canary_app()),
        no_oauth_warn: true,
        ..RunOptions::default()
    };
    for _ in 0..2 {
        execute_tray_action_with(&base, &launch, &options, &mut |_| {}).unwrap();
        assert!(new_data.join("token.txt").is_file());
    }
    assert_eq!(fs::read(preserved).unwrap(), b"retained original settings");
    assert_eq!(fs::read(other_home).unwrap(), b"registered other account");
    assert_eq!(fs::read(occupied).unwrap(), b"an unrelated existing file");
    assert_eq!(load_store(&base).unwrap().len(), 2);
    remove_profile(&base, "cursor", "home", true).unwrap();
    remove_profile(&base, "cursor", "profile-3", true).unwrap();
    fs::remove_dir_all(base).unwrap();
}

#[cfg(any(unix, windows))]
#[test]
fn tray_refuses_to_measure_or_act_on_redirected_profile_folders() {
    let base = tmp("redirected-profile-menu");
    let outside = tmp("redirected-profile-menu-foreign");
    let outside_bytes = b"x".repeat(35119);
    fs::write(outside.join("untouched"), &outside_bytes).unwrap();
    add_profile(&base, "cursor", "work", None, None).unwrap();
    let folder = profile_dir(&base, "cursor", "work");
    let backup = folder.with_file_name("real-work");
    fs::rename(&folder, &backup).unwrap();
    let missing = tray_menu(&base).unwrap();
    assert!(missing.items.iter().any(|item| matches!(
        item, TrayMenuItem::Header(text)
            if text.starts_with("Cursor / work") && text.contains("folder missing")
    )));
    assert!(missing.items.iter().any(|item| matches!(
        item, TrayMenuItem::Action {label, enabled: false, .. } if label == "Launch Cursor (work)"
    )));
    assert!(missing.items.iter().any(|item| matches!(
        item, TrayMenuItem::Action {label, enabled: true, .. } if label == "Purge Cursor (work)"
    )));
    #[cfg(unix)]
    std::os::unix::fs::symlink(&outside, &folder).unwrap();
    #[cfg(windows)]
    assert!(std::process::Command::new("cmd.exe")
        .args(["/C", "mklink", "/J"])
        .arg(&folder)
        .arg(&outside)
        .output()
        .unwrap()
        .status
        .success());
    assert_eq!(disk_usage(&folder), 0);
    let live_menu = tray_menu(&base).unwrap();
    assert!(live_menu.items.iter().any(|item| matches!(
        item, TrayMenuItem::Header(text)
            if text.starts_with("Cursor / work") && text.contains("folder unavailable")
    )));
    for expected in ["Launch", "Purge"] {
        assert!(live_menu.items.iter().any(|item| matches!(
            item, TrayMenuItem::Action {label, enabled: false, .. }
                if label.starts_with(expected) && label.contains("Cursor (work)")
        )));
    }
    assert!(live_menu.items.iter().any(|item| matches!(
        item,
        TrayMenuItem::Action {
            action: TrayAction::Create { app, profile },
            enabled: true,
            ..
        } if app == "cursor" && profile == "home"
    )));
    assert_eq!(fs::read(outside.join("untouched")).unwrap(), outside_bytes);
    #[cfg(unix)]
    fs::remove_file(&folder).unwrap();
    #[cfg(windows)]
    fs::remove_dir(&folder).unwrap();
    fs::rename(&backup, &folder).unwrap();
    assert!(tray_menu(&base).unwrap().items.iter().any(|item| matches!(
        item, TrayMenuItem::Action {label, enabled: true, .. } if label == "Launch Cursor (work)"
    )));
    remove_profile(&base, "cursor", "work", true).unwrap();
    fs::remove_dir_all(base).unwrap();
    fs::remove_dir_all(outside).unwrap();
}

#[test]
fn format_bytes_is_stable_and_disk_usage_ignores_symlinks() {
    assert_eq!(format_bytes(0), "0 B");
    assert_eq!(format_bytes(1023), "1023 B");
    assert_eq!(format_bytes(1024), "1.0 KiB");
    assert_eq!(format_bytes(1536), "1.5 KiB");
    assert_eq!(format_bytes(1024 * 1024), "1.0 MiB");
    assert_eq!(format_bytes(3 * 1024 * 1024 * 1024), "3.0 GiB");

    let base = tmp("disk");
    let outside = tmp("disk-outside");
    fs::write(outside.join("outside.bin"), "x".repeat(4096)).unwrap();
    add_profile(&base, "cursor", "usage", None, None).unwrap();
    let data = profile_dir(&base, "cursor", "usage").join("data");
    fs::write(data.join("inside.bin"), "x".repeat(100)).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(outside.join("outside.bin"), data.join("linked.bin")).unwrap();
    assert_eq!(disk_usage(&data), 100);
}

#[test]
fn tray_actions_use_the_core_create_launch_and_purge_paths() {
    let base = tmp("actions");
    let menu = tray_menu(&base).unwrap();
    let create = menu
        .items
        .iter()
        .find_map(|item| match item {
            TrayMenuItem::Action {
                action: TrayAction::Create { app, profile },
                ..
            } if app == "discord" => Some(TrayAction::Create {
                app: app.clone(),
                profile: profile.clone(),
            }),
            _ => None,
        })
        .unwrap();
    execute_tray_action(&base, &create).unwrap();
    let (app, profile) = match &create {
        TrayAction::Create { app, profile } => (app.clone(), profile.clone()),
        _ => unreachable!(),
    };
    assert!(load_store(&base)
        .unwrap()
        .contains_key(&(app.clone(), profile.clone())));

    let canary = common::canary_app();
    let opts = RunOptions {
        binary_path: Some(canary.clone()),
        ..RunOptions::default()
    };
    let mut warnings = Vec::new();
    execute_tray_action_with(
        &base,
        &TrayAction::Launch {
            app: app.clone(),
            profile: profile.clone(),
        },
        &opts,
        &mut |line| warnings.push(line.to_string()),
    )
    .unwrap();
    assert!(warnings.iter().any(|line| line.contains("warning:")));
    assert!(warnings.iter().any(|line| line.contains("discord://")));
    let token = profile_dir(&base, &app, &profile)
        .join("data")
        .join("token.txt");
    assert!(token.is_file(), "the canary launched through the core path");

    execute_tray_action(
        &base,
        &TrayAction::Purge {
            app: app.clone(),
            profile: profile.clone(),
        },
    )
    .unwrap();
    assert!(!profile_dir(&base, &app, &profile).exists());
    assert!(load_store(&base).unwrap().is_empty());
}

#[test]
fn tray_menu_surfaces_a_corrupt_store() {
    let base = tmp("corrupt");
    fs::write(base.join("profiles.json"), "{ not json").unwrap();
    let err = tray_menu(&base).unwrap_err();
    assert_eq!(err.code(), 13);
}

#[cfg(unix)]
#[test]
fn profile_disk_usage_does_not_follow_directory_links() {
    let base = tmp("disk-dir");
    let outside = tmp("disk-dir-outside");
    fs::write(outside.join("big.bin"), "x".repeat(8192)).unwrap();
    add_profile(&base, "cursor", "linked", None, None).unwrap();
    let data = profile_dir(&base, "cursor", "linked").join("data");
    std::os::unix::fs::symlink(&outside, data.join("extensions")).unwrap();
    assert_eq!(disk_usage(&data), 0);
}

#[cfg(target_os = "linux")]
#[test]
fn tray_launch_reports_a_vendor_nonzero_exit_instead_of_success() {
    let base = tmp("exited-app");
    add_profile(&base, "cursor", "work", None, None).unwrap();
    let action = TrayAction::Launch {
        app: "cursor".into(),
        profile: "work".into(),
    };
    let opts = RunOptions {
        binary_path: Some(PathBuf::from("/usr/bin/false")),
        no_oauth_warn: true,
        ..RunOptions::default()
    };
    let failure = execute_tray_action_with(&base, &action, &opts, &mut |_| {})
        .expect_err("an unsuccessful vendor exit must not appear as successful tray launch");
    assert!(failure.to_string().contains("exited with status 1"));
    let success = RunOptions {
        binary_path: Some(PathBuf::from("/usr/bin/true")),
        ..opts
    };
    execute_tray_action_with(&base, &action, &success, &mut |_| {}).unwrap();
    assert!(profile_dir(&base, "cursor", "work").join("data").is_dir());
    fs::remove_dir_all(base).unwrap();
}
