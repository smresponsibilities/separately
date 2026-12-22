use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq)]
pub enum Status {
    Untested,
    Tested,
    Unsupported,
}

#[derive(Debug, Clone)]
pub struct Recipe {
    pub schema: u32,
    pub id: String,
    pub name: String,
    pub status: Status,
    pub reason: String,
    pub executables: BTreeMap<String, Vec<String>>,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub shareable: Vec<String>,
    pub caveats: Vec<String>,
}

fn unquote(s: &str) -> String {
    s.trim().trim_matches('"').trim_matches('\'').to_string()
}

fn inline_list(s: &str) -> Vec<String> {
    let t = s.trim().trim_start_matches('[').trim_end_matches(']');
    if t.trim().is_empty() {
        return vec![];
    }
    t.split(',')
        .map(unquote)
        .filter(|x| !x.is_empty())
        .collect()
}

/// Parses the documented recipe YAML subset (schema v1): scalar keys,
/// inline lists, and indented maps/lists under executables/env.
pub fn parse_recipe(text: &str) -> Result<Recipe, String> {
    let mut r = Recipe {
        schema: 0,
        id: String::new(),
        name: String::new(),
        status: Status::Untested,
        reason: String::new(),
        executables: BTreeMap::new(),
        args: vec![],
        env: BTreeMap::new(),
        shareable: vec![],
        caveats: vec![],
    };
    let mut section = "";
    for raw in text.lines() {
        if raw.trim().is_empty() || raw.trim_start().starts_with('#') {
            continue;
        }
        let indented = raw.starts_with(' ') || raw.starts_with('\t');
        let line = raw.trim();
        if !indented {
            let (k, v) = line
                .split_once(':')
                .ok_or_else(|| format!("bad line: {line}"))?;
            section = match k.trim() {
                "executables" => "executables",
                "env" => "env",
                _ => "",
            };
            match k.trim() {
                "schema" => {
                    r.schema = v.trim().parse().map_err(|_| "schema must be a number")?;
                }
                "id" => r.id = unquote(v),
                "name" => r.name = unquote(v),
                "status" => {
                    r.status = match unquote(v).as_str() {
                        "untested" => Status::Untested,
                        "tested" => Status::Tested,
                        "unsupported" => Status::Unsupported,
                        s => return Err(format!("unknown status {s}")),
                    };
                }
                "reason" => r.reason = unquote(v),
                "args" => r.args = inline_list(v),
                "shareable" => r.shareable = inline_list(v),
                "caveats" => r.caveats = inline_list(v),
                "executables" | "env" => {}
                k => return Err(format!("unknown key {k}")),
            }
        } else if section == "executables" {
            let (k, v) = line.split_once(':').ok_or("bad executables line")?;
            r.executables.insert(k.trim().into(), inline_list(v));
        } else if section == "env" {
            let (k, v) = line.split_once(':').ok_or("bad env line")?;
            r.env.insert(k.trim().into(), unquote(v));
        } else {
            return Err(format!("unexpected indented line: {line}"));
        }
    }
    validate(&r)?;
    Ok(r)
}

pub fn validate(r: &Recipe) -> Result<(), String> {
    if r.schema != 1 {
        return Err("schema must be 1".into());
    }
    let slug_ok =
        r.id.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if r.id.is_empty() || !slug_ok {
        return Err("id must be lowercase slug".into());
    }
    if r.name.is_empty() {
        return Err("name required".into());
    }
    if r.status == Status::Unsupported && r.reason.is_empty() {
        return Err("unsupported recipe needs a reason".into());
    }
    if r.status != Status::Unsupported && r.executables.is_empty() {
        return Err("executables required".into());
    }
    Ok(())
}

pub fn builtin_recipes() -> Vec<Recipe> {
    [
        include_str!("../recipes/cursor.yaml"),
        include_str!("../recipes/vs-code.yaml"),
        include_str!("../recipes/discord.yaml"),
        include_str!("../recipes/claude-desktop.yaml"),
        include_str!("../recipes/microsoft-teams.yaml"),
    ]
    .iter()
    .map(|t| parse_recipe(t).expect("builtin recipe"))
    .collect()
}

pub fn find_recipe(id: &str) -> Result<Recipe, String> {
    builtin_recipes()
        .into_iter()
        .find(|r| r.id == id)
        .ok_or_else(|| format!("unknown app '{id}' (try: separately list)"))
}

