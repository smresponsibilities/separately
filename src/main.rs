use separately::*;
use std::path::PathBuf;
use std::process::{exit, Command};

fn usage() -> ! {
    eprintln!("separately — run the same desktop app twice with separate profiles\n\nUSAGE:\n  separately list\n  separately add <app> <profile> [--badge <colour>]\n  separately run <app> <profile> [--dry-run] [--sandbox] [--binary-path <path>]\n  separately link <app> <profile> --share a,b\n  separately remove <app> <profile> [--purge] [--force-unsafe]");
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

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let base = data_dir();
    match args.first().map(|s| s.as_str()) {
        Some("list") => {
            for r in builtin_recipes() {
                println!("{:<16} {:<18} {:?}", r.id, r.name, r.status);
            }
        }
        Some("add") if args.len() >= 3 => run(add_profile(
            &base,
            &args[1],
            &args[2],
            value(&args, "--badge").as_deref(),
        )
        .map(|d| format!("created {} (launcher + icon in {})", args[2], d.display()))),
        Some("remove") if args.len() >= 3 => run(remove_profile(
            &base,
            &args[1],
            &args[2],
            flag(&args, "--purge"),
            flag(&args, "--force-unsafe"),
        )
        .map(|_| "removed".into())),
        Some("link") if args.len() >= 3 => {
            let names: Vec<String> = value(&args, "--share")
                .unwrap_or_default()
                .split(',')
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .collect();
            if names.is_empty() {
                usage();
            }
            run(link_share(&base, &args[1], &args[2], &names).map(|v| {
                format!(
                    "linked {}",
                    v.iter()
                        .map(|p| p.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }));
        }
        Some("run") if args.len() >= 3 => {
            let recipe = match find_recipe(&args[1]) {
                Ok(r) => r,
                Err(f) => fail(f),
            };
            let binary_path = value(&args, "--binary-path").map(PathBuf::from);
            if flag(&args, "--dry-run") {
                match build_command(&recipe, &base, &args[2], flag(&args, "--sandbox")) {
                    Ok(spec) => {
                        let program = match &binary_path {
                            Some(p) => p.display().to_string(),
                            None => spec.program.clone(),
                        };
                        println!("{program} {}", spec.args.join(" "));
                        for (k, v) in &spec.env {
                            println!("env {k}={v}");
                        }
                    }
                    Err(f) => fail(f),
                }
            } else {
                let exe = match resolve_executable(&recipe, binary_path.as_deref()) {
                    Ok(p) => p,
                    Err(f) => fail(f),
                };
                let spec = match build_command(&recipe, &base, &args[2], flag(&args, "--sandbox")) {
                    Ok(s) => s,
                    Err(f) => fail(f),
                };
                let mut cmd = Command::new(&exe);
                cmd.args(&spec.args);
                for (k, v) in &spec.env {
                    cmd.env(k, v);
                }
                match cmd.spawn() {
                    Ok(mut child) => {
                        let _ = lock_profile(&base, &args[1], &args[2], child.id());
                        let code = match child.wait() {
                            Ok(s) => s.code().unwrap_or(1),
                            Err(e) => {
                                let _ = unlock_profile(&base, &args[1], &args[2]);
                                fail(Failure::EnvUnsupported {
                                    missing: format!("lost track of the launched app: {e}"),
                                    fix: "check the process state, then re-run".into(),
                                })
                            }
                        };
                        let _ = unlock_profile(&base, &args[1], &args[2]);
                        exit(code)
                    }
                    Err(e) => fail(Failure::EnvUnsupported {
                        missing: format!("could not launch {}: {e}", exe.display()),
                        fix: "check that the file is executable for this user".into(),
                    }),
                }
            }
        }
        _ => usage(),
    }
}
