use separately::*;
use std::path::{Path, PathBuf};
use std::process::exit;

fn usage() -> ! {
    eprintln!("separately — run the same desktop app twice with separate profiles\n\nUSAGE:\n  separately list\n  separately add <app> <profile> [--badge <colour>] [--proxy <url>]\n  separately plan <app> <profile> [--json] [--sandbox] [--binary-path <path>]\n  separately run <app> <profile> [--dry-run] [--json] [--sandbox] [--stamp-windows] [--binary-path <path>]\n  separately link <app> <profile> [--share <paths>] [--source <dir>] [--replace] [--unsafe-allow-auth]\n  separately unlink <app> <profile> [--share <paths>] [--copy]\n  separately diff <app> <profile> [--json]\n  separately probe <path> [--json]\n  separately ack-oauth <app> <profile>\n  separately remove <app> <profile> [--purge]\n  separately doctor\n  separately docs-gen [--out <dir>] [--check]\n  separately tray\n  separately --version");
    exit(2)
}

fn flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

fn value(args: &[String], name: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone())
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
        Some("list") => {
            for r in builtin_recipes() {
                println!("{:<16} {:<18} {:?}", r.id, r.name, r.status);
            }
        }
        Some("doctor") => {
            let report = doctor(&base);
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
        Some("probe") if args.len() >= 2 => match probe_path(Path::new(&args[1])) {
            Ok(fingerprint) => {
                if flag(&args, "--json") {
                    print!("{}", fingerprint.to_json());
                } else {
                    print!("{}", fingerprint.to_text());
                }
            }
            Err(f) => fail(f),
        },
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
