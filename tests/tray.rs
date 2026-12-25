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
