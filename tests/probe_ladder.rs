mod common;

use separately::*;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

struct Workspace {
    root: PathBuf,
}

impl Workspace {
    fn new(name: &str) -> Workspace {
        let root =
            std::env::temp_dir().join(format!("separately-ladder-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        for sub in ["recipes", "home", "apps", "xdg", "appdata", "config"] {
            fs::create_dir_all(root.join(sub)).unwrap();
        }
        Workspace { root }
    }

    fn cmd(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_separately"));
        cmd.env("SEPARATELY_HOME", self.root.join("home"));
        cmd.env("SEPARATELY_APPS_DIR", self.root.join("apps"));
        cmd.env("SEPARATELY_RECIPES_DIR", self.root.join("recipes"));
        cmd.env("XDG_DATA_HOME", self.root.join("xdg"));
        cmd.env("XDG_CONFIG_HOME", self.root.join("config"));
        cmd.env("APPDATA", self.root.join("appdata"));
        cmd.env("LOCALAPPDATA", self.root.join("appdata"));
        if cfg!(target_os = "linux") {
            let display_set = std::env::var("DISPLAY")
                .map(|value| !value.is_empty())
                .unwrap_or(false)
                || std::env::var("WAYLAND_DISPLAY")
                    .map(|value| !value.is_empty())
                    .unwrap_or(false);
            if !display_set {
                cmd.env("DISPLAY", ":99");
            }
        }
        cmd
    }

    fn run(&self, args: &[&str]) -> std::process::Output {
        let mut cmd = self.cmd();
        cmd.args(args);
        cmd.output().unwrap()
    }

    fn recipe_path(&self, id: &str) -> PathBuf {
        self.root.join("recipes").join(format!("{id}.yaml"))
    }
}

fn assert_ok(out: &std::process::Output, label: &str) {
    assert_eq!(
        out.status.code(),
        Some(0),
        "{label}\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn ladder_falls_back_to_tier_two_and_writes_a_local_recipe() {
    let ws = Workspace::new("write");
    let canary = common::canary_app();
    let report = ws.root.join("ladder-report.json");
    let mut probe_cmd = ws.cmd();
    probe_cmd
        .arg("probe")
        .arg(&canary)
        .args([
            "--verify",
            "--try-strategies",
            "--id",
            "canary-app",
            "--write",
            "--report",
        ])
        .arg(&report)
        .env("CANARY_IGNORE_USER_DATA_DIR", "1")
        .env("CANARY_REQUIRE_READY_TEMP", "1");
    let probe = probe_cmd.output().unwrap();
    assert_ok(&probe, "probe ladder");
    let stderr = String::from_utf8_lossy(&probe.stderr);
    assert!(stderr.contains("candidate 1/3"), "{stderr}");
    assert!(stderr.contains("FAIL (exit 22"), "{stderr}");
    assert!(stderr.contains("candidate 2/3"), "{stderr}");
    assert!(stderr.contains("PASS (0 leaks"), "{stderr}");
    assert!(!stderr.contains("candidate 3/3 ("), "{stderr}");
    let stdout = String::from_utf8_lossy(&probe.stdout);
    assert!(stdout.contains("wrote draft recipe ->"), "{stdout}");
    let report_text = fs::read_to_string(&report).unwrap();
    assert!(
        report_text.contains("\"leaked_paths\":[]"),
        "passing ladder report must not aggregate failed-attempt leaks: {report_text}"
    );
    assert!(
        report_text.contains("\"status\":\"passed\""),
        "{report_text}"
    );

    let path = ws.recipe_path("canary-app");
    assert!(path.is_file(), "missing {}", path.display());
    let yaml = fs::read_to_string(&path).unwrap();
    let recipe = parse_recipe(&yaml).expect("emitted local recipe is valid");
    assert_eq!(recipe.id, "canary-app");
    assert_eq!(recipe.status, Status::Untested);
    assert_eq!(recipe.verification.tier, VerificationTier::Untested);
    assert!(recipe.verification.verified_os.is_empty());
    assert!(recipe.verification.last_verified.is_none());
    assert!(recipe.shareable_paths.is_empty());
    assert!(!recipe.args.is_empty());

    let listed = ws.run(&["list-recipes"]);
    assert_ok(&listed, "list-recipes");
    let listed_text = String::from_utf8_lossy(&listed.stdout);
    assert!(listed_text.contains("canary-app"), "{listed_text}");
    assert!(listed_text.contains("source: local"), "{listed_text}");

    let added = ws.run(&["add", "canary-app", "test1"]);
    assert_ok(&added, "add local recipe");
    let launched = ws.run(&["run", "canary-app", "test1"]);
    assert_ok(&launched, "run local recipe");
}

#[test]
fn ladder_escalates_past_exit_24_unknown_flag_to_tier_three() {
    let ws = Workspace::new("unknown-flag");
    let canary = common::canary_app();
    let mut probe_cmd = ws.cmd();
    probe_cmd
        .arg("probe")
        .arg(&canary)
        .args([
            "--verify",
            "--try-strategies",
            "--id",
            "rejected-flag-app",
            "--write",
        ])
        .env("CANARY_REJECT_USER_DATA_DIR", "1");
    let probe = probe_cmd.output().unwrap();
    assert_ok(&probe, "probe ladder with rejected user-data flag");
    let stderr = String::from_utf8_lossy(&probe.stderr);
    assert!(stderr.contains("candidate 1/3"), "{stderr}");
    assert!(stderr.contains("FAIL (exit 24"), "{stderr}");
    assert!(stderr.contains("candidate 2/3"), "{stderr}");
    assert!(stderr.contains("FAIL (exit 24"), "{stderr}");
    assert!(stderr.contains("candidate 3/3"), "{stderr}");
    assert!(stderr.contains("PASS (0 leaks"), "{stderr}");
    let yaml = fs::read_to_string(ws.recipe_path("rejected-flag-app")).unwrap();
    let recipe = parse_recipe(&yaml).expect("tier 3 recipe is valid");
    assert_eq!(recipe.verification.tier, VerificationTier::Untested);
    assert!(recipe.shareable_paths.is_empty());
}

#[test]
fn all_candidates_failing_writes_no_recipe_file() {
    let ws = Workspace::new("fail-closed");
    let canary = common::canary_app();
    let mut probe_cmd = ws.cmd();
    probe_cmd
        .arg("probe")
        .arg(&canary)
        .args([
            "--verify",
            "--try-strategies",
            "--timeout",
            "2",
            "--id",
            "never-written",
            "--write",
        ])
        .env("CANARY_NO_WRITE", "1");
    let probe = probe_cmd.output().unwrap();
    assert_eq!(
        probe.status.code(),
        Some(24),
        "stderr:\n{}",
        String::from_utf8_lossy(&probe.stderr)
    );
    let stderr = String::from_utf8_lossy(&probe.stderr);
    assert!(stderr.contains("candidate 3/3"), "{stderr}");
    assert!(
        !ws.recipe_path("never-written").exists(),
        "recipe file was written despite all candidates failing"
    );
}

#[test]
fn probe_dry_run_prints_valid_yaml_without_writing() {
    let ws = Workspace::new("dryrun");
    let canary = common::canary_app();
    let mut probe_cmd = ws.cmd();
    probe_cmd
        .arg("probe")
        .arg(&canary)
        .args(["--verify", "--id", "dry-run-app"]);
    let output = probe_cmd.output().unwrap();
    assert_ok(&output, "probe dry-run");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let recipe = parse_recipe(&stdout).expect("dry-run stdout is valid recipe yaml");
    assert_eq!(recipe.id, "dry-run-app");
    assert_eq!(recipe.verification.tier, VerificationTier::Untested);
    assert!(recipe.shareable_paths.is_empty());
    assert!(!ws.recipe_path("dry-run-app").exists());
}

#[test]
fn corrupt_local_recipe_fails_closed_with_exit_12() {
    let ws = Workspace::new("corrupt");
    fs::write(
        ws.recipe_path("broken"),
        "schema: 1\nid: broken\nname: Broken\n",
    )
    .unwrap();
    let listed = ws.run(&["list-recipes"]);
    assert_eq!(
        listed.status.code(),
        Some(12),
        "{}",
        String::from_utf8_lossy(&listed.stderr)
    );
    assert!(
        String::from_utf8_lossy(&listed.stderr).contains("error[INVALID_INPUT]"),
        "{}",
        String::from_utf8_lossy(&listed.stderr)
    );
    let added = ws.run(&["add", "cursor", "work"]);
    assert_eq!(added.status.code(), Some(12));
    let doctor = ws.run(&["doctor"]);
    assert_eq!(doctor.status.code(), Some(12));
}
