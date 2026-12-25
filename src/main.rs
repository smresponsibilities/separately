use separately::*;
use std::path::{Path, PathBuf};
use std::process::exit;

fn usage() -> ! {
    eprintln!("separately — run the same desktop app twice with separate profiles\n\nUSAGE:\n  separately list\n  separately list-recipes\n  separately add <app> <profile> [--badge <colour>] [--proxy <url>]\n  separately plan <app> <profile> [--json] [--sandbox] [--binary-path <path>]\n  separately run <app> <profile> [--dry-run] [--json] [--sandbox] [--stamp-windows] [--binary-path <path>]\n  separately link <app> <profile> [--share <paths>] [--source <dir>] [--replace] [--unsafe-allow-auth]\n  separately unlink <app> <profile> [--share <paths>] [--copy]\n  separately diff <app> <profile> [--json]\n  separately probe <path> [--json]\n  separately probe <path> --verify [--timeout <secs>] [--keep-workdir] [--try-strategies] [--write [path]] [--id <slug>] [--report <path>] [--progress-json]\n  separately ack-oauth <app> <profile>\n  separately remove <app> <profile> [--purge]\n  separately doctor [--probe-env]\n  separately docs-gen [--out <dir>] [--check]\n  separately tray\n  separately --version");
    exit(2)
}

fn flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

fn value(args: &[String], name: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone())
}

fn write_target(args: &[String]) -> Option<Option<String>> {
    for (i, arg) in args.iter().enumerate() {
        if arg == "--write" {
            return match args.get(i + 1) {
                Some(next) if !next.starts_with("--") => Some(Some(next.clone())),
                _ => Some(None),
            };
        }
        if let Some(rest) = arg.strip_prefix("--write=") {
            return Some(if rest.is_empty() {
                None
            } else {
                Some(rest.to_string())
            });
        }
    }
    None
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

fn share_list(args: &[String]) -> Vec<String> {
    value(args, "--share")
        .unwrap_or_default()
        .split(',')
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string())
        .collect()
}

fn done(r: Result<(), Failure>) {
    if let Err(f) = r {
        fail(f);
    }
}

