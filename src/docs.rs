//! SEP-042: deterministic recipe-to-docs and static SEO page generator.
//!
//! Reads the validated recipes and emits the compatibility matrix plus the
//! static `site/separately/` pages (no scripts, no trackers) with LF line
//! endings, and can verify the committed output byte for byte with `--check`.

use crate::{
    builtin_recipes, invalid, json_escape, parse_recipe, validate_set, Failure, OauthMode, Recipe,
    Status,
};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

const SITE: &str = "https://shivammahajan.com/separately/";
const REPO: &str = "https://github.com/smresponsibilities/separately";
const CSS: &str = "body{font-family:system-ui,sans-serif;line-height:1.5;margin:0 auto;max-width:54rem;padding:1rem}header{border-bottom:1px solid #8886;margin-bottom:1.5rem;padding-bottom:.75rem}footer{border-top:1px solid #8886;margin-top:2rem;padding-top:.75rem}nav a{margin-right:1rem}code,pre{font-family:ui-monospace,SFMono-Regular,Menlo,monospace}pre{overflow-x:auto;padding:1rem;border:1px solid #8886;border-radius:6px}table{border-collapse:collapse;width:100%}th,td{border:1px solid #8886;padding:.5rem;text-align:left;vertical-align:top}";

/// Escapes text for HTML element content and attribute values.
pub fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(c),
        }
    }
    out
}

fn json_for_script(s: &str) -> String {
    json_escape(s)
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
}

fn status_label(status: &Status) -> &'static str {
    match status {
        Status::Untested => "untested",
        Status::Tested => "tested",
        Status::Unsupported => "unsupported",
    }
}

fn verification_os_text(recipe: &Recipe) -> String {
    let oses: Vec<&str> = ["windows", "linux", "macos"]
        .into_iter()
        .filter(|os| {
            recipe
                .verification
                .verified_os
                .iter()
                .any(|verified| verified.as_str() == *os)
        })
        .map(|os| match os {
            "windows" => "Windows",
            "linux" => "Linux",
            _ => "macOS",
        })
        .collect();
    if oses.is_empty() {
        "—".to_string()
    } else {
        oses.join(", ")
    }
}

fn last_verified_text(recipe: &Recipe) -> &str {
    recipe.verification.last_verified.as_deref().unwrap_or("—")
}

fn oauth_mode_label(recipe: &Recipe) -> &'static str {
    match recipe.oauth_mode {
        OauthMode::None => "none",
        OauthMode::Loopback => "loopback",
        OauthMode::CustomScheme => "custom-scheme",
    }
}

fn oauth_text(recipe: &Recipe) -> String {
    let mode = oauth_mode_label(recipe);
    if recipe.oauth_mode == OauthMode::CustomScheme && !recipe.oauth_scheme.is_empty() {
        format!("{mode} ({})", recipe.oauth_scheme)
    } else {
        mode.to_string()
    }
}

fn os_support(recipe: &Recipe) -> Vec<&'static str> {
    let mut out = vec![];
    for os in ["linux", "macos", "windows"] {
        if recipe.executables.contains_key(os) || recipe.detect.contains_key(os) {
            out.push(match os {
                "linux" => "Linux",
                "macos" => "macOS",
                _ => "Windows",
            });
        }
    }
    out
}

fn os_support_text(recipe: &Recipe) -> String {
    let list = os_support(recipe);
    if list.is_empty() {
        "—".to_string()
    } else {
        list.join(", ")
    }
}

fn isolation_text(recipe: &Recipe) -> &'static str {
    if recipe.status == Status::Unsupported {
        "—"
    } else {
        "flag-only + Windows AppUserModelId; optional bwrap (Linux); .app wrapper (macOS)"
    }
}

fn stamp_text(recipe: &Recipe) -> &'static str {
    if recipe.window_stamp {
        "window_stamp: true"
    } else {
        "optional (--stamp-windows)"
    }
}

fn shareable_text(recipe: &Recipe) -> String {
    if recipe.shareable_paths.is_empty() {
        "—".to_string()
    } else {
        recipe.shareable_paths.join(", ")
    }
}

