use crate::config_unlink::{refuse, regular_identity, FileIdentity};
use crate::profile_purge::{same_volume, Directory};
use crate::{
    badge_colour, badged_ico, badged_svg, runtime_marker::opened_identity, Failure, Recipe,
    DEFAULT_BADGE,
};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

fn fail(path: &Path, error: io::Error) -> Failure {
    Failure::PartialSetupRolledBack {
        step: "profile setup".into(),
        source: format!("{}: {error}", path.display()),
    }
}

/// A fresh directory is provisioned before it is visible in the catalog.
/// Its parent identities remain checked through setup and rollback.
pub(crate) struct Creation {
    parents: Vec<Directory>,
    profile: Directory,
    data: Option<Directory>,
    files: Vec<(PathBuf, FileIdentity)>,
}

impl Creation {
    pub(crate) fn reserve(base: &Path, app: &str, profile: &str) -> Result<Self, Failure> {
        let profiles = base.join("profiles");
        let parent = profiles.join(app);
        let mut parents = vec![Directory::read(base, true)?
            .ok_or_else(|| refuse(base, "managed store disappeared during profile setup"))?];
        for dir in [&profiles, &parent] {
            parents.iter().try_for_each(Directory::unchanged)?;
            match fs::create_dir(dir) {
                Ok(()) => (),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
                Err(e) => return Err(fail(dir, e)),
            }
            let native = Directory::read(dir, true)?
                .ok_or_else(|| refuse(dir, "managed folder disappeared during profile setup"))?;
            same_volume(&native, &parents[0])?;
            parents.push(native);
        }
        parents.iter().try_for_each(Directory::unchanged)?;
        let target = parent.join(profile);
        match fs::create_dir(&target) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
                let original = fs::symlink_metadata(&target).map_err(|e| fail(&target, e))?;
                return if original.is_file() {
                    Err(Failure::PartialSetupRolledBack {
                        step: "commit".into(),
                        source: format!("profile path is an existing file: {}", target.display()),
                    })
                } else {
                    Err(Failure::RetainedProfile { path: target })
                };
            }
            Err(e) => return Err(fail(&target, e)),
        }
        let profile = Directory::read(&target, false)?
            .ok_or_else(|| refuse(&target, "reserved profile directory disappeared"))?;
        same_volume(&profile, &parents[0])?;
        Ok(Self {
            parents,
            profile,
            data: None,
            files: Vec::new(),
        })
    }

    pub(crate) fn path(&self) -> &Path {
        &self.profile.path
    }

    pub(crate) fn verify(&self) -> Result<(), Failure> {
        self.parents.iter().try_for_each(Directory::unchanged)?;
        self.profile.unchanged()?;
        if let Some(data) = &self.data {
            data.unchanged()?;
        }
        self.files.iter().try_for_each(|(path, id)| {
            if regular_identity(path) != Some(*id) {
                Err(refuse(path, "profile setup file identity changed"))
            } else {
                Ok(())
            }
        })
    }

    pub(crate) fn prepare(&mut self, recipe: &Recipe, badge: Option<&str>) -> Result<(), Failure> {
        self.verify()?;
        let data = self.path().join("data");
        fs::create_dir(&data).map_err(|e| fail(&data, e))?;
        self.data = Some(
            Directory::read(&data, false)?
                .ok_or_else(|| refuse(&data, "new profile data directory disappeared"))?,
        );
        let rgb = badge.and_then(badge_colour).unwrap_or(DEFAULT_BADGE);
        self.write(
            "icon.svg",
            badged_svg(&recipe.name, badge.unwrap_or("#e11d48")).as_bytes(),
        )?;
        self.write("icon.ico", &badged_ico(rgb))?;
        #[cfg(target_os = "macos")]
        self.write("icon.icns", &crate::badged_icns(rgb))?;
        #[cfg(target_os = "linux")]
        self.write("icon.png", &crate::badged_png(rgb, 128))?;
        Ok(())
    }

    fn write(&mut self, name: &str, bytes: &[u8]) -> Result<(), Failure> {
        self.verify()?;
        let path = self.path().join(name);
        let mut file = fs::File::options()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|e| fail(&path, e))?;
        let id = opened_identity(&file)?
            .ok_or_else(|| refuse(&path, "cannot identify newly created profile file"))?;
        if regular_identity(&path) != Some(id) {
            return Err(refuse(&path, "newly created profile file was replaced"));
        }
        self.files.push((path.clone(), id));
        file.write_all(bytes).map_err(|e| fail(&path, e))
    }

    pub(crate) fn rollback(mut self) -> Result<(), Failure> {
        self.parents.iter().try_for_each(Directory::unchanged)?;
        self.profile.unchanged()?;
        let mut foreign = false;
        for (path, id) in &self.files {
            if regular_identity(path) == Some(*id) {
                fs::remove_file(path).map_err(|e| fail(path, e))?;
            } else {
                foreign |= !matches!(fs::symlink_metadata(path), Err(e) if e.kind() == io::ErrorKind::NotFound);
            }
        }
        if let Some(data) = self.data.take() {
            if data.unchanged().is_ok() {
                let path = data.path.clone();
                drop(data);
                // No recursion: a file that arrived during setup is not ours.
                fs::remove_dir(&path).map_err(|e| fail(&path, e))?;
            } else {
                foreign = true;
            }
        }
        let path = self.profile.path.clone();
        drop(self.profile);
        if foreign {
            return Err(refuse(
                &path,
                "profile setup changed; unverified files left untouched",
            ));
        }
        fs::remove_dir(&path).map_err(|e| fail(&path, e))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rollback_preserves_a_foreign_file_that_appeared_during_setup() {
        let base = std::env::temp_dir().join(format!(
            "separately-provision-rollback-{}",
            std::process::id()
        ));
        fs::create_dir(&base).unwrap();
        let base = fs::canonicalize(base).unwrap();
        let mut pending = Creation::reserve(&base, "cursor", "owned").unwrap();
        let target = pending.path().to_path_buf();
        let foreign = base.join("foreign-content");
        fs::write(&foreign, b"this file belongs to someone else").unwrap();
        fs::hard_link(&foreign, target.join("icon.ico")).unwrap();
        let recipe = crate::find_recipe("cursor").unwrap();
        assert!(pending.prepare(&recipe, None).is_err());
        assert!(target.join("icon.svg").is_file());
        assert!(
            pending.rollback().is_err(),
            "foreign data prevents removing the directory"
        );
        assert!(!target.join("icon.svg").exists());
        assert!(!target.join("data").exists());
        assert_eq!(
            fs::read(target.join("icon.ico")).unwrap(),
            b"this file belongs to someone else"
        );
        assert_eq!(
            fs::read(foreign).unwrap(),
            b"this file belongs to someone else"
        );
        fs::remove_dir_all(base).unwrap();
    }
}
