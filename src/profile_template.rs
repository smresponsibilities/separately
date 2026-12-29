use crate::config_unlink::refuse;
use crate::profile_purge::{same_volume, Directory};
use crate::Failure;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

const PROFILE: &str = "{profile_dir}";

/// Native Telegram-style workdir flag used by generated recipes too, not
/// just the bundled recipe ID. An ambiguous repeated flag is not evidence
/// of a profile-bound command.
pub(crate) fn has_profile_workdir(args: &[String]) -> bool {
    let mut positions = args
        .iter()
        .enumerate()
        .filter(|(_, value)| *value == "-workdir");
    matches!(positions.next(), Some((i, _)) if args.get(i + 1).is_some_and(|value| value == PROFILE))
        && positions.next().is_none()
}

pub(crate) const LIBREOFFICE_PROFILE_ARG: &str = "-env:UserInstallation={profile_dir_uri}";

pub(crate) fn expand_arg(template: &str, profile: &Path) -> Result<String, Failure> {
    if template != LIBREOFFICE_PROFILE_ARG {
        return Ok(expand(template, profile));
    }
    let bad_path = || Failure::EnvUnsupported {
        missing: "LibreOffice needs a UTF-8 profile path on a local drive".into(),
        fix: "select a local profile store and try again; LibreOffice was not started".into(),
    };
    let absolute = std::path::absolute(profile).map_err(|_| bad_path())?;
    let uri = local_file_uri(absolute.to_str().ok_or_else(bad_path)?, cfg!(windows))
        .ok_or_else(bad_path)?;
    Ok(format!("-env:UserInstallation={uri}"))
}

fn local_file_uri(path: &str, windows: bool) -> Option<String> {
    let mut uri = String::from("file://");
    let body = if windows {
        // Rust's canonical Windows paths can use the verbatim disk prefix.
        let disk = path.strip_prefix(r"\\?\").unwrap_or(path);
        let bytes = disk.as_bytes();
        if bytes.len() < 3
            || !bytes[0].is_ascii_alphabetic()
            || bytes[1] != b':'
            || !matches!(bytes[2], b'\\' | b'/')
        {
            return None;
        }
        uri.push('/');
        uri.push_str(&disk[..2]);
        &disk[2..]
    } else if path.starts_with('/') && !path.starts_with("//") {
        path
    } else {
        return None;
    };
    for byte in body.bytes() {
        match byte {
            b'\\' if windows => uri.push('/'),
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                uri.push(byte as char);
            }
            _ => {
                const HEX: &[u8; 16] = b"0123456789ABCDEF";
                uri.push('%');
                uri.push(HEX[(byte >> 4) as usize] as char);
                uri.push(HEX[(byte & 15) as usize] as char);
            }
        }
    }
    Some(uri)
}

/// Use the same expansion in planned commands, actual launches and probes.
/// Normalize only the placeholder and its path tail, never unrelated URLs,
/// fixed recipe arguments or later path-list entries.
pub(crate) fn expand(template: &str, profile: &Path) -> String {
    expand_for(template, &profile.to_string_lossy(), cfg!(windows))
}

fn expand_for(template: &str, profile: &str, windows: bool) -> String {
    if !windows {
        return template.replace(PROFILE, profile);
    }
    let mut fragments = template.split(PROFILE);
    let mut output = String::from(fragments.next().unwrap_or_default());
    for tail in fragments {
        output.extend(profile.chars().map(windows_separator));
        if tail.starts_with(['/', '\\']) {
            // A profile path / path-list tail ends at a non-path separator,
            // such as a Windows PATH separator or a URI/query boundary.
            let end = tail
                .find([';', ',', '?', '#', '|', ':'])
                .unwrap_or(tail.len());
            output.extend(tail[..end].chars().map(windows_separator));
            output.push_str(&tail[end..]);
        } else {
            output.push_str(tail);
        }
    }
    output
}