fn caveats_text(recipe: &Recipe) -> String {
    let mut parts = vec![];
    if recipe.status == Status::Unsupported && !recipe.reason.is_empty() {
        parts.push(format!(
            "Unsupported: {}",
            recipe.reason.trim_end_matches('.')
        ));
    }
    parts.extend(recipe.caveats.iter().cloned());
    if parts.is_empty() {
        "—".to_string()
    } else {
        parts.join("; ")
    }
}

fn md_cell(s: &str) -> String {
    html_escape(s).replace('|', "\\|")
}

fn sorted_recipes(recipes: &[Recipe]) -> Vec<&Recipe> {
    let mut list: Vec<&Recipe> = recipes.iter().collect();
    list.sort_by(|a, b| a.id.cmp(&b.id));
    list
}

fn shell_word(s: &str) -> String {
    let safe = !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-' | '/' | ':'));
    if safe {
        s.to_string()
    } else {
        format!("'{}'", s.replace('\'', "'\\''"))
    }
}

fn commands(recipe: &Recipe) -> Vec<String> {
    let slug = shell_word(&recipe.id);
    let mut cmds = vec![
        format!("separately add {slug} work"),
        format!("separately run {slug} work"),
    ];
    for path in &recipe.shareable_paths {
        cmds.push(format!(
            "separately link {slug} work --share {}",
            shell_word(path)
        ));
    }
    cmds.push(format!("separately diff {slug} work"));
    cmds.push(format!("separately remove {slug} work --purge"));
    cmds
}

fn page(title: &str, description: &str, canonical: &str, jsonld: &str, body: &str) -> String {
    format!(
        "<!DOCTYPE html>\n<html lang=\"en\">\n<head>\n<meta charset=\"utf-8\" />\n<meta name=\"viewport\" content=\"width=device-width, initial-scale=1\" />\n<title>{}</title>\n<meta name=\"description\" content=\"{}\" />\n<link rel=\"canonical\" href=\"{}\" />\n<script type=\"application/ld+json\">{}</script>\n<style>{CSS}</style>\n</head>\n<body>\n<header><nav><a href=\"/separately/\">Separately</a> <a href=\"/separately/apps/\">All apps</a></nav></header>\n<main>\n{body}</main>\n<footer><p>Separately is free and open source — no account, no telemetry. <a href=\"{REPO}\">Source on GitHub</a>.</p></footer>\n</body>\n</html>\n",
        html_escape(title),
        html_escape(description),
        html_escape(canonical),
        jsonld,
    )
}

fn software_jsonld(name: &str, url: &str, description: &str) -> String {
    format!(
        "{{\"@context\":\"https://schema.org\",\"@type\":\"SoftwareApplication\",\"name\":\"{}\",\"applicationCategory\":\"UtilitiesApplication\",\"operatingSystem\":\"Windows, Linux, macOS\",\"description\":\"{}\",\"url\":\"{}\",\"offers\":{{\"@type\":\"Offer\",\"price\":\"0\",\"priceCurrency\":\"USD\"}}}}",
        json_for_script(name),
        json_for_script(description),
        json_for_script(url)
    )
}

fn app_link(recipe: &Recipe) -> String {
    format!(
        "<a href=\"/separately/apps/{}/\">{}</a>",
        html_escape(&recipe.id),
        html_escape(&recipe.name)
    )
}

