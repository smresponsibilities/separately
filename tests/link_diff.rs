mod common;

use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

fn home(name: &str) -> PathBuf {
    common::isolated_host_dirs();
    let d = std::env::temp_dir().join(format!("separately-sync-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&d);
    fs::create_dir_all(&d).unwrap();
    d
}

fn call(h: &PathBuf, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_separately"))
        .args(args)
        .env("SEPARATELY_HOME", h)
        .env("XDG_DATA_HOME", h)
        .env("SEPARATELY_APPS_DIR", h)
        .output()
        .unwrap()
}

fn code(o: &Output) -> i32 {
    o.status.code().unwrap_or(-1)
}

fn link(h: &PathBuf, profile: &str, share: &str, source: &str, extra: &[&str]) -> Output {
    let mut args = vec!["link", "cursor", profile, "--share", share];
    args.extend_from_slice(extra);
    args.push("--source");
    args.push(source);
    call(h, &args)
}

#[test]
fn link_denylist_traversal_and_replace() {
    let h = home("link");
    let src = home("link-src");
    let source = src.to_str().unwrap();
    fs::write(src.join("settings.json"), "{\"a\":1}").unwrap();
    fs::write(src.join("Cookies"), "secret").unwrap();
    fs::create_dir_all(src.join("Local Storage")).unwrap();
    fs::write(src.join("Local Storage").join("leveldb"), "x").unwrap();
    assert_eq!(code(&call(&h, &["add", "cursor", "link"])), 0);

    let ok = link(&h, "link", "settings.json", source, &[]);
    assert_eq!(code(&ok), 0, "{}", String::from_utf8_lossy(&ok.stderr));
    let cookies = link(&h, "link", "Cookies", source, &[]);
    assert_eq!(code(&cookies), 21);
    let nested = link(&h, "link", "Local Storage", source, &[]);
    assert_eq!(code(&nested), 21);
    let allowed = link(&h, "link", "Cookies", source, &["--unsafe-allow-auth"]);
    assert_eq!(
        code(&allowed),
        0,
        "{}",
        String::from_utf8_lossy(&allowed.stderr)
    );
    let traversal = link(
        &h,
        "link",
        "../settings.json",
        source,
        &["--unsafe-allow-auth"],
    );
    assert_eq!(code(&traversal), 21, "traversal is never bypassed");
    let clobber = link(&h, "link", "settings.json", source, &[]);
    assert_eq!(code(&clobber), 0, "an identical relink is idempotent");
    let replaced = link(&h, "link", "settings.json", source, &["--replace"]);
    assert_eq!(code(&replaced), 0);
}

#[test]
fn diff_classifies_without_leaking_contents() {
    let h = home("diff");
    let src = home("diff-src");
    let marker = "CANARY-PRIVATE-0123456789";
    let settings = src.join("settings.json");
    fs::write(&settings, format!("{{\"note\":\"{marker}\"}}")).unwrap();
    assert_eq!(code(&call(&h, &["add", "cursor", "diff"])), 0);
    let linked = link(&h, "diff", "settings.json", src.to_str().unwrap(), &[]);
    assert_eq!(
        code(&linked),
        0,
        "{}",
        String::from_utf8_lossy(&linked.stderr)
    );

    let d1 = call(&h, &["diff", "cursor", "diff", "--json"]);
    assert_eq!(code(&d1), 0, "{}", String::from_utf8_lossy(&d1.stderr));
    let t1 = String::from_utf8_lossy(&d1.stdout).into_owned();
    assert!(t1.contains("\"class\":\"linked\""), "{t1}");
    assert!(!t1.contains(marker), "contents must not leak");

    fs::write(&settings, format!("{{\"note\":\"{marker}\",\"b\":2}}")).unwrap();
    let d2 = call(&h, &["diff", "cursor", "diff"]);
    assert_eq!(code(&d2), 0);
    let t2 = String::from_utf8_lossy(&d2.stdout).into_owned();
    assert!(t2.contains("settings.json: linked"), "{t2}");
    assert!(!t2.contains(marker));

    let data = h.join("profiles").join("cursor").join("diff").join("data");
    let unlink = call(
        &h,
        &[
            "unlink",
            "cursor",
            "diff",
            "--share",
            "settings.json",
            "--copy",
        ],
    );
    assert_eq!(
        code(&unlink),
        0,
        "{}",
        String::from_utf8_lossy(&unlink.stderr)
    );
    let copied = fs::symlink_metadata(data.join("settings.json")).unwrap();
    assert!(copied.file_type().is_file());
    assert_eq!(
        fs::read_to_string(&settings).unwrap(),
        format!("{{\"note\":\"{marker}\",\"b\":2}}"),
        "the source file is untouched"
    );
}

#[test]
fn drift_inspection_never_calls_directories_or_oversized_files_identical() {
    let h = home("truthful-drift");
    assert_eq!(code(&call(&h, &["add", "cursor", "work"])), 0);
    let target = h.join("profiles/cursor/work/data");
    let source = h.join("shared/cursor");
    fs::create_dir_all(&source).unwrap();
    for dir in [&target, &source] {
        fs::create_dir(dir.join("extensions")).unwrap();
        fs::File::create(dir.join("keybindings"))
            .unwrap()
            .set_len(9 * 1024 * 1024)
            .unwrap();
    }
    fs::write(target.join("extensions/personal"), "custom extension").unwrap();
    fs::write(source.join("extensions/shared"), "another extension").unwrap();

    let text = call(&h, &["diff", "cursor", "work"]);
    assert_eq!(code(&text), 0, "{}", String::from_utf8_lossy(&text.stderr));
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(
        text.contains("extensions: not_compared (directory)"),
        "{text}"
    );
    assert!(
        text.contains("keybindings: not_compared (too_large)"),
        "{text}"
    );
    let result = call(&h, &["diff", "cursor", "work", "--json"]);
    assert_eq!(code(&result), 0);
    let json = String::from_utf8(result.stdout).unwrap();
    assert!(json.contains("\"reason\":\"directory\""), "{json}");
    assert!(json.contains("\"reason\":\"too_large\""), "{json}");
    assert!(!json.contains("\"class\":\"identical\""), "{json}");
    assert!(!json.contains("custom extension"));

    fs::write(target.join("keybindings"), "regular file").unwrap();
    fs::write(source.join("keybindings"), "regular file").unwrap();
    let same = call(&h, &["diff", "cursor", "work"]);
    assert!(String::from_utf8(same.stdout)
        .unwrap()
        .contains("keybindings: identical"));
    fs::write(source.join("keybindings"), "different file bytes").unwrap();
    let changed = call(&h, &["diff", "cursor", "work"]);
    assert!(String::from_utf8(changed.stdout)
        .unwrap()
        .contains("keybindings: diverged"));
}

#[cfg(unix)]
#[test]
fn drift_inspection_does_not_certify_an_unregistered_or_retargeted_link() {
    let h = home("drift-link-identity");
    let source = home("drift-registered-source");
    let other = h.join("unrelated.txt");
    fs::write(&other, b"an unrelated ordinary file").unwrap();
    fs::write(source.join("keybindings"), b"the selected source").unwrap();
    assert_eq!(code(&call(&h, &["add", "cursor", "work"])), 0);
    let target = h.join("profiles/cursor/work/data/keybindings");
    std::os::unix::fs::symlink(&other, &target).unwrap();

    let inspect = || {
        let out = call(&h, &["diff", "cursor", "work", "--json"]);
        assert_eq!(code(&out), 0);
        String::from_utf8(out.stdout).unwrap()
    };
    let unrelated = inspect();
    assert!(
        unrelated.contains("\"reason\":\"unverified_link\""),
        "{unrelated}"
    );
    assert!(!unrelated.contains("\"class\":\"linked\""));
    fs::remove_file(&target).unwrap();
    assert_eq!(
        code(&link(
            &h,
            "work",
            "keybindings",
            source.to_str().unwrap(),
            &[]
        )),
        0
    );
    assert!(inspect().contains("\"class\":\"linked\""));
    fs::remove_file(&target).unwrap();
    std::os::unix::fs::symlink(&other, &target).unwrap();
    let retargeted = inspect();
    assert!(
        retargeted.contains("\"reason\":\"unverified_link\""),
        "{retargeted}"
    );
    assert!(!retargeted.contains("\"class\":\"linked\""));
    assert_eq!(fs::read(other).unwrap(), b"an unrelated ordinary file");
}

#[test]
fn explicit_share_selection_never_falls_back_to_every_link() {
    let h = home("narrow-unlink");
    let src = home("narrow-unlink-source");
    let linked = |name| h.join("profiles/cursor/work/data").join(name);
    let first = "settings.json";
    let second = "extensions.json";
    for (name, text) in [(first, "first source"), (second, "second source")] {
        fs::write(src.join(name), text).unwrap();
    }
    assert_eq!(code(&call(&h, &["add", "cursor", "work"])), 0);
    let source = src.to_str().unwrap();
    let all = format!("{first},{second}");
    assert_eq!(code(&link(&h, "work", &all, source, &[])), 0);
    let selected = call(
        &h,
        &[
            "unlink",
            "cursor",
            "work",
            "--share=settings.json",
            "--copy",
        ],
    );
    assert_eq!(
        code(&selected),
        0,
        "{}",
        String::from_utf8_lossy(&selected.stderr)
    );
    let key = ("cursor".to_owned(), "work".to_owned());
    let store = separately::load_store(&h).unwrap();
    assert!(!store[&key].links.contains_key(first));
    assert!(
        store[&key].links.contains_key(second),
        "an explicit single-name selection must not unlink every registered file"
    );
    assert_eq!(fs::read_to_string(linked(first)).unwrap(), "first source");
    assert_eq!(fs::read_to_string(linked(second)).unwrap(), "second source");

    let catalog = fs::read(h.join("profiles.json")).unwrap();
    let explicit_source = format!("--source={source}");
    for args in [
        vec!["unlink", "cursor", "work", "--share"],
        vec!["unlink", "cursor", "work", "--share=", "--copy"],
        vec!["unlink", "cursor", "work", "--share", ","],
        vec!["unlink", "cursor", "work", "--shrae", second],
        vec![
            "unlink", "cursor", "work", "--share", second, "--share", first,
        ],
        vec!["unlink", "cursor", "work", "--copy=false"],
        vec!["link", "cursor", "work", "--share="],
        vec!["link", "cursor", "work", "--share", second, "--source"],
    ] {
        let result = call(&h, &args);
        assert_eq!(
            code(&result),
            2,
            "{args:?}: {}",
            String::from_utf8_lossy(&result.stderr)
        );
        assert_eq!(fs::read(h.join("profiles.json")).unwrap(), catalog);
        assert_eq!(fs::read_to_string(linked(second)).unwrap(), "second source");
    }
    let relinked = call(
        &h,
        &[
            "link",
            "cursor",
            "work",
            "--share=settings.json",
            &explicit_source,
            "--replace",
        ],
    );
    assert_eq!(
        code(&relinked),
        0,
        "{}",
        String::from_utf8_lossy(&relinked.stderr)
    );
    fs::write(src.join(first), "linked again").unwrap();
    assert_eq!(fs::read_to_string(linked(first)).unwrap(), "linked again");
    // Deliberately omitting --share retains the documented all-links action.
    assert_eq!(code(&call(&h, &["unlink", "cursor", "work"])), 0);
    assert!(separately::load_store(&h).unwrap()[&key].links.is_empty());
    assert_eq!(
        fs::read_to_string(src.join(second)).unwrap(),
        "second source"
    );
}

#[test]
fn oauth_guardrails_warn_and_acknowledge() {
    let h = home("oauth");
    assert_eq!(code(&call(&h, &["add", "cursor", "oauth"])), 0);
    let plan = call(&h, &["plan", "cursor", "oauth", "--json"]);
    assert_eq!(code(&plan), 0);
    let text = String::from_utf8_lossy(&plan.stdout).into_owned();
    assert!(text.contains("cursor://"), "{text}");
    assert!(text.contains("\"oauth_guidance\":"), "{text}");

    let canary_bin = common::canary_app().to_string_lossy().into_owned();
    let canary = canary_bin.as_str();
    let run = call(&h, &["run", "cursor", "oauth", "--binary-path", canary]);
    assert_eq!(code(&run), 0);
    let warn = String::from_utf8_lossy(&run.stderr).into_owned();
    assert!(warn.contains("warning:"), "{warn}");
    assert!(warn.contains("cursor://"), "{warn}");

    let ack = call(&h, &["ack-oauth", "cursor", "oauth"]);
    assert_eq!(code(&ack), 0);
    let run = call(&h, &["run", "cursor", "oauth", "--binary-path", canary]);
    assert_eq!(code(&run), 0);
    let quiet = String::from_utf8_lossy(&run.stderr).into_owned();
    assert!(!quiet.contains("warning:"), "{quiet}");
}

#[test]
fn purge_deletes_the_profile_but_not_the_shared_source() {
    let h = home("purge");
    let src = home("purge-src");
    let shared = src.join("settings.json");
    fs::write(&shared, "{\"keep\":true}").unwrap();
    assert_eq!(code(&call(&h, &["add", "cursor", "purge"])), 0);
    let linked = link(&h, "purge", "settings.json", src.to_str().unwrap(), &[]);
    assert_eq!(
        code(&linked),
        0,
        "{}",
        String::from_utf8_lossy(&linked.stderr)
    );
    let data = h.join("profiles").join("cursor").join("purge");
    assert!(data.is_dir());
    let purge = call(&h, &["remove", "cursor", "purge", "--purge"]);
    assert_eq!(
        code(&purge),
        0,
        "{}",
        String::from_utf8_lossy(&purge.stderr)
    );
    assert!(!data.exists(), "the profile directory is deleted");
    assert_eq!(
        fs::read_to_string(&shared).unwrap(),
        "{\"keep\":true}",
        "the external shared source is untouched"
    );
}

#[test]
fn replace_keeps_first_original_when_any_later_source_is_missing() {
    let h = home("replace-batch");
    let src = home("replace-batch-src");
    assert_eq!(code(&call(&h, &["add", "cursor", "batch"])), 0);
    let data = h.join("profiles/cursor/batch/data");
    let target = data.join("settings.json");
    fs::write(&target, b"profile's original").unwrap();
    fs::write(src.join("settings.json"), b"shared value").unwrap();
    let before = fs::read(h.join("profiles.json")).unwrap();
    let refused = link(
        &h,
        "batch",
        "settings.json,missing.json",
        src.to_str().unwrap(),
        &["--replace"],
    );
    assert_eq!(code(&refused), 12, "{refused:?}");
    assert_eq!(fs::read(&target).unwrap(), b"profile's original");
    assert_eq!(fs::read(h.join("profiles.json")).unwrap(), before);
    assert!(!data.join("missing.json").exists());
    fs::write(src.join("missing.json"), b"now valid").unwrap();
    let valid = link(
        &h,
        "batch",
        "settings.json,missing.json",
        src.to_str().unwrap(),
        &["--replace"],
    );
    assert_eq!(code(&valid), 0, "{valid:?}");
    assert_eq!(fs::read(&target).unwrap(), b"shared value");
    assert_eq!(fs::read(data.join("missing.json")).unwrap(), b"now valid");
    assert_eq!(
        fs::read(src.join("settings.json")).unwrap(),
        b"shared value"
    );
    assert!(!fs::read_dir(&data).unwrap().flatten().any(|v| v
        .file_name()
        .to_string_lossy()
        .starts_with(".separately-link-")));
}

#[test]
fn link_refuses_live_profiles_and_overlapping_targets() {
    let h = home("link-scoped");
    let src = home("link-scoped-src");
    assert_eq!(code(&call(&h, &["add", "cursor", "busy"])), 0);
    let data = h.join("profiles/cursor/busy/data");
    fs::create_dir(src.join("example")).unwrap();
    fs::write(src.join("example/settings.json"), b"shared value").unwrap();
    let hold = separately::ProfileRun::acquire(&h, "cursor", "busy").unwrap();
    let busy = link(
        &h,
        "busy",
        "example/settings.json",
        src.to_str().unwrap(),
        &["--replace"],
    );
    assert_eq!(code(&busy), 30, "{busy:?}");
    drop(hold);
    let both = link(
        &h,
        "busy",
        "example,example/settings.json",
        src.to_str().unwrap(),
        &["--replace"],
    );
    assert_eq!(code(&both), 21, "{both:?}");
    assert!(!data.join("example").exists());
    let valid = link(
        &h,
        "busy",
        "example/settings.json",
        src.to_str().unwrap(),
        &["--replace"],
    );
    assert_eq!(code(&valid), 0, "{valid:?}");
}

#[test]
fn link_replace_never_removes_a_regular_directory_tree() {
    let h = home("replace-dir");
    let src = home("replace-dir-src");
    assert_eq!(code(&call(&h, &["add", "cursor", "keep"])), 0);
    let dir = h.join("profiles/cursor/keep/data/snippets");
    fs::create_dir(&dir).unwrap();
    fs::write(dir.join("owner.txt"), b"user-owned").unwrap();
    fs::create_dir(src.join("snippets")).unwrap();
    let got = link(
        &h,
        "keep",
        "snippets",
        src.to_str().unwrap(),
        &["--replace"],
    );
    assert_eq!(code(&got), 21, "{got:?}");
    assert_eq!(fs::read(dir.join("owner.txt")).unwrap(), b"user-owned");
}

#[cfg(unix)]
#[test]
fn link_preserves_foreign_leaf_and_parent_links_and_screens_resolved_sources() {
    let h = home("link-foreign");
    let src = home("link-foreign-src");
    let outside = home("link-foreign-outside");
    assert_eq!(code(&call(&h, &["add", "cursor", "foreign"])), 0);
    let data = h.join("profiles/cursor/foreign/data");
    fs::write(outside.join("owner.txt"), b"other app").unwrap();
    fs::write(src.join("leaf.txt"), b"shared").unwrap();
    fs::create_dir(src.join("nested")).unwrap();
    fs::write(src.join("nested/owner.txt"), b"shared").unwrap();
    std::os::unix::fs::symlink(outside.join("owner.txt"), data.join("leaf.txt")).unwrap();
    std::os::unix::fs::symlink(&outside, data.join("nested")).unwrap();
    let before = fs::read(h.join("profiles.json")).unwrap();
    for share in ["leaf.txt", "nested/owner.txt"] {
        let got = link(&h, "foreign", share, src.to_str().unwrap(), &["--replace"]);
        assert_eq!(code(&got), 21, "{got:?}");
    }
    assert_eq!(
        fs::read_link(data.join("leaf.txt")).unwrap(),
        outside.join("owner.txt")
    );
    assert_eq!(fs::read_link(data.join("nested")).unwrap(), outside);
    assert_eq!(fs::read(outside.join("owner.txt")).unwrap(), b"other app");
    fs::write(src.join("Cookies"), b"never share without explicit consent").unwrap();
    std::os::unix::fs::symlink(src.join("Cookies"), src.join("cosmetic.json")).unwrap();
    let alias = link(
        &h,
        "foreign",
        "cosmetic.json",
        src.to_str().unwrap(),
        &["--replace"],
    );
    assert_eq!(code(&alias), 21, "{alias:?}");
    assert!(!data.join("cosmetic.json").exists());
    assert_eq!(fs::read(h.join("profiles.json")).unwrap(), before);
}

#[test]
fn link_refuses_local_state_and_conservative_secret_patterns_without_leaking_values() {
    let h = home("secret-link");
    let src = home("secret-link-src");
    assert_eq!(code(&call(&h, &["add", "cursor", "work"])), 0);
    let local_state = src.join("Local State");
    fs::write(&local_state, "{\"os_crypt\":{\"encrypted_key\":\"abc\"}}").unwrap();
    let refused = link(
        &h,
        "work",
        "Local State",
        src.to_str().unwrap(),
        &["--replace"],
    );
    assert_eq!(
        code(&refused),
        21,
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );
    let allowed = link(
        &h,
        "work",
        "Local State",
        src.to_str().unwrap(),
        &["--replace", "--unsafe-allow-auth"],
    );
    assert_eq!(
        code(&allowed),
        0,
        "{}",
        String::from_utf8_lossy(&allowed.stderr)
    );
    let secret = "ghp_deterministic-secret-value-0123456789";
    let names = [
        (
            "settings.json",
            format!("{{\"api_key\":\"{secret}\"}}"),
            "api_key",
        ),
        (
            "config.json",
            format!("{{\"apiKey\":\"{secret}\"}}"),
            "apiKey",
        ),
        (
            "auth.toml",
            format!("password = \"{secret}\"\n"),
            "password",
        ),
        (
            "env.txt",
            format!("GITHUB_TOKEN={secret}\n"),
            "GITHUB_TOKEN",
        ),
        (
            "mcp.json",
            "{\"mcpServers\":{\"x\":{\"command\":\"run\"}}}".to_string(),
            "mcpServers",
        ),
    ];
    for (name, content, rule) in names {
        fs::write(src.join(name), content).unwrap();
        for extra in [&[][..], &["--unsafe-allow-auth"][..]] {
            let got = link(&h, "work", name, src.to_str().unwrap(), extra);
            assert_eq!(
                code(&got),
                21,
                "{name}: {}",
                String::from_utf8_lossy(&got.stderr)
            );
            let error = String::from_utf8_lossy(&got.stderr).into_owned();
            assert!(error.contains("secret_detected"), "{error}");
            assert!(error.contains(&format!("rule: {rule}")), "{error}");
            assert!(error.contains(name), "{error}");
            assert!(!error.contains(secret), "secret leaked: {error}");
            assert!(
                !error.contains("mcpServers\":{"),
                "contents leaked: {error}"
            );
            assert!(!h.join("profiles/cursor/work/data").join(name).exists());
        }
    }
    fs::write(
        src.join("clean.json"),
        "{\"theme\":\"dark\",\"note\":\"plain text\"}",
    )
    .unwrap();
    let clean = link(&h, "work", "clean.json", src.to_str().unwrap(), &[]);
    assert_eq!(
        code(&clean),
        0,
        "{}",
        String::from_utf8_lossy(&clean.stderr)
    );
}

#[test]
fn diff_reruns_the_secret_detector_and_redacts_values() {
    let h = home("secret-diff");
    let src = home("secret-diff-src");
    let settings = src.join("settings.json");
    fs::write(&settings, "{\"theme\":\"dark\"}").unwrap();
    assert_eq!(code(&call(&h, &["add", "cursor", "work"])), 0);
    let linked = link(&h, "work", "settings.json", src.to_str().unwrap(), &[]);
    assert_eq!(
        code(&linked),
        0,
        "{}",
        String::from_utf8_lossy(&linked.stderr)
    );
    let secret = "sk-diff-deterministic-secret-987654321";
    fs::write(&settings, format!("{{\"api_key\":\"{secret}\"}}")).unwrap();
    for args in [
        vec!["diff", "cursor", "work"],
        vec!["diff", "cursor", "work", "--json"],
    ] {
        let out = call(&h, &args);
        assert_eq!(
            code(&out),
            21,
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(stderr.contains("secret_detected"), "{stderr}");
        assert!(stderr.contains("settings.json"), "{stderr}");
        assert!(stderr.contains("rule: api_key"), "{stderr}");
        assert!(!stderr.contains(secret), "secret leaked: {stderr}");
        assert!(!stderr.contains("theme"), "contents leaked: {stderr}");
        assert!(
            out.stdout.is_empty(),
            "no partial diff output on secret match"
        );
    }
}
