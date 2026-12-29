use separately::*;
use std::path::{Path, PathBuf};
use std::process::exit;

fn usage(help: bool) -> ! {
    let text = "separately — run the same desktop app twice with separate profiles\n\nUSAGE:\n  separately list\n  separately list-recipes\n  separately add <app> <profile> [--badge <colour>] [--proxy <url>]\n  separately plan <app> <profile> [--json] [--sandbox] [--binary-path <path>]\n  separately run <app> <profile> [--dry-run [--json]] [--sandbox] [--stamp-windows] [--binary-path <path>]\n  separately link <app> <profile> [--share <paths>] [--source <dir>] [--replace] [--unsafe-allow-auth]\n  separately unlink <app> <profile> [--share <paths>] [--copy]\n  separately diff <app> <profile> [--json]\n  separately probe <path> [--json]\n  separately probe <path> --verify [--timeout <secs>] [--keep-workdir] [--try-strategies] [--write [path]] [--id <slug>] [--report <path>] [--progress-json]\n  separately ack-oauth <app> <profile>\n  separately remove <app> <profile> [--purge] [--dry-run]\n  separately wrapper-refresh <app> <profile> (Linux/macOS)\n  separately doctor [--probe-env]\n  separately docs-gen [--out <dir>] [--check]\n  separately tray\n  separately --version";
    if help {
        println!("{text}");
        exit(0)
    } else {
        eprintln!("{text}");
        exit(2)
    }
}

fn only_flags(
    command: &'static str,
    args: &[String],
    allowed: &[&str],
) -> Result<std::collections::BTreeSet<String>, Failure> {
    let invalid = |message: String| Failure::InvalidInput {
        field: format!("{command} options"),
        line: 0,
        message,
    };
    let mut seen = std::collections::BTreeSet::new();
    for arg in args {
        if !arg.starts_with("--") || arg.contains('=') {
            return Err(invalid(format!("unexpected argument {arg:?}")));
        }
        if !allowed.contains(&arg.as_str()) {
            return Err(invalid(format!("unknown option {arg:?}")));
        }
        if !seen.insert(arg.clone()) {
            return Err(invalid(format!("duplicate option {arg:?}")));
        }
    }
    Ok(seen)
}

fn usage_error(f: Failure) -> ! {
    eprintln!("error[USAGE]: {f}");
    eprintln!("hint: run 'separately --help' for usage");
    exit(2)
}

#[derive(Default)]
struct ProbeCliOptions {
    json: bool,
    verify: bool,
    try_strategies: bool,
    progress_json: bool,
    keep_workdir: bool,
    timeout: Option<String>,
    id: Option<String>,
    // Absent: print YAML. Present without a path: use the default recipe file.
    write: Option<Option<String>>,
    report: Option<String>,
}

fn parse_probe_args(args: &[String]) -> Result<ProbeCliOptions, Failure> {
    let invalid = |message: String| Failure::InvalidInput {
        field: "probe options".into(),
        line: 0,
        message,
    };
    let tokens: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut seen = std::collections::BTreeSet::new();
    let mut out = ProbeCliOptions::default();
    let mut index = 0;
    while index < tokens.len() {
        let arg = tokens[index];
        index += 1;
        let (flag, inline) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (arg, None),
        };
        if !flag.starts_with("--") {
            return Err(invalid(format!("unexpected argument {arg:?}")));
        }
        if !seen.insert(flag.to_string()) {
            return Err(invalid(format!("duplicate option {flag:?}")));
        }
        match flag {
            "--json" | "--verify" | "--try-strategies" | "--progress-json" | "--keep-workdir" => {
                if inline.is_some() {
                    return Err(invalid(format!("{flag} does not take a value")));
                }
                match flag {
                    "--json" => out.json = true,
                    "--verify" => out.verify = true,
                    "--try-strategies" => out.try_strategies = true,
                    "--progress-json" => out.progress_json = true,
                    _ => out.keep_workdir = true,
                }
            }
            "--timeout" | "--id" | "--report" => {
                let value = match inline {
                    Some(value) => value,
                    None => {
                        let value = tokens
                            .get(index)
                            .copied()
                            .filter(|value| !value.starts_with("--"))
                            .ok_or_else(|| invalid(format!("{flag} requires a value")))?;
                        index += 1;
                        value
                    }
                };
                if value.trim().is_empty() {
                    return Err(invalid(format!("{flag} requires a non-empty value")));
                }
                match flag {
                    "--timeout" => out.timeout = Some(value.to_owned()),
                    "--id" => out.id = Some(value.to_owned()),
                    _ => out.report = Some(value.to_owned()),
                }
            }
            "--write" => {
                let path = match inline {
                    Some(value) => Some(value.to_owned()),
                    None => tokens
                        .get(index)
                        .copied()
                        .filter(|value| !value.starts_with("--"))
                        .map(|value| {
                            index += 1;
                            value.to_owned()
                        }),
                };
                if path.as_deref().is_some_and(|path| path.trim().is_empty()) {
                    return Err(invalid("--write needs a non-empty output filename".into()));
                }
                out.write = Some(path);
            }
            _ => return Err(invalid(format!("unknown option {flag:?}"))),
        }
    }
    Ok(out)
}