// Only provision paths the recipe explicitly derives from this profile.
// Literal paths and unrelated environment settings are never created.
pub(crate) fn prepare_private_recipe_dirs(
    base: &Path,
    data: &Path,
    env: &BTreeMap<String, String>,
) -> Result<(), Failure> {
    let mut targets = BTreeSet::new();
    for (name, template) in env {
        let private_dir_var = [
            "TMPDIR",
            "TEMP",
            "TMP",
            "MOZ_APP_DATA",
            "MOZ_LOCAL_APP_DATA",
        ]
        .iter()
        .any(|key| name == key || (cfg!(windows) && name.eq_ignore_ascii_case(key)));
        if !private_dir_var {
            continue;
        }
        let Some(tail) = template.strip_prefix(PROFILE) else {
            continue;
        };
        if !(tail.starts_with('/') || (cfg!(windows) && tail.starts_with('\\'))) {
            continue;
        }
        let expanded = PathBuf::from(expand(template, data));
        let rel = expanded
            .strip_prefix(data)
            .map_err(|_| refuse(&expanded, "recipe directory is outside the profile"))?;
        if tail.contains(PROFILE) || rel.components().any(|c| !matches!(c, Component::Normal(_))) {
            return Err(refuse(
                &expanded,
                "recipe directory must be a normal child of the profile",
            ));
        }
        if !rel.as_os_str().is_empty() {
            targets.insert(rel.to_path_buf());
        }
    }
    prepare_owned_children(base, data, targets)
}

#[cfg(target_os = "linux")]
pub(crate) fn prepare_sandbox_home(base: &Path, data: &Path) -> Result<(), Failure> {
    prepare_owned_children(base, data, BTreeSet::from([PathBuf::from("home")]))
}

fn prepare_owned_children(
    base: &Path,
    data: &Path,
    targets: BTreeSet<PathBuf>,
) -> Result<(), Failure> {
    if targets.is_empty() {
        return Ok(());
    }

    let io_failure = |path: &Path, error: io::Error| Failure::EnvUnsupported {
        missing: format!(
            "cannot prepare private recipe directory {}: {error}",
            path.display()
        ),
        fix: "check the recipe and profile directory permissions, then run again".into(),
    };
    let root = fs::canonicalize(base).map_err(|err| io_failure(base, err))?;
    let root_pin = Directory::read(&root, true)?
        .ok_or_else(|| refuse(&root, "profile store disappeared during launch"))?;
    let relative_data = data
        .strip_prefix(base)
        .map_err(|_| refuse(data, "profile data is outside the store"))?;
    let mut parent = root;
    let mut pins = vec![root_pin];
    for part in relative_data.components() {
        parent.push(part);
        let pin = Directory::read(&parent, true)?
            .ok_or_else(|| refuse(&parent, "profile directory disappeared during launch"))?;
        same_volume(&pin, &pins[0])?;
        pins.push(pin);
    }
    for target in targets {
        let mut path = parent.clone();
        let mut children = Vec::new();
        for part in target.components() {
            pins.iter()
                .chain(&children)
                .try_for_each(Directory::unchanged)?;
            path.push(part);
            let mut dir = Directory::read(&path, true)?;
            if dir.is_none() {
                #[cfg(unix)]
                let created = {
                    use std::os::unix::fs::DirBuilderExt;
                    fs::DirBuilder::new().mode(0o700).create(&path)
                };
                #[cfg(not(unix))]
                let created = fs::create_dir(&path);
                match created {
                    Ok(()) => {}
                    Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
                    Err(err) => return Err(io_failure(&path, err)),
                }
                dir = Directory::read(&path, true)?;
            }
            let pin = dir.ok_or_else(|| refuse(&path, "recipe directory disappeared"))?;
            same_volume(&pin, &pins[0])?;
            children.push(pin);
        }
        pins.iter()
            .chain(&children)
            .try_for_each(Directory::unchanged)?;
    }
    Ok(())
}

