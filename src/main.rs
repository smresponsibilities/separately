use separately::*;
use std::process::{exit, Command};

fn usage() -> ! {
    eprintln!("separately — run the same desktop app twice with separate profiles\n\nUSAGE:\n  separately list\n  separately add <app> <profile> [--badge <colour>]\n  separately run <app> <profile> [--dry-run] [--sandbox]\n  separately link <app> <profile> --share a,b\n  separately remove <app> <profile> [--purge]");
    exit(2)
}

fn flag(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == name)
}

fn value(args: &[String], name: &str) -> Option<String> {
    args.windows(2).find(|w| w[0] == name).map(|w| w[1].clone())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let base = data_dir();
    let run = |r: Result<String, String>| match r {
        Ok(s) => println!("{s}"),
        Err(e) => {
            eprintln!("error: {e}");
            exit(1);
        }
    };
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
        Some("remove") if args.len() >= 3 => {
            run(
                remove_profile(&base, &args[1], &args[2], flag(&args, "--purge"))
                    .map(|_| "removed".into()),
            )
        }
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
                Err(e) => {
                    eprintln!("error: {e}");
                    exit(1);
                }
            };
            match build_command(&recipe, &base, &args[2], flag(&args, "--sandbox")) {
                Err(e) => {
                    eprintln!("error: {e}");
                    exit(1);
                }
                Ok(spec) => {
                    if flag(&args, "--dry-run") {
                        println!("{} {}", spec.program, spec.args.join(" "));
                        for (k, v) in &spec.env {
                            println!("env {k}={v}");
                        }
                    } else {
                        let mut cmd = Command::new(&spec.program);
                        cmd.args(&spec.args);
                        for (k, v) in &spec.env {
                            cmd.env(k, v);
                        }
                        match cmd.spawn() {
                            Ok(mut child) => {
                                exit(child.wait().map(|s| s.code().unwrap_or(0)).unwrap_or(1))
                            }
                            Err(e) => {
                                eprintln!("error: could not launch {}: {e}", spec.program);
                                exit(1);
                            }
                        }
                    }
                }
            }
        }
        _ => usage(),
    }
}