fn parse_docs_gen_args(args: &[String]) -> Result<(PathBuf, bool), Failure> {
    let invalid = |message: String| Failure::InvalidInput {
        field: "docs-gen options".into(),
        line: 0,
        message,
    };
    let mut out = PathBuf::from(".");
    let mut check = false;
    let mut seen = std::collections::BTreeSet::new();
    let tokens: Vec<&str> = args.iter().map(String::as_str).collect();
    let mut index = 0;
    while index < tokens.len() {
        let arg = tokens[index];
        index += 1;
        let (flag, inline) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (arg, None),
        };
        if !flag.starts_with("--") {
            return Err(invalid(format!("unexpected argument {arg:?}")));
        }
        if !seen.insert(flag.to_string()) {
            return Err(invalid(format!("duplicate option {flag:?}")));
        }
        match flag {
            "--check" => {
                if inline.is_some() {
                    return Err(invalid("--check does not take a value".into()));
                }
                check = true;
            }
            "--out" => {
                let value = match inline {
                    Some(value) => value,
                    None => {
                        let value = tokens
                            .get(index)
                            .copied()
                            .filter(|value| !value.starts_with("--"))
                            .ok_or_else(|| invalid("--out requires a directory".into()))?;
                        index += 1;
                        value
                    }
                };
                if value.trim().is_empty() {
                    return Err(invalid("--out requires a non-empty directory".into()));
                }
                out = PathBuf::from(value);
            }
            _ => return Err(invalid(format!("unknown option {flag:?}"))),
        }
    }
    Ok((out, check))
}

fn fail(f: Failure) -> ! {
    eprintln!("error[{}]: {f}", f.class());
    eprintln!("hint: {}", f.remediation());
    exit(f.code())
}

fn run(r: Result<String, Failure>) {
    match r {
        Ok(s) => println!("{s}"),
        Err(f) => fail(f),
    }
}

struct EditOptions<'a> {
    command: &'static str,
    supplied: std::collections::BTreeMap<&'a str, Option<&'a str>>,
}

impl<'a> EditOptions<'a> {
    fn parse(
        command: &'static str,
        args: &'a [String],
        flags: &[&str],
        values: &[&str],
    ) -> Result<Self, Failure> {
        let mut options = Self {
            command,
            supplied: std::collections::BTreeMap::new(),
        };
        let mut cursor = args.iter();
        while let Some(arg) = cursor.next() {
            let (name, inline) = match arg.split_once('=') {
                Some((name, value)) => (name, Some(value)),
                None => (arg.as_str(), None),
            };
            if !name.starts_with("--") {
                return Err(options.invalid("unexpected argument after app and profile".into()));
            }
            if options.has(name) {
                return Err(options.invalid(format!("duplicate option {name:?}")));
            }
            let value = if values.contains(&name) {
                Some(
                    inline
                        .or_else(|| {
                            cursor
                                .next()
                                .map(String::as_str)
                                .filter(|value| !value.starts_with("--"))
                        })
                        .filter(|value| !value.trim().is_empty())
                        .ok_or_else(|| options.invalid(format!("{name} requires a value")))?,
                )
            } else if flags.contains(&name) {
                if inline.is_some() {
                    return Err(options.invalid(format!("{name} does not take a value")));
                }
                None
            } else {
                return Err(options.invalid(format!("unknown option {name:?}")));
            };
            options.supplied.insert(name, value);
        }
        Ok(options)
    }