pub fn data_dir() -> PathBuf {
    if let Ok(d) = std::env::var("SEPARATELY_HOME") {
        return PathBuf::from(d);
    }
    #[cfg(target_os = "windows")]
    {
        if let Ok(d) = std::env::var("APPDATA") {
            return PathBuf::from(d).join("separately");
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(h) = std::env::var("HOME") {
            return PathBuf::from(h).join("Library/Application Support/separately");
        }
    }
    if let Ok(d) = std::env::var("XDG_DATA_HOME") {
        return PathBuf::from(d).join("separately");
    }
    PathBuf::from(std::env::var("HOME").unwrap_or_else(|_| ".".into()))
        .join(".local/share/separately")
}

pub fn profile_dir(base: &Path, app: &str, profile: &str) -> PathBuf {
    base.join("profiles").join(app).join(profile)
}

fn slug(s: &str) -> Result<(), String> {
    let ok = s
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-');
    if s.is_empty() || !ok {
        Err(format!("'{s}' must be a lowercase slug"))
    } else {
        Ok(())
    }
}

pub fn add_profile(
    base: &Path,
    app: &str,
    profile: &str,
    badge: Option<&str>,
) -> Result<PathBuf, String> {
    slug(profile)?;
    let recipe = find_recipe(app)?;
    if recipe.status == Status::Unsupported {
        return Err(format!("{} is unsupported: {}", recipe.name, recipe.reason));
    }
    let dir = profile_dir(base, app, profile);
    fs::create_dir_all(dir.join("data")).map_err(|e| e.to_string())?;
    let meta = format!(
        "{{\"app\":\"{app}\",\"profile\":\"{profile}\",\"badge\":{},\"status\":\"{:?}\"}}\n",
        badge
            .map(|b| format!("\"{b}\""))
            .unwrap_or_else(|| "null".into()),
        recipe.status
    );
    fs::write(dir.join("profile.json"), meta).map_err(|e| e.to_string())?;
    write_launcher(base, &recipe, profile, badge)?;
    Ok(dir)
}

pub fn remove_profile(base: &Path, app: &str, profile: &str, purge: bool) -> Result<(), String> {
    let dir = profile_dir(base, app, profile);
    if !dir.exists() {
        return Err(format!("no profile {app}/{profile}"));
    }
    if purge {
        fs::remove_dir_all(&dir).map_err(|e| e.to_string())?;
    } else {
        fs::remove_file(dir.join("profile.json")).map_err(|e| e.to_string())?;
    }
    Ok(())
}

#[cfg(unix)]
pub fn link_share(
    base: &Path,
    app: &str,
    profile: &str,
    names: &[String],
) -> Result<Vec<PathBuf>, String> {
    let recipe = find_recipe(app)?;
    let dir = profile_dir(base, app, profile).join("data");
    let mut made = vec![];
    for n in names {
        if !recipe.shareable.iter().any(|s| s == n) {
            return Err(format!(
                "'{n}' is not shareable for {app} (shareable: {})",
                recipe.shareable.join(", ")
            ));
        }
        let shared = base.join("shared").join(app).join(n);
        fs::create_dir_all(shared.parent().unwrap()).map_err(|e| e.to_string())?;
        if !shared.exists() {
            fs::create_dir_all(&shared).map_err(|e| e.to_string())?;
        }
        let target = dir.join(n);
        if target.symlink_metadata().is_ok() {
            fs::remove_dir_all(&target)
                .or_else(|_| fs::remove_file(&target))
                .map_err(|e| e.to_string())?;
        }
        std::os::unix::fs::symlink(&shared, &target).map_err(|e| e.to_string())?;
        made.push(target);
    }
    Ok(made)
}

#[cfg(not(unix))]
pub fn link_share(_b: &Path, _a: &str, _p: &str, _n: &[String]) -> Result<Vec<PathBuf>, String> {
    Err("link is implemented on Unix only in v0.0.1".into())
}

pub fn os_key() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "macos"
    } else {
        "linux"
    }
}

#[derive(Debug, PartialEq)]
pub struct CommandSpec {
    pub program: String,
    pub args: Vec<String>,
    pub env: Vec<(String, String)>,
}

