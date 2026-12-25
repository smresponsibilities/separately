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
    let secret = "CANARY-SECRET-0123456789";
    let settings = src.join("settings.json");
    fs::write(&settings, format!("{{\"token\":\"{secret}\"}}")).unwrap();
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
    assert!(!t1.contains(secret), "contents must not leak");

    fs::write(&settings, format!("{{\"token\":\"{secret}\",\"b\":2}}")).unwrap();
    let d2 = call(&h, &["diff", "cursor", "diff"]);
    assert_eq!(code(&d2), 0);
    let t2 = String::from_utf8_lossy(&d2.stdout).into_owned();
    assert!(t2.contains("settings.json: linked"), "{t2}");
    assert!(!t2.contains(secret));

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
        format!("{{\"token\":\"{secret}\",\"b\":2}}"),
        "the source file is untouched"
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