    fn invalid(&self, message: String) -> Failure {
        Failure::InvalidInput {
            field: format!("{} options", self.command),
            line: 0,
            message,
        }
    }

    fn has(&self, option: &str) -> bool {
        self.supplied.contains_key(option)
    }

    fn get(&self, option: &str) -> Option<&'a str> {
        self.supplied.get(option).copied().flatten()
    }

    fn shares(&self) -> Result<Vec<String>, Failure> {
        let Some(value) = self.get("--share") else {
            // The existing core defaults are intentional only when no
            // selection was supplied at all.
            return Ok(Vec::new());
        };
        value
            .split(',')
            .map(|name| {
                if name.trim().is_empty() {
                    return Err(self.invalid("--share requires non-empty paths".into()));
                }
                Ok(name.to_owned())
            })
            .collect()
    }
}

fn done(r: Result<(), Failure>) {
    if let Err(f) = r {
        fail(f);
    }
}

#[derive(Default)]
struct LaunchCliOptions {
    run: RunOptions,
    dry_run: bool,
    json: bool,
}

fn parse_launch_options(
    args: &[String],
    is_plan: bool,
    app: &str,
    profile: &str,
) -> Result<LaunchCliOptions, Failure> {
    let invalid = |message| Failure::InvalidInput {
        field: "launch options".into(),
        line: 0,
        message,
    };
    let mut seen = std::collections::BTreeSet::new();
    let mut cursor = args.iter();
    let mut options = LaunchCliOptions::default();
    while let Some(arg) = cursor.next() {
        let (name, inline) = match arg.split_once('=') {
            Some((name, value)) => (name, Some(value)),
            None => (arg.as_str(), None),
        };
        if !name.starts_with("--") {
            return Err(invalid("unexpected argument after app and profile".into()));
        }
        if !seen.insert(name) {
            return Err(invalid(format!("duplicate launch option {name:?}")));
        }
        // Existing Linux desktop entries carry the same calculated class
        // the core already adds. Keep them working, but never use this
        // compatibility token to replace the profile's class or forward it.
        if cfg!(target_os = "linux") && !is_plan && name == "--class" {
            let expected = format!("separately-{app}-{profile}");
            if inline == Some(expected.as_str()) {
                continue;
            }
            return Err(invalid("--class must match the selected profile".into()));
        }
        if inline.is_some() && name != "--binary-path" {
            return Err(invalid(format!(
                "launch option {name:?} does not take a value"
            )));
        }
        match name {
            "--binary-path" => {
                let path = inline.or_else(|| {
                    cursor
                        .next()
                        .map(String::as_str)
                        .filter(|next| !next.starts_with("--"))
                });
                options.run.binary_path = Some(PathBuf::from(
                    path.filter(|path| !path.is_empty()).ok_or_else(|| {
                        invalid("--binary-path requires a non-empty executable path".into())
                    })?,
                ));
            }
            "--sandbox" => options.run.sandbox = true,
            "--dry-run" => options.dry_run = true,
            "--json" => options.json = true,
            "--stamp-windows" if !is_plan => options.run.stamp_windows = true,
            "--ack-oauth" if !is_plan => options.run.ack_oauth = true,
            "--no-oauth-warn" if !is_plan => options.run.no_oauth_warn = true,
            _ => return Err(invalid(format!("unknown launch option {name:?}"))),
        }
    }
    if !is_plan && options.json && !options.dry_run {
        return Err(invalid(
            "--json is only available with --dry-run; use plan --json to preview".into(),
        ));
    }
    Ok(options)
}

