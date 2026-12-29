mod common;

use separately::*;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

fn tmp(name: &str) -> PathBuf {
    common::isolated_host_dirs();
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
        verification: Verification::default(),
        oauth_scheme: String::new(),
        reason: String::new(),
        detect: BTreeMap::new(),
        executables: BTreeMap::new(),
        args: vec![],
        env: BTreeMap::new(),
        sensitive_paths: vec![],
        shareable_paths: vec![],
        caveats: vec![],
        window_stamp: false,
    }
}

fn valid_text() -> String {
    "schema: 1\nid: x\nname: X\nstatus: untested\noauth_mode: none\nverification:\n  tier: untested\n  verified_os: []\n  last_verified: null\nexecutables:\n  linux: [x]\ndetect:\n  linux: [x]\n"
        .to_string()
}

#[test]
fn recipes_parse_and_statuses() {
    common::isolated_host_dirs();
    let rs = builtin_recipes();
    assert_eq!(rs.len(), 7);
    assert_eq!(
        rs.iter().filter(|r| r.status == Status::Untested).count(),
        5
    );
    assert_eq!(find_recipe("vscode").unwrap().status, Status::Tested);
    assert_eq!(check_recipes().unwrap(), 7);
    let teams = find_recipe("microsoft-teams").unwrap();
    assert_eq!(teams.status, Status::Unsupported);
    assert_eq!(teams.oauth_mode, OauthMode::None);
    assert!(!teams.reason.is_empty());
    let cursor = find_recipe("cursor").unwrap();
    assert_eq!(cursor.oauth_mode, OauthMode::CustomScheme);
    let slack = find_recipe("slack").unwrap();
    assert_eq!(slack.oauth_mode, OauthMode::Loopback);
    for id in [
        "cursor",
        "vscode",
        "discord",
        "claude-desktop",
        "slack",
        "telegram",
    ] {
        let r = find_recipe(id).unwrap();
        assert!(!r.detect.is_empty(), "{id} has no detect paths");
        assert!(!r.executables.is_empty(), "{id} has no executables");
    }
    assert!(find_recipe("vs-code").is_err());
}

