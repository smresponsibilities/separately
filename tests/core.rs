use separately::*;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn tmp(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("separately-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

#[cfg(unix)]
fn link_dir(target: &Path, link: &Path) {
    std::os::unix::fs::symlink(target, link).unwrap();
}

#[cfg(windows)]
fn link_dir(target: &Path, link: &Path) {
    let ok = std::process::Command::new("cmd")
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

fn fixture(id: &str) -> Recipe {
    Recipe {
        schema: 1,
        id: id.to_string(),
        name: "Fixture".into(),
        status: Status::Untested,
        oauth_mode: OauthMode::None,
        reason: String::new(),
        executables: BTreeMap::new(),
        args: vec![],
        env: BTreeMap::new(),
        shareable: vec![],
        caveats: vec![],
    }
}

fn valid_text() -> String {
    "schema: 1\nid: x\nname: X\nstatus: untested\noauth_mode: none\nexecutables:\n  linux: [x]\n"
        .to_string()
}

#[test]
fn recipes_parse_and_statuses() {
    let rs = builtin_recipes();
    assert_eq!(rs.len(), 5);
    assert!(rs.iter().filter(|r| r.status == Status::Untested).count() == 4);
    let teams = find_recipe("microsoft-teams").unwrap();
    assert_eq!(teams.status, Status::Unsupported);
    assert_eq!(teams.oauth_mode, OauthMode::None);
    assert!(!teams.reason.is_empty());
    let cursor = find_recipe("cursor").unwrap();
    assert_eq!(cursor.oauth_mode, OauthMode::CustomScheme);
}

#[test]
fn invalid_recipe_names_field_and_line() {
    assert!(parse_recipe(&valid_text()).is_ok());

    let bad_schema = parse_recipe(&valid_text().replace("schema: 1", "schema: 2")).unwrap_err();
    assert_eq!(bad_schema.code(), 12);
    assert!(matches!(
        bad_schema,
        Failure::InvalidInput { ref field, line: 1, .. } if field == "schema"
    ));

    let no_oauth = parse_recipe(&valid_text().replace("oauth_mode: none\n", "")).unwrap_err();
    assert!(matches!(
        no_oauth,
        Failure::InvalidInput { ref field, .. } if field == "oauth_mode"
    ));

    let no_status = parse_recipe(&valid_text().replace("status: untested\n", "")).unwrap_err();
    assert!(matches!(
        no_status,
        Failure::InvalidInput { ref field, .. } if field == "status"
    ));

    let bad_status = parse_recipe(&valid_text().replace("untested", "maybe")).unwrap_err();
    assert!(matches!(
        bad_status,
        Failure::InvalidInput { ref field, line: 4, .. } if field == "status"
    ));

    let meta =
        parse_recipe(&valid_text().replace("executables:", "args: [--x=1; rm]\nexecutables:"))
            .unwrap_err();
    assert!(matches!(
        meta,
        Failure::InvalidInput { ref field, line: 6, .. } if field == "args"
    ));

    let unknown =
        parse_recipe(&valid_text().replace("name: X\n", "name: X\ncolour: red\n")).unwrap_err();
    assert!(matches!(
        unknown,
        Failure::InvalidInput { ref field, line: 4, .. } if field == "colour"
    ));

    let bad_os = parse_recipe(&valid_text().replace("linux:", "freebsd:")).unwrap_err();
    assert!(matches!(
        bad_os,
        Failure::InvalidInput { ref field, line: 7, .. } if field == "freebsd"
    ));

    let empty_exec = parse_recipe(&valid_text().replace("linux: [x]", "linux: []")).unwrap_err();
    assert!(matches!(
        empty_exec,
        Failure::InvalidInput { ref field, line: 7, .. } if field == "linux"
    ));

    let dup_key = parse_recipe(&valid_text().replace("name: X\n", "name: X\nid: y\n")).unwrap_err();
    assert!(matches!(
        dup_key,
        Failure::InvalidInput { ref field, line: 4, .. } if field == "id"
    ));

    let r = parse_recipe(&valid_text()).unwrap();
    let dup = validate_set(&[r.clone(), r]).unwrap_err();
    assert_eq!(dup.code(), 12);
    assert!(matches!(dup, Failure::InvalidInput { ref field, .. } if field == "id"));
}

#[test]
fn add_remove_and_unsupported_refusal() {
    let base = tmp("add");
    let dir = add_profile(&base, "cursor", "work", Some("#2563eb")).unwrap();
    assert!(dir.join("icon.svg").exists());
    let store = load_store(&base).unwrap();
    assert!(store.contains_key(&("cursor".to_string(), "work".to_string())));

    let again = add_profile(&base, "cursor", "work", None).unwrap_err();
    assert_eq!(again.code(), 12);
    assert!(matches!(again, Failure::InvalidInput { ref field, .. } if field == "profile"));

    let teams = add_profile(&base, "microsoft-teams", "work", None).unwrap_err();
    assert_eq!(teams.code(), 20);

    remove_profile(&base, "cursor", "work", true).unwrap();
    assert!(!dir.exists());
    assert!(load_store(&base).unwrap().is_empty());

    let missing = remove_profile(&base, "cursor", "work", true).unwrap_err();
    assert_eq!(missing.code(), 12);
}

#[test]
fn dry_run_and_bwrap_construction() {
    let base = tmp("run");
    let r = find_recipe("cursor").unwrap();
    let spec = build_command(&r, &base, "work", false).unwrap();
    // Build the expected path from the temp root by hand, not via profile_dir,
    // so a layout regression cannot pass the comparison by construction.
    let data_dir = base
        .join("profiles")
        .join("cursor")
        .join("work")
        .join("data");
    let expected = format!("--user-data-dir={}", data_dir.display());
    assert!(spec.args.contains(&expected), "args: {:?}", spec.args);
    let sandboxed = build_command(&r, &base, "work", true);
    if os_key() == "linux" {
        let spec = sandboxed.unwrap();
        assert_eq!(spec.program, "bwrap");
        assert!(spec.args.contains(&"--ro-bind".to_string()));
    } else {
        let f = sandboxed.unwrap_err();
        assert_eq!(f.code(), 11);
    }
    let teams = find_recipe("microsoft-teams").unwrap();
    let refused = build_command(&teams, &base, "work", false).unwrap_err();
    assert_eq!(refused.code(), 20);
    let no_candidate = build_command(&fixture("fixture"), &base, "work", false).unwrap_err();
    assert_eq!(no_candidate.code(), 10);
}

#[test]
fn resolve_executable_missing_binary() {
    let base = tmp("resolve");
    let r = find_recipe("cursor").unwrap();
    let missing = base.join("nope").join("cursor");
    let f = resolve_executable(&r, Some(&missing)).unwrap_err();
    assert_eq!(f.code(), 10);
    assert!(
        matches!(f, Failure::BinaryNotFound { ref checked, .. } if checked == &vec![missing.clone()])
    );

    let present = base.join("cursor");
    std::fs::write(&present, "#!/bin/sh\n").unwrap();
    assert_eq!(resolve_executable(&r, Some(&present)).unwrap(), present);
}

#[test]
fn rollback_on_failed_add() {
    let base = tmp("rollback");
    let app_dir = base.join("profiles").join("cursor");
    std::fs::create_dir_all(&app_dir).unwrap();
    // A stray file where the profile directory must go makes the commit fail.
    std::fs::write(app_dir.join("work"), "in the way").unwrap();
    let f = add_profile(&base, "cursor", "work", None).unwrap_err();
    assert_eq!(f.code(), 31);
    assert!(matches!(f, Failure::PartialSetupRolledBack { ref step, .. } if step == "commit"));
    assert!(load_store(&base).unwrap().is_empty());
    let leftovers: Vec<_> = std::fs::read_dir(&app_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with(".staging-"))
        .collect();
    assert!(leftovers.is_empty(), "staging dirs: {leftovers:?}");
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
fn corrupt_store_is_backed_up() {
    let base = tmp("corrupt");
    std::fs::write(base.join("profiles.json"), "{ this is not json").unwrap();
    let f = load_store(&base).unwrap_err();
    assert_eq!(f.code(), 13);
    let backup = match &f {
        Failure::StoreCorrupt { backup, .. } => backup.clone(),
        other => panic!("unexpected failure: {other:?}"),
    };
    assert_eq!(
        std::fs::read_to_string(&backup).unwrap(),
        "{ this is not json"
    );
    assert_eq!(corrupt_backups(&base), vec![backup]);
    assert!(!base.join("profiles.json").exists());
    // A second corruption keeps the first backup.
    std::fs::write(base.join("profiles.json"), "{ broken again").unwrap();
    let again = load_store(&base).unwrap_err();
    assert_eq!(again.code(), 13);
    let backups = corrupt_backups(&base);
    assert_eq!(backups.len(), 2);
    let kept: Vec<String> = backups
        .iter()
        .map(|p| std::fs::read_to_string(p).unwrap())
        .collect();
    assert!(kept.contains(&"{ this is not json".to_string()), "{kept:?}");
    assert!(kept.contains(&"{ broken again".to_string()), "{kept:?}");
    // The next run starts from a fresh store and succeeds.
    add_profile(&base, "cursor", "work", None).unwrap();
    assert!(load_store(&base).unwrap().len() == 1);
}

#[test]
fn purge_refuses_symlink_outside_root() {
    let base = tmp("escape");
    add_profile(&base, "cursor", "work", None).unwrap();
    let outside = tmp("escape-outside");
    let dir = base.join("profiles").join("cursor").join("work");
    std::fs::remove_dir_all(&dir).unwrap();
    link_dir(&outside, &dir);
    let f = remove_profile(&base, "cursor", "work", true).unwrap_err();
    assert_eq!(f.code(), 21);
    assert!(matches!(f, Failure::IsolationBreachRisk { .. }));
    assert!(outside.exists());
    assert!(load_store(&base)
        .unwrap()
        .contains_key(&("cursor".to_string(), "work".to_string())));
    // Without purge the entry is dropped and the external target is untouched.
    remove_profile(&base, "cursor", "work", false).unwrap();
    assert!(load_store(&base).unwrap().is_empty());
    assert!(outside.exists());
    assert!(dir.symlink_metadata().is_ok());
}

#[test]
fn purge_refuses_dir_under_symlinked_app() {
    let base = tmp("escape-nested");
    add_profile(&base, "cursor", "work", None).unwrap();
    let outside = tmp("escape-nested-outside");
    let app_dir = base.join("profiles").join("cursor");
    std::fs::rename(&app_dir, outside.join("cursor")).unwrap();
    link_dir(&outside.join("cursor"), &app_dir);
    let f = remove_profile(&base, "cursor", "work", true).unwrap_err();
    assert_eq!(f.code(), 21);
    assert!(matches!(f, Failure::IsolationBreachRisk { .. }));
    assert!(outside.join("cursor").join("work").exists());
}

#[test]
fn purge_refuses_locked_profile() {
    let base = tmp("lock");
    add_profile(&base, "cursor", "work", None).unwrap();
    lock_profile(&base, "cursor", "work", std::process::id()).unwrap();
    assert_eq!(
        locked_pids(&base, "cursor", "work"),
        vec![std::process::id()]
    );
    let f = remove_profile(&base, "cursor", "work", true).unwrap_err();
    assert_eq!(f.code(), 30);
    assert!(matches!(f, Failure::ProfileLocked { .. }));
    let dir = base.join("profiles").join("cursor").join("work");
    assert!(dir.exists());
    assert!(load_store(&base)
        .unwrap()
        .contains_key(&("cursor".to_string(), "work".to_string())));
    unlock_profile(&base, "cursor", "work").unwrap();
    assert!(locked_pids(&base, "cursor", "work").is_empty());
    remove_profile(&base, "cursor", "work", true).unwrap();
    assert!(!dir.exists());
}

#[cfg(unix)]
#[test]
fn link_share_symlink_and_guard() {
    let base = tmp("link");
    add_profile(&base, "cursor", "work", None).unwrap();
    let made = link_share(&base, "cursor", "work", &["extensions".to_string()]).unwrap();
    assert!(made[0].symlink_metadata().unwrap().file_type().is_symlink());
    let cookies = link_share(&base, "cursor", "work", &["cookies".to_string()]).unwrap_err();
    assert_eq!(cookies.code(), 21);
    let traversal = link_share(&base, "cursor", "work", &["..".to_string()]).unwrap_err();
    assert_eq!(traversal.code(), 12);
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
