use std::fs;
use std::io::Write;
use std::path::PathBuf;
use std::process::exit;
use std::time::Duration;

fn arg(args: &[String], name: &str) -> Option<String> {
    let prefix = format!("{name}=");
    for (i, a) in args.iter().enumerate() {
        if a == name {
            return args.get(i + 1).cloned();
        }
        if let Some(rest) = a.strip_prefix(&prefix) {
            return Some(rest.to_string());
        }
    }
    None
}

fn env_flag(name: &str) -> bool {
    std::env::var(name)
        .map(|v| !v.is_empty() && v != "0")
        .unwrap_or(false)
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|v| !v.is_empty())
}

fn home_dir() -> PathBuf {
    let primary = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(primary)
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
}

fn default_data_dir() -> PathBuf {
    if cfg!(windows) {
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(home_dir);
        base.join("canary-app")
    } else {
        home_dir().join(".canary-app")
    }
}

fn flag(args: &[String], name: &str, env_name: &str) -> bool {
    args.iter().any(|a| a == name) || env_flag(env_name)
}

fn write_leak(rel: &str) {
    let target = home_dir().join(rel);
    if let Some(parent) = target.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let content = env_nonempty("CANARY_LEAK_CONTENT").unwrap_or_else(|| "leaked\n".to_string());
    let _ = fs::write(&target, content);
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let ignore_user_data_dir = flag(
        &args,
        "--ignore-user-data-dir",
        "CANARY_IGNORE_USER_DATA_DIR",
    );
    let reject_user_data_dir = flag(
        &args,
        "--reject-user-data-dir",
        "CANARY_REJECT_USER_DATA_DIR",
    );
    if reject_user_data_dir
        && args
            .iter()
            .any(|arg| arg == "--user-data-dir" || arg.starts_with("--user-data-dir="))
    {
        eprintln!("canary-app: --user-data-dir is not accepted");
        exit(2);
    }
    let mock_gecko_launcher = env_flag("CANARY_GECKO_LAUNCHER");
    let no_write = flag(&args, "--no-write", "CANARY_NO_WRITE");
    let collapse_second = flag(&args, "--collapse-second", "CANARY_COLLAPSE_SECOND");
    let leak_home = arg(&args, "--leak-home").or_else(|| env_nonempty("CANARY_LEAK_HOME"));
    let dir = if ignore_user_data_dir || reject_user_data_dir {
        default_data_dir()
    } else {
        let data_arg = if mock_gecko_launcher {
            "--profile"
        } else {
            "--user-data-dir"
        };
        match arg(&args, data_arg) {
            Some(d) => PathBuf::from(d),
            None => {
                eprintln!("canary-app: --user-data-dir <dir> is required");
                exit(2);
            }
        }
    };

    if env_flag("CANARY_REQUIRE_READY_TEMP") {
        let marker = std::env::temp_dir().join(format!("canary-startup-{}", std::process::id()));
        if let Err(error) = fs::write(&marker, b"temporary directory ready") {
            eprintln!(
                "canary-app: cannot write startup file {}: {error}",
                marker.display()
            );
            exit(2);
        }
    }

    let mut collapse_lock: Option<PathBuf> = None;
    if collapse_second {
        let path = home_dir().join(".canary-collapse.lock");
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(mut f) => {
                let _ = writeln!(f, "{}", std::process::id());
                collapse_lock = Some(path);
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                println!("COLLAPSED");
                exit(0);
            }
            Err(e) => {
                eprintln!("canary-app: cannot take {}: {e}", path.display());
                exit(2);
            }
        }
    }

    let mut lock: Option<PathBuf> = None;
    if !no_write {
        if let Err(e) = fs::create_dir_all(&dir) {
            eprintln!("canary-app: cannot create {}: {e}", dir.display());
            if let Some(path) = &collapse_lock {
                let _ = fs::remove_file(path);
            }
            exit(2);
        }
        if !ignore_user_data_dir {
            let lock_path = dir.join("lock");
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&lock_path)
            {
                Ok(mut f) => {
                    let _ = writeln!(f, "{}", std::process::id());
                    lock = Some(lock_path);
                }
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    println!("LOCK_COLLISION");
                    if let Some(path) = &collapse_lock {
                        let _ = fs::remove_file(path);
                    }
                    exit(1);
                }
                Err(e) => {
                    eprintln!("canary-app: cannot take {}: {e}", lock_path.display());
                    if let Some(path) = &collapse_lock {
                        let _ = fs::remove_file(path);
                    }
                    exit(2);
                }
            }
        }
    }
    let token = arg(&args, "--token")
        .or_else(|| std::env::var("CANARY_TOKEN").ok())
        .unwrap_or_else(|| "default".to_string());
    let settings = fs::read_to_string(dir.join("settings.json")).unwrap_or_default();
    if !no_write {
        let _ = fs::write(dir.join("token.txt"), format!("{token}\n"));
        let probe = arg(&args, "--probe-read").or_else(|| std::env::var("CANARY_PROBE_READ").ok());
        if let Some(p) = probe {
            let verdict = if std::path::Path::new(&p).exists() {
                "FOUND"
            } else {
                "ENOENT"
            };
            let _ = fs::write(dir.join("probe.txt"), format!("{verdict}\n"));
        }
        if let Ok(p) = std::env::var("CANARY_PROBE_SECRET") {
            let verdict = if std::path::Path::new(&p).exists() {
                "FOUND"
            } else {
                "ENOENT"
            };
            let _ = fs::write(dir.join("secret-probe.txt"), format!("{verdict}\n"));
        }
    }
    if let Some(rel) = &leak_home {
        write_leak(rel);
    }
    #[cfg(unix)]
    if let Some(marker) = env_nonempty("CANARY_READONLY_PROBE_SUBDIR") {
        use std::os::unix::fs::PermissionsExt;
        let private = dir.join("cleanup-refusal");
        fs::create_dir_all(&private).unwrap();
        fs::write(private.join("owned-marker"), marker).unwrap();
        fs::set_permissions(private, fs::Permissions::from_mode(0o500)).unwrap();
    }
    println!(
        "READY pid={} token={token} settings={}",
        std::process::id(),
        settings.trim()
    );
    let hold: u64 = arg(&args, "--hold-ms")
        .or_else(|| std::env::var("CANARY_HOLD_MS").ok())
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or_else(|| {
            if env_flag("SEPARATELY_PROBE") {
                60_000
            } else {
                0
            }
        });
    // Model a launcher that exits zero on handoff, not a browser process
    // that crashed. Only the explicit wait switch keeps the parent alive.
    if hold > 0 && (!mock_gecko_launcher || args.iter().any(|arg| arg == "--wait-for-browser")) {
        std::thread::sleep(Duration::from_millis(hold));
    }
    if let Some(path) = &lock {
        let _ = fs::remove_file(path);
    }
    if let Some(path) = &collapse_lock {
        let _ = fs::remove_file(path);
    }
    if let Some(code) = env_nonempty("CANARY_EXIT_CODE").and_then(|v| v.trim().parse::<i32>().ok())
    {
        exit(code);
    }
}
