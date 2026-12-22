use separately::*;
use std::path::PathBuf;

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("separately-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[test]
fn recipes_parse_and_statuses() {
    let rs = builtin_recipes();
    assert_eq!(rs.len(), 5);
    assert!(rs.iter().filter(|r| r.status == Status::Untested).count() == 4);
    let teams = find_recipe("microsoft-teams").unwrap();
    assert_eq!(teams.status, Status::Unsupported);
    assert!(!teams.reason.is_empty());
}

#[test]
fn invalid_recipe_rejected() {
    assert!(parse_recipe(
        "schema: 2\nid: x\nname: X\nstatus: untested\nexecutables:\n  linux: [x]\n"
    )
    .is_err());
    assert!(parse_recipe(
        "schema: 1\nid: Bad Id\nname: X\nstatus: untested\nexecutables:\n  linux: [x]\n"
    )
    .is_err());
}

#[test]
fn add_remove_and_unsupported_refusal() {
    let base = tmp("add");
    let dir = add_profile(&base, "cursor", "work", Some("#2563eb")).unwrap();
    assert!(dir.join("profile.json").exists());
    assert!(dir.join("icon.svg").exists());
    assert!(add_profile(&base, "microsoft-teams", "work", None).is_err());
    remove_profile(&base, "cursor", "work", true).unwrap();
    assert!(!dir.exists());
}

#[test]
fn dry_run_and_bwrap_construction() {
    let base = tmp("run");
    let r = find_recipe("cursor").unwrap();
    let spec = build_command(&r, &base, "work", false).unwrap();
    // Compare whole paths built the same way the planner builds them, so the
    // assertion holds on every separator convention (Windows included).
    let data_dir = profile_dir(&base, "cursor", "work").join("data");
    let expected = format!("--user-data-dir={}", data_dir.display());
    assert!(spec.args.contains(&expected), "args: {:?}", spec.args);
    if os_key() == "linux" {
        let sandboxed = build_command(&r, &base, "work", true).unwrap();
        assert_eq!(sandboxed.program, "bwrap");
        assert!(sandboxed.args.contains(&"--ro-bind".to_string()));
    }
    let teams = find_recipe("microsoft-teams").unwrap();
    assert!(build_command(&teams, &base, "work", false).is_err());
}

#[cfg(unix)]
#[test]
fn link_share_symlink_and_guard() {
    let base = tmp("link");
    add_profile(&base, "cursor", "work", None).unwrap();
    let made = link_share(&base, "cursor", "work", &["extensions".to_string()]).unwrap();
    assert!(made[0].symlink_metadata().unwrap().file_type().is_symlink());
    assert!(link_share(&base, "cursor", "work", &["cookies".to_string()]).is_err());
}

#[test]
fn launcher_generators() {
    let r = find_recipe("discord").unwrap();
    let entry = desktop_entry(&r, "alt", &PathBuf::from("/tmp/icon.svg"));
    assert!(entry.contains("StartupWMClass=separately-discord-alt"));
    assert!(macos_plist(&r, "alt").contains("com.separately.discord.alt"));
    assert!(windows_launcher(&r, "alt").contains("experimental"));
    assert!(badged_svg("Discord", "#f00").contains("#f00"));
}