fn recipe_page(recipe: &Recipe) -> String {
    let name_html = html_escape(&recipe.name);
    let slug_html = html_escape(&recipe.id);
    let canonical = format!("{SITE}apps/{}/", recipe.id);
    let unsupported = recipe.status == Status::Unsupported;
    let title = if unsupported {
        format!("{} Multi-Account Support Status | Separately", recipe.name)
    } else {
        format!(
            "Run Two {} Accounts on Windows, Linux & macOS | Separately",
            recipe.name
        )
    };
    let description = if unsupported {
        format!(
            "{} multi-account support status in Separately: unsupported, with the reason and alternatives.",
            recipe.name
        )
    } else {
        format!(
            "Run two {} accounts side by side with separate logins, data directories and taskbar or dock identities using Separately.",
            recipe.name
        )
    };
    let jsonld = software_jsonld(
        &format!("Separately — {}", recipe.name),
        &canonical,
        &description,
    );
    let mut body = String::new();
    if unsupported {
        body.push_str(&format!(
            "<h1>{} multi-account support status</h1>\n",
            name_html
        ));
        body.push_str(&format!(
            "<p class=\"note\"><strong>Unsupported.</strong> {}</p>\n",
            html_escape(&recipe.reason)
        ));
        body.push_str(&format!(
            "<p>Recipe status: <strong>{}</strong>. <code>separately add</code> refuses this recipe with <code>APP_UNSUPPORTED</code> (exit 20) instead of launching a half-working profile.</p>\n",
            status_label(&recipe.status)
        ));
    } else {
        body.push_str(&format!("<h1>Run two {} accounts</h1>\n", name_html));
        body.push_str(&format!(
            "<p>Separately launches the same copy of {} with a separate data directory, login session and taskbar or dock identity. Recipe status: <strong>{}</strong>.</p>\n",
            name_html,
            status_label(&recipe.status)
        ));
    }
    body.push_str(&format!(
        "<p>Declared OS support: <strong>{}</strong>.</p>\n",
        html_escape(&os_support_text(recipe))
    ));
    body.push_str(&format!(
        "<h2>Verification</h2>\n<ul>\n<li><strong>Verification Tier:</strong> <code>{}</code></li>\n<li><strong>Verified OS:</strong> {}</li>\n<li><strong>Last Verified:</strong> {}</li>\n</ul>\n",
        recipe.verification.tier.as_str(),
        html_escape(&verification_os_text(recipe)),
        html_escape(last_verified_text(recipe)),
    ));
    body.push_str("<h2>Isolation by OS</h2>\n<table>\n<thead><tr><th>OS</th><th>Isolation</th></tr></thead>\n<tbody>\n");
    body.push_str("<tr><td>Windows</td><td>Flag-only plus a per-profile <code>.lnk</code> carrying <code>AppUserModelId</code> <code>Separately.StoreV1.&lt;app&gt;.&lt;profile&gt;.&lt;store-id&gt;</code>, a store-bound relaunch command and the badged icon, with the matching <code>HKCU\\Software\\Classes\\AppUserModelId</code> registration. Pass <code>--stamp-windows</code> (or use a recipe with <code>window_stamp: true</code>) to start the in-process window stamper for app windows whose owning PID is in the profile's Job Object.</td></tr>\n");
    body.push_str("<tr><td>Linux</td><td>Optional bubblewrap sandbox with <code>run --sandbox</code>: <code>--tmpfs</code> masks for <code>/home</code>, <code>/root</code>, <code>/tmp</code> and <code>/run</code>, a filtered <code>xdg-dbus-proxy</code> session bus and a <code>.desktop</code> entry with a unique <code>StartupWMClass</code>. <code>doctor</code> fails closed with exit 11 when <code>bwrap</code> or unprivileged user namespaces are unavailable.</td></tr>\n");
    body.push_str("<tr><td>macOS</td><td>A wrapper <code>.app</code> under <code>~/Applications/Separately</code> (override <code>SEPARATELY_APPS_DIR</code>) with its own <code>CFBundleIdentifier</code> and badged <code>.icns</code>. Mac App Store bundles carrying <code>Contents/_MASReceipt/receipt</code> are refused with <code>APP_UNSUPPORTED</code> (exit 20) because their container ignores an isolated data dir.</td></tr>\n");
    body.push_str("</tbody>\n</table>\n");
    if recipe.window_stamp {
        body.push_str("<p class=\"note\"><strong>Window stamping:</strong> this recipe sets <code>window_stamp: true</code>. On Windows, <code>run</code> starts the in-process window stamper (job object PID matching, <code>PKEY_AppUserModel_ID</code> via <code>SHGetPropertyStoreForWindow</code> and <code>WM_SETICON</code> via <code>SendMessageTimeoutW</code>) for windows of profiles with a verified owned AppUserModelId registration.</p>\n");
    }
    body.push_str("<h2>Sign-in</h2>\n");
    match recipe.oauth_mode {
        OauthMode::None => body.push_str(
            "<p>OAuth mode: <code>none</code>. No browser sign-in flow is involved.</p>\n",
        ),
        OauthMode::Loopback => body.push_str(
            "<p>OAuth mode: <code>loopback</code> — sign-in completes in your default browser on a local port.</p>\n",
        ),
        OauthMode::CustomScheme => {
            let scheme = if recipe.oauth_scheme.is_empty() {
                String::new()
            } else {
                format!(" (<code>{}</code>)", html_escape(&recipe.oauth_scheme))
            };
            body.push_str(&format!(
                "<p>OAuth mode: <code>custom-scheme</code>{scheme}. The first <code>run</code> warns before you sign in if another profile is running for this app; after signing in, run <code>separately ack-oauth {} work</code> to silence the warning.</p>\n",
                slug_html
            ));
        }
    }
    body.push_str("<h2>Shareable config paths</h2>\n");
    if recipe.shareable_paths.is_empty() {
        body.push_str(
            "<p>This recipe declares no shareable paths (<code>shareable_paths: []</code>).</p>\n",
        );
    } else {
        body.push_str("<ul>\n");
        for path in &recipe.shareable_paths {
            body.push_str(&format!("<li><code>{}</code></li>\n", html_escape(path)));
        }
        body.push_str("</ul>\n");
        body.push_str("<p>Use <code>separately link</code> to share these paths between profiles; auth and session paths such as cookies, storage and keychains are refused with exit 21 unless you pass <code>--unsafe-allow-auth</code>.</p>\n");
    }
    body.push_str("<h2>Commands</h2>\n<pre><code>");
    for cmd in commands(recipe) {
        body.push_str(&html_escape(&cmd));
        body.push('\n');
    }
    body.push_str("</code></pre>\n");
    if unsupported {
        body.push_str(
            "<p><code>separately add</code> exits with <code>APP_UNSUPPORTED</code> (exit 20) for this recipe.</p>\n",
        );
    }
    if !recipe.caveats.is_empty() {
        body.push_str("<h2>Caveats</h2>\n<ul>\n");
        for caveat in &recipe.caveats {
            body.push_str(&format!("<li>{}</li>\n", html_escape(caveat)));
        }
        body.push_str("</ul>\n");
    }
    body.push_str(&format!(
        "<p>Source recipe: <code>recipes/{slug_html}.yaml</code>.</p>\n"
    ));
    page(&title, &description, &canonical, &jsonld, &body)
}

