use std::fs::{self, File};
use std::io::{self, Read};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

const REGISTRATION: &str = "macos-wrapper.path";
const OWNER: &str = "Contents/Resources/separately-owner-v1";

pub(super) struct Wrapper {
    base: PathBuf,
    app: String,
    profile: String,
    id: String,
    filename: String,
}

fn bad_input(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, reason)
}

fn path_text(path: &Path) -> io::Result<&str> {
    path.to_str()
        .filter(|text| path.is_absolute() && !text.chars().any(char::is_control))
        .ok_or_else(|| bad_input("wrapper paths must be absolute UTF-8 without control characters"))
}

fn sh_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

fn xml_text(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn read_bounded_regular(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    let metadata = fs::symlink_metadata(path)?;
    if !metadata.is_file() || metadata.len() > limit as u64 {
        return Err(bad_input("not a bounded regular wrapper registration file"));
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take((limit + 1) as u64)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(bad_input("wrapper registration changed while reading"));
    }
    Ok(bytes)
}

impl Wrapper {
    pub(super) fn new(base: &Path, app: &str, profile: &str) -> io::Result<Self> {
        let base = fs::canonicalize(base)?;
        let base_text = path_text(&base)?;
        for slug in [app, profile] {
            if slug.is_empty()
                || !slug
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
            {
                return Err(bad_input(
                    "wrapper app/profile names must be lowercase slugs",
                ));
            }
        }
        // Stable namespace only, not an ownership/security check. Even if two
        // tuples produce the same suffix, publication cannot overwrite the
        // first bundle and cleanup compares the full registration bytes.
        let suffix = base_text
            .bytes()
            .chain([0])
            .chain(app.bytes())
            .chain([0])
            .chain(profile.bytes())
            .fold(0xcbf29ce484222325_u64, |hash, byte| {
                (hash ^ u64::from(byte)).wrapping_mul(0x100000001b3)
            });
        let app_prefix = &app[..app.len().min(32)];
        let profile_prefix = &profile[..profile.len().min(32)];
        Ok(Self {
            base,
            app: app.to_owned(),
            profile: profile.to_owned(),
            id: format!(
                "com.smresponsibilities.separately.{app_prefix}.{profile_prefix}.{suffix:016x}"
            ),
            filename: format!("{app_prefix}-{profile_prefix}-{suffix:016x}.app"),
        })
    }

    fn ownership(&self) -> String {
        format!("{}\n{}\n{}\n", self.base.display(), self.app, self.profile)
    }

    fn script(&self, executable: &Path, recipes: &Path) -> io::Result<String> {
        Ok(format!(
            "#!/bin/sh\nexe={}\nif [ ! -x \"$exe\" ]; then\n  printf '%s\\n' 'Separately moved; run the profile from the installed CLI.' >&2\n  exit 127\nfi\nSEPARATELY_HOME={}\nSEPARATELY_RECIPES_DIR={}\nexport SEPARATELY_HOME SEPARATELY_RECIPES_DIR\nexec \"$exe\" run {} {}\n",
            sh_quote(path_text(executable)?),
            sh_quote(path_text(&self.base)?),
            sh_quote(path_text(recipes)?),
            sh_quote(&self.app),
            sh_quote(&self.profile),
        ))
    }

    fn plist(&self, name: &str) -> String {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict><key>CFBundleName</key><string>{} ({})</string><key>CFBundleDisplayName</key><string>{} ({})</string><key>CFBundleIdentifier</key><string>{}</string><key>CFBundleExecutable</key><string>launcher</string><key>CFBundleIconFile</key><string>icon</string><key>CFBundlePackageType</key><string>APPL</string></dict></plist>\n",
            xml_text(name),
            self.profile,
            xml_text(name),
            self.profile,
            self.id,
        )
    }

    pub(super) fn install(
        &self,
        dir: &Path,
        apps: &Path,
        name: &str,
        executable: &Path,
        recipes: &Path,
        icon: &[u8],
    ) -> io::Result<PathBuf> {
        if name
            .chars()
            .any(|c| c.is_control() || matches!(c, '\u{fffe}' | '\u{ffff}'))
        {
            return Err(bad_input("wrapper display name is not valid XML text"));
        }
        let script = self.script(executable, recipes)?;
        let plist = self.plist(name);
        fs::create_dir_all(apps)?;
        let wrapper = fs::canonicalize(apps)?.join(&self.filename);
        let path = path_text(&wrapper)?;
        if path.len() > 4096 {
            return Err(bad_input("wrapper registration path is too long"));
        }
        // Exclusive directory creation never overwrites another bundle (even
        // an empty directory or a dangling symlink). Write the plist last;
        // an incomplete directory is not a launchable application.
        fs::create_dir(&wrapper)?;
        let result = (|| {
            let contents = wrapper.join("Contents");
            let macos = contents.join("MacOS");
            let resources = contents.join("Resources");
            fs::create_dir_all(&macos)?;
            fs::create_dir_all(&resources)?;
            let launcher = macos.join("launcher");
            fs::write(&launcher, script)?;
            fs::set_permissions(&launcher, fs::Permissions::from_mode(0o755))?;
            fs::write(resources.join("icon.icns"), icon)?;
            fs::write(wrapper.join(OWNER), self.ownership())?;
            // Reserve the receipt before making the application launchable.
            // Do not replace an existing profile receipt.
            let mut receipt = File::options()
                .write(true)
                .create_new(true)
                .open(dir.join(REGISTRATION))?;
            use std::io::Write;
            let result = receipt
                .write_all(path.as_bytes())
                .and_then(|()| fs::write(contents.join("Info.plist"), plist));
            if result.is_err() {
                let _ = fs::remove_file(dir.join(REGISTRATION));
            }
            result
        })();
        if let Err(error) = result {
            let _ = fs::remove_dir_all(&wrapper);
            return Err(error);
        }
        Ok(wrapper)
    }

    fn owned_path(&self, dir: &Path) -> io::Result<PathBuf> {
        let bytes = read_bounded_regular(&dir.join(REGISTRATION), 4096)?;
        let text =
            String::from_utf8(bytes).map_err(|_| bad_input("wrapper receipt is not UTF-8"))?;
        let wrapper = PathBuf::from(text);
        path_text(&wrapper)?;
        if wrapper.file_name().and_then(|name| name.to_str()) != Some(&self.filename)
            || !fs::symlink_metadata(&wrapper)?.is_dir()
            || fs::canonicalize(&wrapper)? != wrapper
        {
            return Err(bad_input("wrapper path does not match its owned location"));
        }
        for parent in ["Contents", "Contents/Resources"] {
            if !fs::symlink_metadata(wrapper.join(parent))?.is_dir() {
                return Err(bad_input("wrapper owner directory is not a real directory"));
            }
        }
        let owner = self.ownership();
        if read_bounded_regular(&wrapper.join(OWNER), owner.len())? != owner.as_bytes() {
            return Err(bad_input(
                "wrapper ownership does not match this profile store",
            ));
        }
        Ok(wrapper)
    }

    pub(super) fn registered_path(&self, dir: &Path) -> io::Result<PathBuf> {
        let wrapper = self.owned_path(dir)?;
        let launcher = fs::symlink_metadata(wrapper.join("Contents/MacOS/launcher"))?;
        if !fs::symlink_metadata(wrapper.join("Contents/Info.plist"))?.is_file()
            || !fs::symlink_metadata(wrapper.join("Contents/MacOS"))?.is_dir()
            || !launcher.is_file()
            || launcher.permissions().mode() & 0o111 == 0
        {
            return Err(bad_input("registered wrapper is not launchable"));
        }
        Ok(wrapper)
    }

    pub(super) fn remove(&self, dir: &Path) {
        let Ok(wrapper) = self.owned_path(dir) else {
            return;
        };
        if fs::remove_dir_all(wrapper).is_ok() {
            let _ = fs::remove_file(dir.join(REGISTRATION));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn fixture(test: &str) -> PathBuf {
        let path =
            std::env::temp_dir().join(format!("separately-wrapper-{test}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).unwrap();
        path.canonicalize().unwrap()
    }

    #[test]
    fn exact_launcher_exports_pinned_roots_and_never_uses_a_decoy_executable() {
        let root = fixture("launch");
        let base = root.join("profile store's €");
        let recipes = root.join("recipes' & tools");
        fs::create_dir(&base).unwrap();
        let executable = root.join("installed Separately's executable");
        fs::write(
            &executable,
            "#!/bin/sh\nprintf '%s\\n' \"$SEPARATELY_HOME\" \"$SEPARATELY_RECIPES_DIR\" \"$@\"\n",
        )
        .unwrap();
        fs::set_permissions(&executable, fs::Permissions::from_mode(0o755)).unwrap();
        let owner = Wrapper::new(&base, "cursor", "alpha").unwrap();
        let app = owner
            .install(
                &base,
                &root.join("apps"),
                "Cursor & <Tools>",
                &executable,
                &recipes,
                b"icon",
            )
            .unwrap();
        let run = || {
            Command::new(app.join("Contents/MacOS/launcher"))
                .env("SEPARATELY_HOME", "/wrong-store")
                .env("SEPARATELY_RECIPES_DIR", "/wrong-recipes")
                .env("PATH", &root)
                .output()
                .unwrap()
        };
        let launched = run();
        assert!(launched.status.success(), "{:?}", launched);
        assert_eq!(
            String::from_utf8(launched.stdout).unwrap(),
            format!(
                "{}\n{}\nrun\ncursor\nalpha\n",
                base.display(),
                recipes.display()
            ),
        );
        assert!(fs::read_to_string(app.join("Contents/Info.plist"))
            .unwrap()
            .contains("Cursor &amp; &lt;Tools&gt;"));
        fs::rename(&executable, root.join("separately")).unwrap();
        let moved = run();
        assert_eq!(moved.status.code(), Some(127));
        assert!(moved.stdout.is_empty(), "same-named PATH decoy ran");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn collision_refusal_and_cleanup_never_replace_another_bundle() {
        let root = fixture("owners");
        let a = root.join("store-a");
        let b = root.join("store-b");
        let apps = root.join("apps");
        for dir in [&a, &b, &apps] {
            fs::create_dir(dir).unwrap();
        }
        let left = Wrapper::new(&a, "cursor", "p1").unwrap();
        let right = Wrapper::new(&b, "cursor", "p1").unwrap();
        assert_ne!(left.id, right.id);
        assert_ne!(left.filename, right.filename);
        let occupy = apps.join(&left.filename);
        fs::create_dir(&occupy).unwrap();
        fs::write(occupy.join("my-file"), "existing bundle").unwrap();
        assert_eq!(
            left.install(&a, &apps, "Cursor", Path::new("/bin/sh"), &a, b"icon")
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists,
        );
        assert_eq!(
            fs::read_to_string(occupy.join("my-file")).unwrap(),
            "existing bundle"
        );
        assert!(!a.join(REGISTRATION).exists());
        fs::remove_dir_all(&occupy).unwrap();

        // Late receipt collision must not leave a wrapper behind or truncate
        // the existing receipt, even after icon and executable were written.
        fs::write(a.join(REGISTRATION), "preexisting receipt").unwrap();
        assert_eq!(
            left.install(&a, &apps, "Cursor", Path::new("/bin/sh"), &a, b"icon")
                .unwrap_err()
                .kind(),
            io::ErrorKind::AlreadyExists,
        );
        assert!(!occupy.exists());
        assert_eq!(
            fs::read_to_string(a.join(REGISTRATION)).unwrap(),
            "preexisting receipt"
        );
        fs::remove_file(a.join(REGISTRATION)).unwrap();
        let install = |owner: &Wrapper, dir: &Path| {
            owner
                .install(dir, &apps, "Cursor", Path::new("/bin/sh"), dir, b"icon")
                .unwrap()
        };
        let a_app = install(&left, &a);
        let b_app = install(&right, &b);
        assert_eq!(left.registered_path(&a).unwrap(), a_app);
        assert_eq!(right.registered_path(&b).unwrap(), b_app);
        fs::write(a_app.join(OWNER), right.ownership()).unwrap();
        left.remove(&a);
        assert!(
            a_app.exists(),
            "different owner's bundle must remain untouched"
        );
        fs::write(a_app.join(OWNER), left.ownership()).unwrap();
        fs::remove_file(a_app.join("Contents/Info.plist")).unwrap();
        assert!(
            left.registered_path(&a).is_err(),
            "do not advertise an incomplete bundle"
        );
        left.remove(&a);
        assert!(!a_app.exists());
        assert!(b_app.exists());
        assert!(!a.join(REGISTRATION).exists());
        fs::remove_dir_all(root).unwrap();
    }
}