fn windows_separator(ch: char) -> char {
    if ch == '/' {
        '\\'
    } else {
        ch
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(target_os = "linux")]
    #[test]
    fn sandbox_home_setup_requires_an_existing_managed_profile_and_is_private() {
        use std::os::unix::fs::PermissionsExt;

        let root = std::env::temp_dir().join(format!(
            "separately-sandbox-home-test-{}",
            std::process::id()
        ));
        fs::create_dir(&root).unwrap();
        let data = root.join("profiles/cursor/work/data");
        assert!(prepare_sandbox_home(&root, &data).is_err());
        assert!(!data.exists(), "setup must not recreate a missing profile");
        fs::create_dir_all(&data).unwrap();

        prepare_sandbox_home(&root, &data).unwrap();
        let home = data.join("home");
        assert_eq!(
            fs::metadata(&home).unwrap().permissions().mode() & 0o777,
            0o700
        );
        fs::write(home.join("settings"), b"retain").unwrap();
        prepare_sandbox_home(&root, &data).unwrap();
        assert_eq!(fs::read(home.join("settings")).unwrap(), b"retain");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn office_file_uri_encodes_profile_paths_without_changing_normal_arguments() {
        assert_eq!(
            local_file_uri(r"\\?\C:\Work profile\café#100%\data", true).as_deref(),
            Some("file:///C:/Work%20profile/caf%C3%A9%23100%25/data"),
        );
        assert_eq!(
            local_file_uri(r"D:/Office/a $share+note", true).as_deref(),
            Some("file:///D:/Office/a%20%24share%2Bnote"),
        );
        assert_eq!(local_file_uri(r"\\server\share\p", true), None);
        assert_eq!(local_file_uri(r"\\?\UNC\server\share\p", true), None);
        assert_eq!(local_file_uri(r"C:current-dir-relative", true), None);
        assert_eq!(local_file_uri(r"\windows-drive-relative", true), None);
        assert_eq!(
            local_file_uri(r"/tmp/café#100%/a\b", false).as_deref(),
            Some("file:///tmp/caf%C3%A9%23100%25/a%5Cb"),
        );
        assert_eq!(local_file_uri("relative/path", false), None);
        assert_eq!(local_file_uri("//authority/path", false), None);
        assert_eq!(
            expand_arg("--proxy=https://host/a/%20", Path::new(".")).unwrap(),
            "--proxy=https://host/a/%20",
        );
    }

    #[cfg(unix)]
    #[test]
    fn gecko_recipe_directories_are_prepared_and_redirected_roots_are_refused() {
        use std::os::unix::fs::symlink;
        use std::time::{SystemTime, UNIX_EPOCH};

        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "separately-gecko-roots-{}-{time}",
            std::process::id()
        ));
        let work = root.join("work");
        let personal = root.join("personal");
        let foreign = root.join("foreign");
        for path in [&work, &personal, &foreign] {
            fs::create_dir_all(path).unwrap();
        }
        fs::write(foreign.join("control"), "keep").unwrap();
        let vars = BTreeMap::from([
            (
                "MOZ_APP_DATA".into(),
                "{profile_dir}/firefox-roaming".into(),
            ),
            (
                "MOZ_LOCAL_APP_DATA".into(),
                "{profile_dir}/firefox-local".into(),
            ),
        ]);
        prepare_private_recipe_dirs(&root, &work, &vars).unwrap();
        assert!(work.join("firefox-roaming").is_dir());
        assert!(work.join("firefox-local").is_dir());
        symlink(&foreign, personal.join("firefox-roaming")).unwrap();
        assert!(matches!(
            prepare_private_recipe_dirs(&root, &personal, &vars),
            Err(Failure::IsolationBreachRisk { .. })
        ));
        assert_eq!(fs::read_to_string(foreign.join("control")).unwrap(), "keep");
        assert_eq!(foreign.read_dir().unwrap().count(), 1);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn windows_arguments_and_nested_environment_paths_are_native() {
        let root = r"C:\Test home/state\数据";
        assert_eq!(
            expand_for(
                "--extensions-dir={profile_dir}/settings/asset cache",
                root,
                true
            ),
            r"--extensions-dir=C:\Test home\state\数据\settings\asset cache"
        );
        assert_eq!(
            expand_for("{profile_dir}\\Local/cache/store", root, true),
            r"C:\Test home\state\数据\Local\cache\store"
        );
        assert_eq!(
            expand_for("{profile_dir}/app/local/cache", "//host/share/state", true),
            r"\\host\share\state\app\local\cache"
        );
    }

    #[test]
    fn literal_urls_and_path_list_delimiters_remain_unchanged() {
        let root = r"D:\separate";
        assert_eq!(
            expand_for(
                "{profile_dir}/one/two;https://host/a/b;{profile_dir}/three/four",
                root,
                true
            ),
            r"D:\separate\one\two;https://host/a/b;D:\separate\three\four"
        );
        assert_eq!(
            expand_for("--proxy=https://host/a/b?next=/x", root, true),
            "--proxy=https://host/a/b?next=/x"
        );
        assert_eq!(
            expand_for("{profile_dir}/one/two?value=/untouched", root, true),
            r"D:\separate\one\two?value=/untouched"
        );
        assert_eq!(
            expand_for(
                "{profile_dir}/one/two=https://host/keep/slashes",
                root,
                true
            ),
            r"D:\separate\one\two=https://host/keep/slashes"
        );
    }

    #[test]
    fn posix_expands_without_rewriting_literal_backslashes() {
        assert_eq!(
            expand_for(
                r"{profile_dir}/one/two;{profile_dir}/foo\bar",
                "/tmp/test home",
                false
            ),
            r"/tmp/test home/one/two;/tmp/test home/foo\bar"
        );
    }
}
