use separately::*;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

fn home(name: &str) -> PathBuf {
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
        .output()
        .unwrap()
}

fn code(o: &Output) -> i32 {
    o.status.code().unwrap_or(-1)
}

#[test]
fn link_denylist_traversal_and_replace() {
    let h = home("link");
    let src = home("link-src");
    fs::write(src.join("settings.json"), "{\"a\":1}").unwrap();
    fs::write(src.join("Cookies"), "secret").unwrap();
    fs::create_dir_all(src.join("Local Storage")).unwrap();
    fs::write(src.join("Local Storage").join("leveldb"), "x").unwrap();
    assert_eq!(code(&call(&h, &["add", "cursor", "p1"])), 0);

    let ok = call(
        &h,
        &[
            "link", "cursor", "p1", "--share", "settings.json", "--source",
            src.to_str().unwrap(),
        ],
    );
    assert_eq!(code(&ok), 0, "{}", String::from_utf8_lossy(&ok.stderr));

    let cookies = call(
        &h,
        &[
            "link", "cursor", "p1", "--share", "Cookies", "--source",
            src.to_str().unwrap(),
        ],
    );
    assert_eq!(code(&cookies), 21);
    let nested = call(
        &h,
        &[
            "link", "cursor", "p1", "--share", "Local Storage", "--source",
            src.to_str().unwrap(),
        ],
    );
    assert_eq!(code(&nested), 21);
    let allowed = call(
        &h,
        &[
            "link", "cursor", "p1", "--share", "Cookies", "--unsafe-allow-auth",
            "--source", src.to_str().unwrap(),
        ],
    );
    assert_eq!(code(&allowed), 0, "{}", String::from_utf8_lossy(&allowed.stderr));
    let traversal = call(
        &h,
        &[
            "link", "cursor", "p1", "--share", "../settings.json",
            "--unsafe-allow-auth", "--source", src.to_str().unwrap(),
        ],
    );
    assert_eq!(code(&traversal), 21, "traversal is never bypassed");

    let clobber = call(
        &h,
        &[
            "link", "cursor", "p1", "--share", "settings.json", "--source",
            src.to_str().unwrap(),
        ],
    );
    assert_eq!(code(&clobber), 0, "identical relink is idempotent");
    let replaced = call(
        &h,
        &[
            "link", "cursor", "p1", "--share", "settings.json", "--replace",
            "--source", src.to_str().unwrap(),
        ],
    );
    assert_eq!(code(&replaced), 0);
}

#[test]
fn diff_classifies_without_leaking_contents() {
    let h = home("diff");
    let src = home("diff-src");
    let secret = "CANARY-SECRET-0123456789";
    fs::write(src.join("settings.json"), format!("{{\"token\":\"{secret}\"}}")).unwrap();
    assert_eq!(code(&call(&h, &["add", "cursor", "p1"])), 0);
    let link = call(
        &h,
        &[
            "link", "cursor", "p1", "--share", "settings.json", "--source",
            src.to_str().unwrap(),
        ],
    );
    assert_eq!(code(&link), 0, "{}", String::from_utf8_lossy(&link.stderr));

    let d1 = call(&h, &["diff", "cursor", "p1", "--json"]);
    assert_eq!(code(&d1), 0, "{}", String::from_utf8_lossy(&d1.stderr));
    let t1 = String::from_utf8_lossy(&d1.stdout).into_owned();
    assert!(t1.contains("\"class\":\"linked\""), "{t1}");
    assert!(!t1.contains(secret), "contents must not leak");

    fs::write(src.join("settings.json"), format!("{{\"token\":\"{secret}\",\"b\":2}}")).unwrap();
    let d2 = call(&h, &["diff", "cursor", "p1"]);
    assert_eq!(code(&d2), 0);
    let t2 = String::from_utf8_lossy(&d2.stdout).into_owned();
    assert!(t2.contains("settings.json: linked"), "{t2}");
    assert!(!t2.contains(secret));

    let data = h.join("profiles").join("cursor").join("p1").join("data");
    let unlink = call(
        &h,
        &["unlink", "cursor", "p1", "--share", "settings.json", "--copy"],
    );
    assert_eq!(code(&unlink), 0, "{}", String::from_utf8_lossy(&unlink.stderr));
    assert!(fs::symlink_metadata(data.join("settings.json"))
        .unwrap()
        .file_type()
        .is_file());
    assert_eq!(
        fs::read_to_string(src.join("settings.json")).unwrap(),
        format!("{{\"token\":\"{secret}\",\"b\":2}}"),
        "the source file is untouched"
    );
}

#[test]
fn oauth_guardrails_warn_and_acknowledge() {
    let h = home("oauth");
    assert_eq!(code(&call(&h, &["add", "cursor", "p1"])), 0);
    let plan = call(&h, &["plan", "cursor", "p1", "--json"]);
    assert_eq!(code(&plan), 0);
    let text = String::from_utf8_lossy(&plan.stdout).into_owned();
    assert!(text.contains("cursor://"), "{text}");
    assert!(text.contains("\"oauth_guidance\":"), "{text}");

    let canary = env!("CARGO_BIN_EXE_canary-app");
    let run = call(&h, &["run", "cursor", "p1", "--binary-path", canary]);
    assert_eq!(code(&run), 0);
    let warn = String::from_utf8_lossy(&run.stderr).into_owned();
    assert!(warn.contains("warning:"), "{warn}");
    assert!(warn.contains("cursor://"), "{warn}");

    let ack = call(&h, &["ack-oauth", "cursor", "p1"]);
    assert_eq!(code(&ack), 0);
    let run = call(&h, &["run", "cursor", "p1", "--binary-path", canary]);
    assert_eq!(code(&run), 0);
    let quiet = String::from_utf8_lossy(&run.stderr).into_owned();
    assert!(!quiet.contains("warning:"), "{quiet}");
}
