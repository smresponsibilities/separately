use std::path::Path;

const PROFILE: &str = "{profile_dir}";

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