fn print_plan(
    base: &Path,
    recipe: &Recipe,
    profile: &str,
    args: &[String],
    binary_path: Option<&Path>,
) -> Result<(), Failure> {
    let sandbox = flag(args, "--sandbox");
    if flag(args, "--json") {
        print!(
            "{}",
            plan_json(recipe, base, profile, sandbox, binary_path)?
        );
        return Ok(());
    }
    let spec = plan_spec(recipe, base, profile, sandbox, binary_path)?;
    let program = match binary_path {
        Some(p) => p.display().to_string(),
        None => spec.program.clone(),
    };
    println!("{program} {}", spec.args.join(" "));
    for (k, v) in &spec.env {
        println!("env {k}={v}");
    }
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let base = data_dir();
    match args.first().map(|s| s.as_str()) {
        Some("--version") | Some("-V") => {
            println!("separately {}", env!("CARGO_PKG_VERSION"));
        }
        Some("list") => match recipe_listings() {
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
        },
        Some("list-recipes") => match recipe_listings() {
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
        },
        Some("doctor") => {
            let report = if flag(&args, "--probe-env") {
                probe_env_doctor()
            } else {
                doctor(&base)
            };
            for line in &report.lines {
                println!("{line}");
            }
            exit(report.code);
        }
        Some("add") if args.len() >= 3 => run(add_profile(
            &base,
            &args[1],
            &args[2],
            value(&args, "--badge").as_deref(),
            value(&args, "--proxy").as_deref(),
        )
        .map(|d| format!("created {} (launcher + icon in {})", args[2], d.display()))),
        Some("plan") if args.len() >= 3 => {
            let recipe = match find_recipe(&args[1]) {
                Ok(r) => r,
                Err(f) => fail(f),
            };
            let binary_path = value(&args, "--binary-path").map(PathBuf::from);
            done(print_plan(
                &base,
                &recipe,
                &args[2],
                &args,
                binary_path.as_deref(),
            ));
        }
        Some("remove") if args.len() >= 3 => {
            run(
                remove_profile(&base, &args[1], &args[2], flag(&args, "--purge"))
                    .map(|_| "removed".into()),
            )
        }
        Some("link") if args.len() >= 3 => {
            let names = share_list(&args);
            let source = value(&args, "--source").map(PathBuf::from);
            let opts = LinkOptions {
                names: &names,
                source: source.as_deref(),
                replace: flag(&args, "--replace"),
                unsafe_allow_auth: flag(&args, "--unsafe-allow-auth"),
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
            let names = share_list(&args);
            run(
                unlink_profile(&base, &args[1], &args[2], &names, flag(&args, "--copy"))
                    .map(|done| format!("unlinked {}", done.join(", "))),
            );
        }
        Some("diff") if args.len() >= 3 => {
            run(diff_profile(
                &base,
                &args[1],
                &args[2],
                flag(&args, "--json"),
            ));
        }
        Some("probe") if args.len() >= 2 => {
            let target = Path::new(&args[1]);
            let verify = flag(&args, "--verify");
            let try_strategies = flag(&args, "--try-strategies");
            let write = write_target(&args);
            let progress_json = flag(&args, "--progress-json");
            let report_path = value(&args, "--report").map(PathBuf::from);
            let verify_mode = verify || try_strategies || write.is_some() || report_path.is_some();
            if !verify_mode {
                match probe_path(target) {
                    Ok(fingerprint) => {
                        if flag(&args, "--json") {
                            print!("{}", fingerprint.to_json());
                        } else {
                            print!("{}", fingerprint.to_text());
                        }
                    }
                    Err(f) => fail(f),
                }
            } else {
                let timeout_secs = match value(&args, "--timeout") {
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
                let keep_workdir = flag(&args, "--keep-workdir");
                let fingerprint = match probe_path(target) {
                    Ok(f) => f,
                    Err(f) => fail(f),
                };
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
                if failure.is_none() {
                    match winning.clone() {
                        Some(strategy) => {
                            let id = match value(&args, "--id") {
                                Some(id) => id,
                                None => derive_recipe_id(&fingerprint.resolved_binary),
                            };
                            let last = attempts.last();
                            let stamp = last.map(|attempt| attempt.window_stamp).unwrap_or(false)
                                || strategy.window_stamp;
                            let warnings = last
                                .map(|attempt| attempt.warnings.clone())
                                .unwrap_or_default();
                            match render_recipe_verified(
                                &fingerprint,
                                &strategy,
                                &id,
                                stamp,
                                &warnings,
                            ) {
                                Ok(rendered) => {
                                    let target_path = match &write {
                                        Some(Some(path)) => Some(PathBuf::from(path)),
                                        Some(None) => {
                                            Some(local_recipes_dir().join(format!("{id}.yaml")))
                                        }
                                        None => None,
                                    };
                                    let mut write_ok = true;
                                    match target_path {
                                        Some(path) => {
                                            match write_recipe_atomic(&path, &rendered) {
                                                Ok(()) => println!(
                                                    "wrote draft recipe -> {} (schema v1 valid, tier: untested)",
                                                    path.display()
                                                ),
                                                Err(f) => {
                                                    exit_code = f.code();
                                                    failure = Some(f);
                                                    write_ok = false;
                                                }
                                            }
                                        }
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
                        None => {}
                    }
                }
                if let Some(path) = report_path.as_ref() {
                    let report = render_report(&ReportData {
                        fingerprint: &fingerprint,
                        attempts: &attempts,
                        failure: failure.as_ref(),
                        exit_code,
                        emitted_yaml: yaml.as_deref(),
                        recipe_id: recipe_id.as_deref(),
                    });
                    if let Err(f) = write_report_atomic(path, &report) {
                        if failure.is_none() {
                            exit_code = f.code();
                            failure = Some(f);
                        }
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
            run(ack_oauth(&base, &args[1], &args[2]).map(|_| "oauth acknowledged".into()));
        }
        Some("run") if args.len() >= 3 => {
            let binary_path = value(&args, "--binary-path").map(PathBuf::from);
            if flag(&args, "--dry-run") {
                let recipe = match find_recipe(&args[1]) {
                    Ok(r) => r,
                    Err(f) => fail(f),
                };
                #[cfg(not(target_os = "windows"))]
                if flag(&args, "--stamp-windows") {
                    fail(Failure::EnvUnsupported {
                        missing: "--stamp-windows needs the Windows shell APIs".into(),
                        fix: "run without --stamp-windows on Linux and macOS".into(),
                    });
                }
                done(print_plan(
                    &base,
                    &recipe,
                    &args[2],
                    &args,
                    binary_path.as_deref(),
                ));
            } else {
                let opts = RunOptions {
                    sandbox: flag(&args, "--sandbox"),
                    stamp_windows: flag(&args, "--stamp-windows"),
                    binary_path,
                    ack_oauth: flag(&args, "--ack-oauth"),
                    no_oauth_warn: flag(&args, "--no-oauth-warn"),
                };
                match launch_profile(&base, &args[1], &args[2], &opts, &mut |line| {
                    eprintln!("{line}")
                }) {
                    Ok(code) => exit(code),
                    Err(failure) => fail(failure),
                }
            }
        }
        Some("tray") => run(run_tray(&base).map(|_| "tray closed".into())),
        Some("docs-gen") => {
            let out = value(&args, "--out")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from("."));
            let check = flag(&args, "--check");
            run(docs_gen(&out, check).map(|n| {
                if check {
                    format!("{n} generated docs are up to date")
                } else {
                    format!("generated {n} files under {}", out.display())
                }
            }));
        }
        _ => usage(),
    }
}