fn landing_page(recipes: &[Recipe]) -> String {
    let title = "Separately — Run the Same Desktop App Twice with Separate Logins";
    let description = "Run the same desktop app twice with separate logins, data directories and taskbar or dock identities on Windows, Linux and macOS. Free, open source, no account, no telemetry.";
    let jsonld = software_jsonld("Separately", SITE, description);
    let mut body = String::new();
    body.push_str("<h1>Run the same desktop app twice</h1>\n");
    body.push_str("<p>Separately is a free, open-source, recipe-driven profile launcher for Windows, Linux and macOS. It gives every profile its own data directory, login session and taskbar or dock identity — no account, no telemetry, no binary patching.</p>\n");
    body.push_str(&format!(
        "<p><a href=\"/separately/apps/\">App compatibility and supported recipes</a> · <a href=\"{REPO}/blob/main/docs/generated/compatibility.md\">Compatibility matrix</a> · <a href=\"{REPO}\">Source on GitHub</a></p>\n"
    ));
    body.push_str("<h2>Apps</h2>\n<ul>\n");
    for recipe in sorted_recipes(recipes) {
        body.push_str(&format!(
            "<li>{} — <strong>{}</strong></li>\n",
            app_link(recipe),
            status_label(&recipe.status)
        ));
    }
    body.push_str("</ul>\n");
    body.push_str("<h2>Isolation by OS</h2>\n<p>Windows uses per-profile <code>.lnk</code> shortcuts with an <code>AppUserModelId</code> and an in-process window stamper; Linux can run under bubblewrap with a filtered D-Bus session bus; macOS gets a wrapper <code>.app</code> with its own bundle identifier. Mac App Store bundles carrying <code>Contents/_MASReceipt/receipt</code> are refused because their container ignores an isolated data dir.</p>\n");
    body.push_str("<h2>Probe an unlisted app</h2>\n<p><code>separately probe &lt;path&gt; --verify --try-strategies --write</code> fingerprints a desktop binary or bundle, verifies candidate isolation strategies in a sterile decoy home, and emits a schema-v1 draft recipe for unlisted apps. See <a href=\"https://github.com/smresponsibilities/separately/blob/main/docs/probing-new-apps.md\">docs/probing-new-apps.md</a>.</p>\n");
    page(title, description, SITE, &jsonld, &body)
}

