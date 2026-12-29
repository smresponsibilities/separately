/// The canonical store contributes to the AppID, but the digest isn't proof
/// of ownership: callers must also compare the complete stored owner record.
pub(super) fn app_id(store: &str, app: &str, profile: &str) -> String {
    let digest = store
        .bytes()
        .chain([0])
        .chain(app.bytes())
        .chain([0])
        .chain(profile.bytes())
        .fold(0xcbf29ce484222325_u64, |hash, byte| {
            (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
        });
    let app: String = app.chars().take(32).collect();
    let profile: String = profile.chars().take(32).collect();
    format!("Separately.StoreV1.{app}.{profile}.{digest:016x}")
}

/// Quote one argument for the Windows native argv parser, not for cmd.exe.
pub(super) fn quote(argument: &str) -> String {
    let mut escaped = String::from("\"");
    let mut backslashes = 0;
    for c in argument.chars() {
        if c == '\\' {
            backslashes += 1;
        } else {
            escaped.extend(std::iter::repeat_n(
                '\\',
                backslashes * if c == '"' { 2 } else { 1 },
            ));
            if c == '"' {
                escaped.push('\\');
            }
            escaped.push(c);
            backslashes = 0;
        }
    }
    escaped.extend(std::iter::repeat_n('\\', 2 * backslashes));
    escaped.push('"');
    escaped
}

pub(super) fn arguments(store: &str, recipes: &str, app: &str, profile: &str) -> String {
    format!(
        "__shell-launch {} {} {} {}",
        quote(store),
        quote(recipes),
        quote(app),
        quote(profile)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stable_appid_disambiguates_stores_and_keeps_the_shell_length_limit() {
        let name = "a".repeat(120);
        let a = app_id(r"C:\Isolated Store A", &name, &name);
        assert_eq!(a, app_id(r"C:\Isolated Store A", &name, &name));
        assert_ne!(a, app_id(r"C:\Isolated Store B", &name, &name));
        assert_ne!(a, app_id(r"C:\Isolated Store A", &name, "other"));
        assert!(a.len() <= 128 && !a.contains(' '));
        assert!(a.starts_with("Separately.StoreV1."));
    }

    #[test]
    fn native_argv_keeps_spaces_unicode_percent_and_terminal_backslashes_literal() {
        assert_eq!(quote(""), "\"\"");
        assert_eq!(quote(r#"a\"b"#), r#""a\\\"b""#);
        assert_eq!(quote(r"C:\Program Files\"), r#""C:\Program Files\\""#);
        assert_eq!(
            arguments(
                r"C:\Store %scratch% 世界",
                r"\\server\recipe dir\",
                "code",
                "work"
            ),
            r#"__shell-launch "C:\Store %scratch% 世界" "\\server\recipe dir\\" "code" "work""#
        );
    }
}
