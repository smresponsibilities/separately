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

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let Some(dir) = arg(&args, "--user-data-dir") else {
        eprintln!("canary-app: --user-data-dir <dir> is required");
        exit(2);
    };
    let dir = PathBuf::from(dir);
    if let Err(e) = fs::create_dir_all(&dir) {
        eprintln!("canary-app: cannot create {}: {e}", dir.display());
        exit(2);
    }
    let lock = dir.join("lock");
    match fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&lock)
    {
        Ok(mut f) => {
            let _ = writeln!(f, "{}", std::process::id());
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            println!("LOCK_COLLISION");
            exit(1);
        }
        Err(e) => {
            eprintln!("canary-app: cannot take {}: {e}", lock.display());
            exit(2);
        }
    }
    let token = arg(&args, "--token")
        .or_else(|| std::env::var("CANARY_TOKEN").ok())
        .unwrap_or_else(|| "default".to_string());
    let _ = fs::write(dir.join("token.txt"), format!("{token}\n"));
    let settings = fs::read_to_string(dir.join("settings.json")).unwrap_or_default();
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
    println!(
        "READY pid={} token={token} settings={}",
        std::process::id(),
        settings.trim()
    );
    let hold: u64 = arg(&args, "--hold-ms")
        .or_else(|| std::env::var("CANARY_HOLD_MS").ok())
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(0);
    if hold > 0 {
        std::thread::sleep(Duration::from_millis(hold));
    }
    let _ = fs::remove_file(&lock);
}