fn print_plan(
    base: &Path,
    recipe: &Recipe,
    profile: &str,
    options: &LaunchCliOptions,
) -> Result<(), Failure> {
    let sandbox = options.run.sandbox;
    let binary_path = options.run.binary_path.as_deref();
    if options.json {
        print!(
            "{}",
            plan_json(recipe, base, profile, sandbox, binary_path)?
        );
        return Ok(());
    }
    let spec = plan_spec(recipe, base, profile, sandbox, binary_path)?;
    println!("{} {}", spec.program, spec.args.join(" "));
    if let Some(path) = spec.working_dir {
        println!("working directory: {}", path.display());
    }
    for (k, v) in &spec.env {
        println!("env {k}={v}");
    }
    Ok(())
}

#[cfg(windows)]
fn bind_shell_launch(args: &mut Vec<String>) -> Option<PathBuf> {
    if args.first().map(String::as_str) != Some("__shell-launch") {
        return None;
    }
    let invalid_shell = || Failure::InvalidInput {
        field: "launcher".into(),
        line: 0,
        message: "expected a registered Windows profile launcher with absolute roots".into(),
    };
    if !(args.len() == 5 || (args.len() == 7 && args[5..] == ["--dry-run", "--json"])) {
        fail(invalid_shell());
    }
    if args[3..5].iter().any(|slug| {
        slug.is_empty()
            || !slug
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    }) {
        fail(invalid_shell());
    }
    let store = PathBuf::from(&args[1]);
    let recipes = PathBuf::from(&args[2]);
    if !store.is_absolute()
        || !recipes.is_absolute()
        || !std::fs::symlink_metadata(store.join("profiles.json")).is_ok_and(|meta| meta.is_file())
    {
        fail(invalid_shell());
    }
    // Apply only at program entry; never inherit a different desktop store.
    std::env::set_var("SEPARATELY_HOME", &store);
    std::env::set_var("SEPARATELY_RECIPES_DIR", &recipes);
    args.drain(1..3);
    args[0] = "run".to_owned();
    Some(store)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    #[cfg(windows)]
    let (args, base) = {
        let mut args = args;
        let base = bind_shell_launch(&mut args).unwrap_or_else(data_dir);
        (args, base)
    };
    #[cfg(not(windows))]
    let base = data_dir();
    match args.first().map(|s| s.as_str()) {
        Some("--help") | Some("-h") => {
            if args.len() != 1 {
                usage_error(Failure::InvalidInput {
                    field: "help options".into(),
                    line: 0,
                    message: format!("unexpected argument {:?}", args[1]),
                });
            }
            usage(true)
        }
        Some("--version") | Some("-V") => {
            if args.len() != 1 {
                usage_error(Failure::InvalidInput {
                    field: "version options".into(),
                    line: 0,
                    message: format!("unexpected argument {:?}", args[1]),
                });
            }
            println!("separately {}", env!("CARGO_PKG_VERSION"));
        }
        Some("list") => {
            only_flags("list", &args[1..], &[]).unwrap_or_else(|f| usage_error(f));
            match recipe_listings() {
                Ok(listings) => {
                    for listing in listings {
                        println!(
                            "{:<16} {:<18} {:?} source: {}",
                            listing.recipe.id,
                            listing.recipe.name,
                            listing.recipe.status,
                            listing.source
                        );
                        if listing.overrides_bundled {
                            println!(
                                "  note: source: {} overrides bundled recipe '{}'",
                                listing.source, listing.recipe.id
                            );
                        }
                    }
                }
                Err(f) => fail(f),
            }
        }
        Some("list-recipes") => {
            only_flags("list-recipes", &args[1..], &[]).unwrap_or_else(|f| usage_error(f));
            match recipe_listings() {
                Ok(listings) => {
                    for listing in listings {
                        println!(
                            "{:<16} source: {} status: {:?} oauth_mode: {:?} name: {}{}",
                            listing.recipe.id,
                            listing.source,
                            listing.recipe.status,
                            listing.recipe.oauth_mode,
                            listing.recipe.name,
                            if listing.overrides_bundled {
                                " (overrides bundled)"
                            } else {
                                ""
                            }
                        );
                    }
                }
                Err(f) => fail(f),
            }
        }
        Some("doctor") => {
            let flags = only_flags("doctor", &args[1..], &["--probe-env"])
                .unwrap_or_else(|f| usage_error(f));
            let report = if flags.contains("--probe-env") {
                probe_env_doctor()
            } else {
                doctor(&base)
            };
            for line in &report.lines {
                println!("{line}");
            }
            exit(report.code);
        }
        Some("add") if args.len() >= 3 => {
            let options = EditOptions::parse("add", &args[3..], &[], &["--badge", "--proxy"])
                .unwrap_or_else(|f| usage_error(f));
            run(add_profile(
                &base,
                &args[1],
                &args[2],
                options.get("--badge"),
                options.get("--proxy"),
            )
            .map(|d| format!("created {} (launcher + icon in {})", args[2], d.display())));
        }
        Some("plan") if args.len() >= 3 => {
            let options = parse_launch_options(&args[3..], true, &args[1], &args[2])
                .unwrap_or_else(|f| usage_error(f));
            let recipe = find_recipe(&args[1]).unwrap_or_else(|f| fail(f));
            done(print_plan(&base, &recipe, &args[2], &options));
        }
        Some("remove") if args.len() >= 3 => {
            let options = EditOptions::parse("remove", &args[3..], &["--purge", "--dry-run"], &[])
                .unwrap_or_else(|f| usage_error(f));
            let purge = options.has("--purge");
            if options.has("--dry-run") {
                run(remove_preview(&base, &args[1], &args[2], purge).map(|lines| lines.join("\n")));
            } else {
                run(remove_profile(&base, &args[1], &args[2], purge).map(|_| "removed".into()));
            }
        }
        Some("wrapper-refresh") => {
            if args.len() != 3 {
                usage_error(Failure::InvalidInput {
                    field: "wrapper-refresh".into(),
                    line: 0,
                    message: "expected <app> <profile>".into(),
                });
            }
            run(refresh_profile_launcher(&base, &args[1], &args[2])
                .map(|wrapper| format!("refreshed wrapper: {}", wrapper.display())))
        }
        Some("link") if args.len() >= 3 => {
            let options = EditOptions::parse(
                "link",
                &args[3..],
                &["--replace", "--unsafe-allow-auth"],
                &["--share", "--source"],
            )
            .unwrap_or_else(|f| usage_error(f));
            let names = options.shares().unwrap_or_else(|f| usage_error(f));
            let opts = LinkOptions {
                names: &names,
                source: options.get("--source").map(Path::new),
                replace: options.has("--replace"),
                unsafe_allow_auth: options.has("--unsafe-allow-auth"),
            };
            run(
                link_profile(&base, &args[1], &args[2], &opts).map(|(names, hard)| {
                    let mut line = format!("linked {}", names.join(", "));
                    if hard {
                        line.push_str(" (hardlinks: Developer Mode is off)");
                    }
                    line
                }),
            );
        }
        Some("unlink") if args.len() >= 3 => {
            let options = EditOptions::parse("unlink", &args[3..], &["--copy"], &["--share"])
                .unwrap_or_else(|f| usage_error(f));
            let names = options.shares().unwrap_or_else(|f| usage_error(f));
            run(
                unlink_profile(&base, &args[1], &args[2], &names, options.has("--copy"))
                    .map(|done| format!("unlinked {}", done.join(", "))),
            );
        }
        Some("diff") if args.len() >= 3 => {
            let flags =
                only_flags("diff", &args[3..], &["--json"]).unwrap_or_else(|f| usage_error(f));
            run(diff_profile(
                &base,
                &args[1],
                &args[2],
                flags.contains("--json"),
            ));
        }
        Some("probe") if args.len() >= 2 => {
            let target = Path::new(&args[1]);
            let opts = parse_probe_args(&args[2..]).unwrap_or_else(|f| usage_error(f));
            let verify = opts.verify;
            let try_strategies = opts.try_strategies;
            let progress_json = opts.progress_json;
            let keep_workdir = opts.keep_workdir;
            let report_path = opts.report.as_deref().map(Path::new);
            let verify_mode =
                verify || try_strategies || opts.write.is_some() || report_path.is_some();
            if !verify_mode {
                match probe_path(target) {
                    Ok(fingerprint) => {
                        if opts.json {
                            print!("{}", fingerprint.to_json());
                        } else {
                            print!("{}", fingerprint.to_text());
                        }
                    }
                    Err(f) => fail(f),
                }
            } else {
                let timeout_secs = match opts.timeout.as_deref() {
                    Some(v) => match v.parse::<u64>() {
                        Ok(n) if n > 0 => n,
                        _ => fail(Failure::InvalidInput {
                            field: "timeout".into(),
                            line: 0,
                            message: format!(
                                "--timeout must be a positive whole number of seconds, got '{v}'"
                            ),
                        }),
                    },
                    None => DEFAULT_PROBE_TIMEOUT_SECS,
                };
                let fingerprint = match probe_path(target) {
                    Ok(f) => f,
                    Err(f) => fail(f),
                };
                let id = opts
                    .id
                    .clone()
                    .unwrap_or_else(|| derive_recipe_id(&fingerprint.resolved_binary));
                done(validate_recipe_id(&id));
                let recipe_path = match opts.write.clone() {
                    Some(Some(path)) => Some(PathBuf::from(path)),
                    Some(None) => Some(local_recipes_dir().join(format!("{id}.yaml"))),
                    None => None,
                };
                done(check_probe_outputs(recipe_path.as_deref(), report_path));
                let mut stream = ProgressStream::new();
                let mut attempts: Vec<VerifyAttempt> = vec![];
                let mut winning: Option<CandidateStrategy> = None;
                let mut failure: Option<Failure> = None;
                let mut exit_code = 0;
                {
                    let mut progress = |line: &str| {
                        if progress_json {
                            for event in stream.from_progress_line(line) {
                                eprintln!("{event}");
                            }
                        } else {
                            eprintln!("{line}");
                        }
                    };
                    if try_strategies {
                        let result = run_ladder(
                            &fingerprint.resolved_binary,
                            &fingerprint.candidate_strategies,
                            timeout_secs,
                            keep_workdir,
                            &mut progress,
                        );
                        if result.passed() {
                            winning = result.winning_strategy.clone();
                        } else {
                            exit_code = result.exit_code;
                            failure = result.failure.clone().or_else(|| {
                                Some(Failure::ProbeInconclusive {
                                    reason: "all candidate strategies failed".into(),
                                })
                            });
                        }
                        attempts = result.attempts;
                    } else {
                        match fingerprint.candidate_strategies.first().cloned() {
                            Some(strategy) => {
                                let attempt = verify_candidate(
                                    &fingerprint.resolved_binary,
                                    &strategy,
                                    timeout_secs,
                                    keep_workdir,
                                    &mut progress,
                                );
                                if attempt.passed {
                                    progress(&format!(
                                        "[probe] verified candidate 1/1 ({}): PASS (0 leaks, dual PIDs verified, {:.1}s)",
                                        strategy.name,
                                        attempt.duration_ms as f64 / 1000.0
                                    ));
                                    winning = Some(strategy);
                                } else {
                                    exit_code = attempt.exit_code;
                                    let reason = attempt
                                        .failure
                                        .as_ref()
                                        .map(|f| f.to_string())
                                        .unwrap_or_else(|| "probe verification failed".into())
                                        .replace('\n', " ");
                                    progress(&format!(
                                        "candidate 1/1 ({}): FAIL (exit {}: {reason})",
                                        strategy.name, attempt.exit_code
                                    ));
                                    failure = attempt.failure.clone().or_else(|| {
                                        Some(Failure::ProbeInconclusive {
                                            reason: "probe verification failed".into(),
                                        })
                                    });
                                }
                                attempts.push(attempt);
                            }
                            None => {
                                failure = Some(Failure::ProbeInconclusive {
                                    reason: "fingerprint produced no candidate strategies".into(),
                                });
                                exit_code = 24;
                            }
                        }
                    }
                }
                let mut yaml: Option<String> = None;
                let mut recipe_id: Option<String> = None;
                let winning_now = if failure.is_none() {
                    winning.clone()
                } else {
                    None
                };
                if let Some(strategy) = winning_now {
                    let last = attempts.last();
                    let stamp = last.map(|attempt| attempt.window_stamp).unwrap_or(false)
                        || strategy.window_stamp;
                    let warnings = last
                        .map(|attempt| attempt.warnings.clone())
                        .unwrap_or_default();
                    match render_recipe_verified(&fingerprint, &strategy, &id, stamp, &warnings) {
                        Ok(rendered) => {
                            let mut write_ok = true;
                            match recipe_path.as_deref() {
                                Some(path) => match write_recipe_atomic(path, &rendered) {
                                    Ok(()) => println!(
                                        "wrote draft recipe -> {} (schema v1 valid, tier: untested)",
                                        path.display()
                                    ),
                                    Err(f) => {
                                        exit_code = f.code();
                                        failure = Some(f);
                                        write_ok = false;
                                    }
                                },
                                None => print!("{rendered}"),
                            }
                            if write_ok {
                                yaml = Some(rendered);
                                recipe_id = Some(id);
                            }
                        }
                        Err(f) => {
                            exit_code = f.code();
                            failure = Some(f);
                        }
                    }
                }
                if let Some(path) = report_path {
                    let report = render_report(&ReportData {
                        fingerprint: &fingerprint,
                        attempts: &attempts,
                        failure: failure.as_ref(),
                        exit_code,
                        emitted_yaml: yaml.as_deref(),
                        recipe_id: recipe_id.as_deref(),
                    });
                    match write_report_atomic(path, &report) {
                        Ok(()) => {}
                        Err(f) if failure.is_none() => {
                            exit_code = f.code();
                            failure = Some(f);
                        }
                        Err(_) => {}
                    }
                }
                let final_failure = failure;
                let code = match &final_failure {
                    Some(f) => f.code(),
                    None => exit_code,
                };
                if progress_json {
                    let chosen = attempts
                        .iter()
                        .rev()
                        .find(|attempt| attempt.exit_code == code);
                    let failing_phase = chosen.and_then(|attempt| attempt.failing_phase);
                    let leaked = chosen
                        .map(|attempt| attempt.leaked_paths.len())
                        .unwrap_or(0);
                    eprintln!(
                        "{}",
                        stream.probe_complete(
                            if code == 0 { "passed" } else { "failed" },
                            code,
                            failing_phase,
                            leaked
                        )
                    );
                }
                if let Some(f) = final_failure {
                    if progress_json {
                        exit(code);
                    }
                    fail(f);
                } else if exit_code != 0 {
                    exit(exit_code);
                }
            }
        }
        Some("ack-oauth") if args.len() >= 3 => {
            EditOptions::parse("ack-oauth", &args[3..], &[], &[])
                .unwrap_or_else(|f| usage_error(f));
            run(ack_oauth(&base, &args[1], &args[2]).map(|_| "oauth acknowledged".into()));
        }
        Some("run") if args.len() >= 3 => {
            let options = parse_launch_options(&args[3..], false, &args[1], &args[2])
                .unwrap_or_else(|f| usage_error(f));
            if options.dry_run {
                let recipe = find_recipe(&args[1]).unwrap_or_else(|f| fail(f));
                #[cfg(not(target_os = "windows"))]
                if options.run.stamp_windows {
                    fail(Failure::EnvUnsupported {
                        missing: "--stamp-windows needs the Windows shell APIs".into(),
                        fix: "run without --stamp-windows on Linux and macOS".into(),
                    });
                }
                done(print_plan(&base, &recipe, &args[2], &options));
            } else {
                match launch_profile(&base, &args[1], &args[2], &options.run, &mut |line| {
                    eprintln!("{line}")
                }) {
                    Ok(code) => {
                        let mapped = app_exit_code(code);
                        if mapped != code {
                            eprintln!(
                                "note: launched app exited with status {code}; returning {mapped} to keep Separately's failure codes unambiguous"
                            );
                        }
                        exit(mapped);
                    }
                    Err(failure) => fail(failure),
                }
            }
        }
        Some("tray") => {
            only_flags("tray", &args[1..], &[]).unwrap_or_else(|f| usage_error(f));
            run(run_tray(&base).map(|_| "tray closed".into()));
        }
        Some("docs-gen") => {
            let (out, check) = parse_docs_gen_args(&args[1..]).unwrap_or_else(|f| usage_error(f));
            run(docs_gen(&out, check).map(|n| {
                if check {
                    format!("{n} generated docs are up to date")
                } else {
                    format!("generated {n} files under {}", out.display())
                }
            }));
        }
        _ => usage(false),
    }
}