#[test]
fn invalid_recipe_names_field_and_line() {
    assert!(parse_recipe(&valid_text()).is_ok());
    assert!(!parse_recipe(&valid_text()).unwrap().window_stamp);
    let stamped =
        parse_recipe(&valid_text().replace("id: x\n", "id: x\nwindow_stamp: true\n")).unwrap();
    assert!(stamped.window_stamp);
    let bad_stamp =
        parse_recipe(&valid_text().replace("id: x\n", "id: x\nwindow_stamp: maybe\n")).unwrap_err();
    assert!(matches!(
        bad_stamp,
        Failure::InvalidInput { ref field, line: 3, .. } if field == "window_stamp"
    ));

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
        Failure::InvalidInput { ref field, line: 10, .. } if field == "args"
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
        Failure::InvalidInput { ref field, line: 11, .. } if field == "freebsd"
    ));

    let empty_exec = parse_recipe(&valid_text().replace("linux: [x]", "linux: []")).unwrap_err();
    assert!(matches!(
        empty_exec,
        Failure::InvalidInput { ref field, line: 11, .. } if field == "linux"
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
fn verification_metadata_is_required_valid_and_consistent() {
    common::isolated_host_dirs();
    let recipe = parse_recipe(&valid_text()).unwrap();
    assert_eq!(recipe.verification.tier, VerificationTier::Untested);
    assert!(recipe.verification.verified_os.is_empty());
    assert!(recipe.verification.last_verified.is_none());

    let ci = valid_text()
        .replace("tier: untested", "tier: ci_real_app")
        .replace("verified_os: []", "verified_os: [windows, linux, macos]")
        .replace("last_verified: null", "last_verified: 2026-12");
    let parsed = parse_recipe(&ci).unwrap();
    assert_eq!(parsed.verification.tier, VerificationTier::CiRealApp);
    for tier in ["ci_canary", "ci_real_app", "physical_verified"] {
        let text = ci.replace("tier: ci_real_app", &format!("tier: {tier}"));
        assert_eq!(
            parse_recipe(&text).unwrap().verification.tier.as_str(),
            tier
        );
    }
    assert_eq!(
        parsed.verification.verified_os,
        vec![
            "windows".to_string(),
            "linux".to_string(),
            "macos".to_string()
        ]
    );
    assert_eq!(
        parsed.verification.last_verified.as_deref(),
        Some("2026-12")
    );

    let block = "verification:\n  tier: untested\n  verified_os: []\n  last_verified: null\n";
    let missing = parse_recipe(&valid_text().replace(block, "")).unwrap_err();
    assert!(matches!(missing, Failure::InvalidInput { ref field, .. } if field == "verification"));
    let bad_tier =
        parse_recipe(&valid_text().replace("tier: untested", "tier: manual")).unwrap_err();
    assert!(
        matches!(bad_tier, Failure::InvalidInput { ref field, .. } if field == "verification.tier")
    );
    let bad_os = parse_recipe(&valid_text().replace("verified_os: []", "verified_os: [freebsd]"))
        .unwrap_err();
    assert!(
        matches!(bad_os, Failure::InvalidInput { ref field, .. } if field == "verification.verified_os")
    );
    let duplicate_os =
        parse_recipe(&valid_text().replace("verified_os: []", "verified_os: [linux, linux]"))
            .unwrap_err();
    assert!(
        matches!(duplicate_os, Failure::InvalidInput { ref field, .. } if field == "verification.verified_os")
    );
    let bad_month =
        parse_recipe(&valid_text().replace("last_verified: null", "last_verified: 2026-13"))
            .unwrap_err();
    assert!(
        matches!(bad_month, Failure::InvalidInput { ref field, .. } if field == "verification.last_verified")
    );
    let quoted_null =
        parse_recipe(&valid_text().replace("last_verified: null", "last_verified: \"null\""))
            .unwrap_err();
    assert!(
        matches!(quoted_null, Failure::InvalidInput { ref field, .. } if field == "verification.last_verified")
    );
    let untested_with_evidence =
        parse_recipe(&valid_text().replace("verified_os: []", "verified_os: [linux]")).unwrap_err();
    assert!(
        matches!(untested_with_evidence, Failure::InvalidInput { ref field, .. } if field == "verification")
    );
    let verified_without_evidence =
        parse_recipe(&valid_text().replace("tier: untested", "tier: ci_canary")).unwrap_err();
    assert!(
        matches!(verified_without_evidence, Failure::InvalidInput { ref field, .. } if field == "verification")
    );

    for recipe in builtin_recipes() {
        if recipe.id == "vscode" {
            // Promoted by the real-app E2E once all three OS lanes passed.
            assert_eq!(recipe.verification.tier, VerificationTier::CiRealApp);
            assert_eq!(
                recipe.verification.verified_os,
                vec![
                    "windows".to_string(),
                    "linux".to_string(),
                    "macos".to_string()
                ]
            );
            assert!(recipe.verification.last_verified.is_some());
            continue;
        }
        assert_eq!(
            recipe.verification.tier,
            VerificationTier::Untested,
            "{}",
            recipe.id
        );
        assert!(recipe.verification.verified_os.is_empty(), "{}", recipe.id);
        assert!(recipe.verification.last_verified.is_none(), "{}", recipe.id);
    }
}

#[test]
fn add_remove_and_unsupported_refusal() {
    let base = tmp("add");
    let dir = add_profile(&base, "cursor", "add", Some("#2563eb"), None).unwrap();
    assert!(dir.join("icon.svg").exists());
    let store = load_store(&base).unwrap();
    assert!(store.contains_key(&("cursor".to_string(), "add".to_string())));

    let again = add_profile(&base, "cursor", "add", None, None).unwrap_err();
    assert_eq!(again.code(), 12);
    assert!(matches!(again, Failure::InvalidInput { ref field, .. } if field == "profile"));

    let teams = add_profile(&base, "microsoft-teams", "add", None, None).unwrap_err();
    assert_eq!(teams.code(), 20);

    remove_profile(&base, "cursor", "add", true).unwrap();
    assert!(!dir.exists());
    assert!(load_store(&base).unwrap().is_empty());

    let missing = remove_profile(&base, "cursor", "add", true).unwrap_err();
    assert_eq!(missing.code(), 12);
}

#[test]
fn dry_run_and_bwrap_construction() {
    let base = tmp("run");
    let r = find_recipe("cursor").unwrap();
    let spec = build_command(&r, &base, "work", false, None).unwrap();
    // Build the expected path from the temp root by hand, not via profile_dir,
    // so a layout regression cannot pass the comparison by construction.
    let data_dir = base
        .join("profiles")
        .join("cursor")
        .join("work")
        .join("data");
    let expected = format!("--user-data-dir={}", data_dir.display());
    assert!(spec.args.contains(&expected), "args: {:?}", spec.args);
    let sandboxed = build_command(&r, &base, "work", true, None);
    if os_key() == "linux" {
        let spec = sandboxed.unwrap();
        assert_eq!(spec.program, "bwrap");
        assert!(spec.args.contains(&"--ro-bind".to_string()));
    } else {
        let f = sandboxed.unwrap_err();
        assert_eq!(f.code(), 11);
    }
    let teams = find_recipe("microsoft-teams").unwrap();
    let refused = build_command(&teams, &base, "work", false, None).unwrap_err();
    assert_eq!(refused.code(), 20);
    let no_candidate = build_command(&fixture("fixture"), &base, "work", false, None).unwrap_err();
    assert_eq!(no_candidate.code(), 10);
}

#[test]
fn recipe_env_expands_profile_dir_in_plans() {
    let base = tmp("env-expand");
    for id in ["vscode", "cursor"] {
        let recipe = find_recipe(id).unwrap();
        let data_dir = base.join("profiles").join(id).join("work").join("data");
        let cli_dir = data_dir.join("cli").to_string_lossy().into_owned();
        let expected_data_arg = format!("--user-data-dir={}", data_dir.display());
        for spec in [
            build_command(&recipe, &base, "work", false, None).unwrap(),
            plan_spec(&recipe, &base, "work", false, None).unwrap(),
        ] {
            assert!(
                spec.args.contains(&expected_data_arg),
                "{id} args: {:?}",
                spec.args
            );
            if id == "vscode" {
                let extensions_dir = data_dir.join("extensions");
                let expected_ext = format!("--extensions-dir={}", extensions_dir.display());
                assert!(
                    spec.args.contains(&expected_ext),
                    "{id} args: {:?}",
                    spec.args
                );
            }
            let value = spec
                .env
                .iter()
                .find(|(key, _)| key == "VSCODE_CLI_DATA_DIR")
                .map(|(_, value)| value.as_str());
            assert_eq!(value, Some(cli_dir.as_str()), "{id}");
            for arg in &spec.args {
                assert!(
                    !arg.contains("{profile_dir}"),
                    "{id} arg was not expanded: {arg}"
                );
            }
            for (key, value) in &spec.env {
                assert!(
                    !value.contains("{profile_dir}"),
                    "{id} env {key} was not expanded: {value}"
                );
            }
            #[cfg(windows)]
            {
                assert!(!cli_dir.contains('/'), "{id}: {cli_dir}");
                assert!(
                    !spec.env.iter().any(|(_, value)| value.contains('/')),
                    "{id} env has mixed separators: {:?}",
                    spec.env
                );
                assert!(
                    !spec.args.iter().any(|arg| arg.contains('/')),
                    "{id} args have mixed separators: {:?}",
                    spec.args
                );
            }
        }
        #[cfg(target_os = "linux")]
        if preflight_sandbox().is_ok() {
            let spec = build_command(&recipe, &base, "work", true, None).unwrap();
            assert_eq!(spec.program, "bwrap");
            assert!(
                spec.args.windows(3).any(|w| {
                    w[0] == "--setenv"
                        && w[1] == "VSCODE_CLI_DATA_DIR"
                        && w[2].as_str() == cli_dir.as_str()
                }),
                "{id} bwrap args did not forward VSCODE_CLI_DATA_DIR: {:?}",
                spec.args
            );
        }
    }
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
    std::fs::write(app_dir.join("rollback"), "in the way").unwrap();
    let f = add_profile(&base, "cursor", "rollback", None, None).unwrap_err();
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
    // Recovery operates under the canonical store lease. On Windows the
    // temp path can use an 8.3 alias while the receipt uses a verbatim path.
    // Compare actual backup identity without dropping the one-file assertion.
    let written = corrupt_backups(&base);
    assert_eq!(written.len(), 1);
    assert_eq!(
        std::fs::canonicalize(&written[0]).unwrap(),
        std::fs::canonicalize(&backup).unwrap()
    );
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
    add_profile(&base, "cursor", "corrupt", None, None).unwrap();
    assert!(load_store(&base).unwrap().len() == 1);
}

#[test]
fn purge_refuses_symlink_outside_root() {
    let base = tmp("escape");
    add_profile(&base, "cursor", "escape", None, None).unwrap();
    let outside = tmp("escape-outside");
    let dir = base.join("profiles").join("cursor").join("escape");
    std::fs::remove_dir_all(&dir).unwrap();
    link_dir(&outside, &dir);
    let f = remove_profile(&base, "cursor", "escape", true).unwrap_err();
    assert_eq!(f.code(), 21);
    assert!(matches!(f, Failure::IsolationBreachRisk { .. }));
    assert!(outside.exists());
    assert!(load_store(&base)
        .unwrap()
        .contains_key(&("cursor".to_string(), "escape".to_string())));
    // Without purge the entry is dropped and the external target is untouched.
    remove_profile(&base, "cursor", "escape", false).unwrap();
    assert!(load_store(&base).unwrap().is_empty());
    assert!(outside.exists());
    assert!(dir.symlink_metadata().is_ok());
}

#[test]
fn purge_refuses_dir_under_symlinked_app() {
    let base = tmp("escape-nested");
    add_profile(&base, "cursor", "escaped", None, None).unwrap();
    let outside = tmp("escape-nested-outside");
    let app_dir = base.join("profiles").join("cursor");
    std::fs::rename(&app_dir, outside.join("cursor")).unwrap();
    link_dir(&outside.join("cursor"), &app_dir);
    let f = remove_profile(&base, "cursor", "escaped", true).unwrap_err();
    assert_eq!(f.code(), 21);
    assert!(matches!(f, Failure::IsolationBreachRisk { .. }));
    assert!(outside.join("cursor").join("escaped").exists());
}

#[test]
fn purge_refuses_locked_profile() {
    let base = tmp("lock");
    add_profile(&base, "cursor", "locked", None, None).unwrap();
    lock_profile(&base, "cursor", "locked", std::process::id()).unwrap();
    assert_eq!(
        locked_pids(&base, "cursor", "locked"),
        vec![std::process::id()]
    );
    let f = remove_profile(&base, "cursor", "locked", true).unwrap_err();
    assert_eq!(f.code(), 30);
    assert!(matches!(f, Failure::ProfileLocked { .. }));
    let dir = base.join("profiles").join("cursor").join("locked");
    assert!(dir.exists());
    assert!(load_store(&base)
        .unwrap()
        .contains_key(&("cursor".to_string(), "locked".to_string())));
    unlock_profile(&base, "cursor", "locked").unwrap();
    assert!(locked_pids(&base, "cursor", "locked").is_empty());
    remove_profile(&base, "cursor", "locked", true).unwrap();
    assert!(!dir.exists());
}

#[cfg(unix)]
#[test]
fn link_share_symlink_and_guard() {
    let base = tmp("link");
    add_profile(&base, "cursor", "linked", None, None).unwrap();
    let made = link_share(&base, "cursor", "linked", &["extensions".to_string()]).unwrap();
    assert!(made[0].symlink_metadata().unwrap().file_type().is_symlink());
    let cookies = link_share(&base, "cursor", "linked", &["cookies".to_string()]).unwrap_err();
    assert_eq!(cookies.code(), 21);
    let traversal = link_share(&base, "cursor", "linked", &["..".to_string()]).unwrap_err();
    assert_eq!(traversal.code(), 12);
}

#[test]
fn launcher_generators() {
    let r = find_recipe("discord").unwrap();
    let icon = PathBuf::from("/tmp/icon.svg");
    let entry = desktop_entry(&r, "alt", &icon, &std::env::current_exe().unwrap()).unwrap();
    assert!(entry.contains("\nTryExec="));
    assert!(desktop_entry(&r, "alt", &icon, std::path::Path::new("separately")).is_err());
    assert!(entry.contains("StartupWMClass=separately-discord-alt"));
    assert!(macos_plist(&r, "alt").contains("com.separately.discord.alt"));
    assert!(windows_launcher(&r, "alt").contains("experimental"));
    assert!(badged_svg("Discord", "#f00").contains("#f00"));
}

#[test]
fn plan_json_is_a_golden_snapshot() {
    common::isolated_host_dirs();
    let base = PathBuf::from("golden");
    let mut recipe = fixture("fixture");
    for os in ["linux", "macos", "windows"] {
        recipe
            .executables
            .insert(os.to_string(), vec!["canary".into()]);
    }
    recipe.args = vec!["--user-data-dir={profile_dir}".into()];
    recipe
        .env
        .insert("SEPARATELY_PROFILE_DIR".into(), "{profile_dir}".into());
    let json = plan_json(&recipe, &base, "work", false, None).unwrap();
    let sep = std::path::MAIN_SEPARATOR.to_string();
    let esc = sep.replace('\\', "\\\\");
    let dir = format!("golden{esc}profiles{esc}fixture{esc}work{esc}data");
    #[cfg(target_os = "macos")]
    let wrapper = ",\"wrapper\":null";
    #[cfg(target_os = "linux")]
    let wrapper = ",\"launcher\":null";
    #[cfg(windows)]
    let wrapper = "";
    let expected = format!(
        "{{\"app\":\"fixture\",\"args\":[\"--user-data-dir={dir}\",\"--class=separately-fixture-work\"],\"binary\":\"canary\",\"data_dir\":\"{dir}\",\"env\":[[\"SEPARATELY_PROFILE_DIR\",\"{dir}\"]],\"isolation_mode\":\"flag-only\",\"oauth_guidance\":\"none\",\"oauth_mode\":\"none\",\"profile\":\"work\"{wrapper}}}\n"
    );
    assert_eq!(json, expected);
    let again = plan_json(&recipe, &base, "work", false, None).unwrap();
    assert_eq!(json, again);
    // A slash-rooted path lacks a drive and is not absolute on Windows.
    // Use a native absolute fixture and check the *complete* JSON again.
    #[cfg(windows)]
    let native_absolute = Path::new(r"C:\Sample Applications\canary.exe");
    #[cfg(not(windows))]
    let native_absolute = Path::new("/opt/Sample Applications/canary");
    let render = |path: &Path| plan_json(&recipe, &base, "work", false, Some(path)).unwrap();
    let expected_with = |path: &Path| {
        expected.replace(
            "\"binary\":\"canary\"",
            &format!(
                "\"binary\":\"{}\"",
                path.to_str().unwrap().replace('\\', "\\\\")
            ),
        )
    };
    assert!(native_absolute.is_absolute());
    assert_eq!(render(native_absolute), expected_with(native_absolute));
    let relative = Path::new("portable canary.exe");
    let anchored = std::env::current_dir().unwrap().join(relative);
    assert_eq!(render(relative), expected_with(&anchored));
    if os_key() == "linux" {
        let sandboxed = plan_json(&recipe, &base, "work", true, None).unwrap();
        assert!(sandboxed.contains("\"isolation_mode\":\"bubblewrap\""));
        assert!(sandboxed.contains("\"args\":[\"--ro-bind\","));
    }
}

#[test]
fn bundled_recipes_conform_to_the_exported_schema() {
    let facts = schema_facts(include_str!("../schemas/recipe-v1.schema.json")).unwrap();
    assert_eq!(
        facts.required,
        vec![
            "schema",
            "id",
            "name",
            "status",
            "oauth_mode",
            "verification"
        ]
    );
    assert_eq!(
        facts.properties,
        vec![
            "args",
            "caveats",
            "detect",
            "env",
            "executables",
            "id",
            "name",
            "oauth_mode",
            "oauth_scheme",
            "reason",
            "schema",
            "sensitive_paths",
            "shareable_paths",
            "status",
            "verification",
            "window_stamp"
        ]
    );
    assert_eq!(facts.status, vec!["untested", "tested", "unsupported"]);
    assert_eq!(facts.oauth_mode, vec!["none", "loopback", "custom-scheme"]);
    assert_eq!(
        facts.verification_required,
        vec!["tier", "verified_os", "last_verified"]
    );
    assert_eq!(
        facts.verification_tier,
        vec!["untested", "ci_canary", "ci_real_app", "physical_verified"]
    );
    assert_eq!(facts.verification_os, vec!["windows", "linux", "macos"]);
    for r in builtin_recipes() {
        let status = match r.status {
            Status::Untested => "untested",
            Status::Tested => "tested",
            Status::Unsupported => "unsupported",
        };
        assert!(facts.status.contains(&status.to_string()));
        let oauth = match r.oauth_mode {
            OauthMode::None => "none",
            OauthMode::Loopback => "loopback",
            OauthMode::CustomScheme => "custom-scheme",
        };
        assert!(facts.oauth_mode.contains(&oauth.to_string()));
    }
}

#[test]
fn badge_colours_and_ico_are_deterministic() {
    assert_eq!(badge_colour("#2563eb"), Some([0x25, 0x63, 0xeb]));
    assert_eq!(badge_colour("red"), Some([0xe1, 0x1d, 0x48]));
    assert_eq!(badge_colour("Blue"), Some([0x25, 0x63, 0xeb]));
    assert_eq!(badge_colour("nope"), None);
    assert_eq!(badge_colour("#12345"), None);

    let blue = [0x25u8, 0x63, 0xeb];
    let ico = badged_ico(blue);
    assert_eq!(badged_ico(blue), ico, "badged_ico must be deterministic");
    assert_ne!(badged_ico([0xff, 0, 0]), ico);

    let count = u16::from_le_bytes([ico[4], ico[5]]);
    assert_eq!(count, 4);
    let sizes: Vec<u32> = (0..4)
        .map(|i| {
            let dim = ico[6 + i * 16];
            if dim == 0 {
                256
            } else {
                dim as u32
            }
        })
        .collect();
    assert_eq!(sizes, vec![16, 32, 48, 256]);

    let e = 6;
    let len = u32::from_le_bytes([ico[e + 8], ico[e + 9], ico[e + 10], ico[e + 11]]) as usize;
    let off = u32::from_le_bytes([ico[e + 12], ico[e + 13], ico[e + 14], ico[e + 15]]) as usize;
    assert!(off + len <= ico.len());
    let dib = &ico[off..off + len];
    assert_eq!(u32::from_le_bytes([dib[0], dib[1], dib[2], dib[3]]), 40);
    let pixel = |x: usize, y: usize| -> [u8; 4] {
        let p = 40 + ((15 - y) * 16 + x) * 4;
        [dib[p + 2], dib[p + 1], dib[p], dib[p + 3]]
    };
    assert_eq!(pixel(12, 12), [0x25, 0x63, 0xeb, 255], "badge disc");
    assert_eq!(pixel(8, 8), [0x22, 0x22, 0x22, 255], "glyph body");
    assert_eq!(pixel(0, 0), [0, 0, 0, 0], "corner is transparent");
}

#[test]
fn proxy_is_stored_and_injected_into_the_plan() {
    let base = tmp("proxy");
    add_profile(
        &base,
        "cursor",
        "proxied",
        None,
        Some("http://127.0.0.1:8080"),
    )
    .unwrap();
    let store = load_store(&base).unwrap();
    let entry = store
        .get(&("cursor".to_string(), "proxied".to_string()))
        .unwrap();
    assert_eq!(entry.proxy.as_deref(), Some("http://127.0.0.1:8080"));
    let mut r = find_recipe("cursor").unwrap();
    r.env
        .insert("HTTP_PROXY".into(), "http://recipe.test:8080".into());
    r.env
        .insert("HTTPS_PROXY".into(), "http://recipe.test:8443".into());
    let spec = plan_spec(&r, &base, "proxied", false, None).unwrap();
    for name in ["HTTP_PROXY", "HTTPS_PROXY"] {
        let matching: Vec<_> = spec
            .env
            .iter()
            .filter(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
            .collect();
        assert_eq!(
            matching,
            ["http://127.0.0.1:8080"],
            "duplicate or wrong {name}"
        );
    }
    #[cfg(not(windows))]
    for name in ["http_proxy", "https_proxy"] {
        assert!(spec
            .env
            .iter()
            .any(|(key, value)| key == name && value == "http://127.0.0.1:8080"));
    }
    #[cfg(windows)]
    assert!(spec
        .env
        .iter()
        .all(|(key, _)| !matches!(key.as_str(), "http_proxy" | "https_proxy")));
    let json = plan_json(&r, &base, "proxied", false, None).unwrap();
    assert!(
        json.contains("[\"HTTP_PROXY\",\"http://127.0.0.1:8080\"]"),
        "{json}"
    );
    let bad_proxy = add_profile(&base, "cursor", "other", None, Some("ftp://x")).unwrap_err();
    assert_eq!(bad_proxy.code(), 12);
    let bad_badge = add_profile(&base, "cursor", "other", Some("nope"), None).unwrap_err();
    assert_eq!(bad_badge.code(), 12);
}

#[test]
fn doctor_is_read_only_and_reports_a_corrupt_store() {
    let base = tmp("doctor");
    std::fs::write(base.join("profiles.json"), "{ not json").unwrap();
    let report = doctor(&base);
    assert!(matches!(report.code, 11 | 13), "code {}", report.code);
    assert!(report
        .lines
        .iter()
        .any(|l| l.starts_with("fail store file:")));
    assert_eq!(
        std::fs::read_to_string(base.join("profiles.json")).unwrap(),
        "{ not json"
    );
    assert!(corrupt_backups(&base).is_empty());
}

#[test]
fn docs_generator_escapes_fields_and_is_deterministic() {
    assert_eq!(
        html_escape("<a href=\"x&y\">'z'</a>"),
        "&lt;a href=&quot;x&amp;y&quot;&gt;&#39;z&#39;&lt;/a&gt;"
    );
    let mut r = fixture("docs-app");
    r.name = "A&B <script>\"'</script>".into();
    r.oauth_mode = OauthMode::CustomScheme;
    r.oauth_scheme = "x\"://<y>&z".into();
    r.shareable_paths = vec!["ext<1>".into(), "a b'c".into()];
    r.caveats = vec!["<img src=x onerror=1>".into()];
    r.detect.insert("linux".into(), vec!["/x".into()]);
    r.executables.insert("linux".into(), vec!["x".into()]);
    r.window_stamp = true;
    let docs = generated_docs(&[r.clone()]);
    let page = docs
        .get("site/separately/apps/docs-app/index.html")
        .unwrap();
    assert!(page.contains("&lt;script&gt;"), "{page}");
    assert!(page.contains("&amp;"), "{page}");
    assert!(page.contains("&quot;"), "{page}");
    assert!(page.contains("&#39;"), "{page}");
    assert!(page.contains("&lt;img src=x onerror=1&gt;"), "{page}");
    assert!(page.contains("&lt;1&gt;"), "{page}");
    assert!(page.contains("window_stamp: true"), "{page}");
    assert!(
        page.contains("<strong>Verification Tier:</strong> <code>untested</code>"),
        "{page}"
    );
    assert!(page.contains("<strong>Verified OS:</strong> —"), "{page}");
    assert!(page.contains("<strong>Last Verified:</strong> —"), "{page}");
    assert!(page.contains("separately add docs-app work"), "{page}");
    assert!(
        page.contains("separately link docs-app work --share &#39;a b&#39;\\&#39;&#39;c&#39;"),
        "{page}"
    );
    let md = docs.get("docs/generated/compatibility.md").unwrap();
    assert!(
        md.contains("Verification Tier | Verified OS | Last Verified"),
        "{md}"
    );
    assert!(md.contains("&lt;script&gt;"), "{md}");
    assert!(md.contains("| A&amp;B"), "{md}");
    assert!(!md.contains("<script>\"'</script>"), "{md}");

    let other = fixture("docs-other");
    let a = generated_docs(&[r.clone(), other.clone()]);
    let b = generated_docs(&[other, r]);
    assert_eq!(a, b, "generated docs are deterministic");
    assert_eq!(
        generated_docs(&builtin_recipes()),
        generated_docs(&builtin_recipes())
    );

    let site = generated_docs(&builtin_recipes());
    let sitemap = site.get("site/separately/sitemap.xml").unwrap();
    for slug in [
        "cursor",
        "vscode",
        "discord",
        "claude-desktop",
        "slack",
        "telegram",
        "microsoft-teams",
    ] {
        assert!(sitemap.contains(&format!("/separately/apps/{slug}/")));
        assert!(site.contains_key(&format!("site/separately/apps/{slug}/index.html")));
    }
    let cursor = site.get("site/separately/apps/cursor/index.html").unwrap();
    assert!(cursor.contains("rel=\"canonical\""), "{cursor}");
    assert!(cursor.contains("https://shivammahajan.com/separately/apps/cursor/"));
    assert!(cursor.contains("separately link cursor work --share extensions"));
    assert!(cursor.contains("separately link cursor work --share keybindings"));
    assert!(cursor.contains("\"@type\":\"SoftwareApplication\""));
    assert!(cursor.contains("Contents/_MASReceipt/receipt"));
    let teams = site
        .get("site/separately/apps/microsoft-teams/index.html")
        .unwrap();
    assert!(teams.contains("Microsoft Teams Multi-Account Support Status | Separately"));
    assert!(!teams.contains("Run Two Microsoft Teams Accounts"));
}

#[test]
fn docs_gen_writes_and_checks_lf_normalized_files() {
    let dir = tmp("docs-gen");
    assert_eq!(docs_gen(&dir, false).unwrap(), 11);
    assert_eq!(docs_gen(&dir, true).unwrap(), 11);
    let page = dir.join("site/separately/apps/cursor/index.html");
    let crlf = std::fs::read_to_string(&page)
        .unwrap()
        .replace('\n', "\r\n");
    std::fs::write(&page, crlf).unwrap();
    assert_eq!(docs_gen(&dir, true).unwrap(), 11);
    std::fs::write(&page, "stale\n").unwrap();
    let err = docs_gen(&dir, true).unwrap_err();
    assert_eq!(err.code(), 12);
    assert!(matches!(err, Failure::InvalidInput { ref field, .. } if field == "docs"));
}