pub fn build_command(
    recipe: &Recipe,
    base: &Path,
    profile: &str,
    sandbox: bool,
) -> Result<CommandSpec, String> {
    if recipe.status == Status::Unsupported {
        return Err(format!("{} is unsupported: {}", recipe.name, recipe.reason));
    }
    let dir = profile_dir(base, &recipe.id, profile).join("data");
    let exe = recipe
        .executables
        .get(os_key())
        .and_then(|v| v.first())
        .cloned()
        .ok_or_else(|| {
            format!(
                "no {} executable candidate in recipe {}",
                os_key(),
                recipe.id
            )
        })?;
    let fill = |s: &str| s.replace("{profile_dir}", &dir.to_string_lossy());
    let args: Vec<String> = recipe.args.iter().map(|a| fill(a)).collect();
    let env: Vec<(String, String)> = recipe
        .env
        .iter()
        .map(|(k, v)| (k.clone(), fill(v)))
        .collect();
    if sandbox {
        if os_key() != "linux" {
            return Err("--sandbox (bubblewrap) is Linux-only".into());
        }
        let mut bargs = vec![
            "--ro-bind".into(),
            "/".into(),
            "/".into(),
            "--dev".into(),
            "/dev".into(),
            "--proc".into(),
            "/proc".into(),
            "--bind".into(),
            dir.to_string_lossy().into_owned(),
            dir.to_string_lossy().into_owned(),
            "--".into(),
            exe,
        ];
        bargs.extend(args);
        return Ok(CommandSpec {
            program: "bwrap".into(),
            args: bargs,
            env,
        });
    }
    Ok(CommandSpec {
        program: exe,
        args,
        env,
    })
}

pub fn desktop_entry(recipe: &Recipe, profile: &str, icon: &Path) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName={} ({})\nExec=separately run {} {}\nIcon={}\nStartupWMClass=separately-{}-{}\nCategories=Utility;\n",
        recipe.name,
        profile,
        recipe.id,
        profile,
        icon.display(),
        recipe.id,
        profile
    )
}

pub fn badged_svg(name: &str, badge: &str) -> String {
    let initial = name.chars().next().unwrap_or('S');
    format!("<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"128\" height=\"128\"><rect width=\"128\" height=\"128\" rx=\"24\" fill=\"#222\"/><text x=\"64\" y=\"82\" font-size=\"64\" text-anchor=\"middle\" fill=\"#fff\">{initial}</text><circle cx=\"102\" cy=\"102\" r=\"20\" fill=\"{badge}\"/></svg>\n")
}

pub fn macos_plist(recipe: &Recipe, profile: &str) -> String {
    format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<plist version=\"1.0\"><dict><key>CFBundleName</key><string>{} ({})</string><key>CFBundleIdentifier</key><string>com.separately.{}.{}</string><key>CFBundleExecutable</key><string>launch</string></dict></plist>\n",
        recipe.name, profile, recipe.id, profile)
}

pub fn windows_launcher(recipe: &Recipe, profile: &str) -> String {
    format!("@echo off\r\nrem Separately launcher for {} profile {} (experimental: taskbar AppUserModelID separation not yet verified)\r\nseparately run {} {}\r\n",
        recipe.name, profile, recipe.id, profile)
}

pub fn write_launcher(
    base: &Path,
    recipe: &Recipe,
    profile: &str,
    badge: Option<&str>,
) -> Result<PathBuf, String> {
    let dir = profile_dir(base, &recipe.id, profile);
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    let icon = dir.join("icon.svg");
    fs::write(&icon, badged_svg(&recipe.name, badge.unwrap_or("#e11d48")))
        .map_err(|e| e.to_string())?;
    #[cfg(target_os = "linux")]
    {
        let p = dir.join(format!("separately-{}-{}.desktop", recipe.id, profile));
        fs::write(&p, desktop_entry(recipe, profile, &icon)).map_err(|e| e.to_string())?;
        return Ok(p);
    }
    #[cfg(target_os = "macos")]
    {
        let app = dir.join(format!("{} ({}).app", recipe.name, profile));
        fs::create_dir_all(app.join("Contents/MacOS")).map_err(|e| e.to_string())?;
        fs::write(
            app.join("Contents/Info.plist"),
            macos_plist(recipe, profile),
        )
        .map_err(|e| e.to_string())?;
        fs::write(
            app.join("Contents/MacOS/launch"),
            format!("#!/bin/sh\nexec separately run {} {}\n", recipe.id, profile),
        )
        .map_err(|e| e.to_string())?;
        return Ok(app);
    }
    #[cfg(target_os = "windows")]
    {
        let p = dir.join(format!("{}-{}.bat", recipe.id, profile));
        fs::write(&p, windows_launcher(recipe, profile)).map_err(|e| e.to_string())?;
        return Ok(p);
    }
    #[allow(unreachable_code)]
    Ok(icon)
}