fn apps_index_page(recipes: &[Recipe]) -> String {
    let title = "App Compatibility and Supported Recipes | Separately";
    let description = "Which desktop apps can run twice with separate profiles in Separately: supported recipes, their status, and apps that are explicitly unsupported.";
    let canonical = format!("{SITE}apps/");
    let jsonld = software_jsonld("Separately — Apps", &canonical, description);
    let mut body = String::new();
    body.push_str("<h1>App compatibility</h1>\n");
    body.push_str(&format!(
        "<p>Recipes are validated against schema v1. Status values are honest: <strong>untested</strong> means the recipe is provided but not yet verified against a real install.</p>\n<p><a href=\"{REPO}/blob/main/docs/generated/compatibility.md\">Compatibility matrix</a> · <a href=\"/separately/\">Separately home</a></p>\n"
    ));
    let mut supported = vec![];
    let mut unsupported = vec![];
    for recipe in sorted_recipes(recipes) {
        if recipe.status == Status::Unsupported {
            unsupported.push(recipe);
        } else {
            supported.push(recipe);
        }
    }
    body.push_str("<h2>Supported recipes</h2>\n");
    if supported.is_empty() {
        body.push_str("<p>None currently.</p>\n");
    } else {
        body.push_str("<ul>\n");
        for recipe in supported {
            body.push_str(&format!(
                "<li>{} — <strong>{}</strong></li>\n",
                app_link(recipe),
                status_label(&recipe.status)
            ));
        }
        body.push_str("</ul>\n");
    }
    body.push_str("<h2>Explicitly unsupported</h2>\n");
    if unsupported.is_empty() {
        body.push_str("<p>None currently.</p>\n");
    } else {
        body.push_str("<ul>\n");
        for recipe in unsupported {
            body.push_str(&format!(
                "<li>{} — <strong>unsupported</strong>: {}</li>\n",
                app_link(recipe),
                html_escape(&recipe.reason)
            ));
        }
        body.push_str("</ul>\n");
    }
    page(title, description, &canonical, &jsonld, &body)
}

fn sitemap(recipes: &[Recipe]) -> String {
    let mut out = String::from(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<urlset xmlns=\"http://www.sitemaps.org/schemas/sitemap/0.9\">\n",
    );
    out.push_str(&format!("<url><loc>{SITE}</loc></url>\n"));
    out.push_str(&format!("<url><loc>{SITE}apps/</loc></url>\n"));
    for recipe in sorted_recipes(recipes) {
        out.push_str(&format!(
            "<url><loc>{SITE}apps/{}/</loc></url>\n",
            html_escape(&recipe.id)
        ));
    }
    out.push_str("</urlset>\n");
    out
}

fn compatibility_md(recipes: &[Recipe]) -> String {
    let mut out = String::from("# Compatibility matrix\n\nGenerated by `separately docs-gen` from `recipes/*.yaml`; do not edit by hand.\n\n| App | Slug | Status | Verification Tier | Verified OS | Last Verified | OS support | Isolation mode | Window stamp | OAuth mode / scheme | Shareable paths | Known caveats |\n| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |\n");
    for recipe in sorted_recipes(recipes) {
        out.push_str(&format!(
            "| {} | `{}` | {} | {} | {} | {} | {} | {} | {} | {} | {} | {} |\n",
            md_cell(&recipe.name),
            md_cell(&recipe.id),
            status_label(&recipe.status),
            md_cell(recipe.verification.tier.as_str()),
            md_cell(&verification_os_text(recipe)),
            md_cell(last_verified_text(recipe)),
            md_cell(&os_support_text(recipe)),
            md_cell(isolation_text(recipe)),
            md_cell(stamp_text(recipe)),
            md_cell(&oauth_text(recipe)),
            md_cell(&shareable_text(recipe)),
            md_cell(&caveats_text(recipe)),
        ));
    }
    out
}

fn normalize_lf(s: &str) -> String {
    let mut out = s.replace("\r\n", "\n").replace('\r', "\n");
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

/// Every generated file keyed by its path relative to the project root.
pub fn generated_docs(recipes: &[Recipe]) -> BTreeMap<String, String> {
    let mut files = BTreeMap::new();
    files.insert(
        "docs/generated/compatibility.md".to_string(),
        normalize_lf(&compatibility_md(recipes)),
    );
    files.insert(
        "site/separately/index.html".to_string(),
        normalize_lf(&landing_page(recipes)),
    );
    files.insert(
        "site/separately/apps/index.html".to_string(),
        normalize_lf(&apps_index_page(recipes)),
    );
    for recipe in sorted_recipes(recipes) {
        files.insert(
            format!("site/separately/apps/{}/index.html", recipe.id),
            normalize_lf(&recipe_page(recipe)),
        );
    }
    files.insert(
        "site/separately/sitemap.xml".to_string(),
        normalize_lf(&sitemap(recipes)),
    );
    files
}

fn load_recipes(out: &Path) -> Result<Vec<Recipe>, Failure> {
    for dir in [out.join("recipes"), PathBuf::from("recipes")] {
        if !dir.is_dir() {
            continue;
        }
        let entries = fs::read_dir(&dir)
            .map_err(|e| invalid("recipes", 0, format!("{}: {e}", dir.display())))?;
        let mut paths: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("yaml"))
            .collect();
        paths.sort();
        let mut recipes = vec![];
        for path in paths {
            let text = fs::read_to_string(&path)
                .map_err(|e| invalid("recipes", 0, format!("{}: {e}", path.display())))?;
            recipes.push(parse_recipe(&text)?);
        }
        validate_set(&recipes)?;
        return Ok(recipes);
    }
    Ok(builtin_recipes())
}

/// Writes every generated file under `out`, or with `check` verifies that the
/// files on disk already match byte for byte (after LF normalization).
pub fn docs_gen(out: &Path, check: bool) -> Result<usize, Failure> {
    let recipes = load_recipes(out)?;
    let files = generated_docs(&recipes);
    for (rel, content) in &files {
        let path = out.join(rel);
        if check {
            let existing = fs::read(&path).ok();
            let current = existing
                .as_deref()
                .map(|b| normalize_lf(&String::from_utf8_lossy(b)))
                .unwrap_or_default();
            if existing.is_none() || current.as_bytes() != content.as_bytes() {
                return Err(invalid(
                    "docs",
                    0,
                    format!(
                        "generated docs are stale: {rel} (run `separately docs-gen --out {}`)",
                        out.display()
                    ),
                ));
            }
        } else {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(|e| Failure::PartialSetupRolledBack {
                    step: "docs".into(),
                    source: e.to_string(),
                })?;
            }
            fs::write(&path, content.as_bytes()).map_err(|e| Failure::PartialSetupRolledBack {
                step: "docs".into(),
                source: e.to_string(),
            })?;
        }
    }
    Ok(files.len())
}
