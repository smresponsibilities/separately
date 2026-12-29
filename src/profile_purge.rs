use crate::config_unlink::{redirected, refuse, scratch_dir, FileIdentity};
use crate::Failure;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

fn purge_error(path: &Path, action: &str, error: io::Error) -> Failure {
    Failure::PartialSetupRolledBack {
        step: format!("purge {action}"),
        source: format!("{}: {error}", path.display()),
    }
}

pub(crate) struct Directory {
    pub(crate) path: PathBuf,
    pub(crate) id: FileIdentity,
    // Excluding FILE_SHARE_DELETE holds each normal Windows directory's name
    // stable during the operation. The leaf is not pinned this way so that
    // Separately can atomically move it itself.
    #[cfg(windows)]
    _handle: fs::File,
}

impl Directory {
    pub(crate) fn read(path: &Path, pin: bool) -> Result<Option<Self>, Failure> {
        let metadata = match fs::symlink_metadata(path) {
            Ok(md) => md,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(purge_error(path, "inspection", e)),
        };
        if !metadata.is_dir() || redirected(&metadata) {
            return Err(refuse(
                path,
                "managed profile path is redirected or not a directory",
            ));
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            let _ = pin;
            Ok(Some(Self {
                path: path.to_path_buf(),
                id: (metadata.dev(), metadata.ino(), 0),
            }))
        }
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows::Win32::Storage::FileSystem::{
                FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_SHARE_DELETE,
                FILE_SHARE_READ, FILE_SHARE_WRITE,
            };
            let share = FILE_SHARE_READ
                | FILE_SHARE_WRITE
                | if pin {
                    Default::default()
                } else {
                    FILE_SHARE_DELETE
                };
            let file = fs::OpenOptions::new()
                .access_mode(0)
                .share_mode(share.0)
                .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
                .open(path)
                .map_err(|e| purge_error(path, "directory handle", e))?;
            let md = file
                .metadata()
                .map_err(|e| purge_error(path, "directory identity", e))?;
            if !md.is_dir() || redirected(&md) {
                return Err(refuse(
                    path,
                    "managed profile path is a Windows reparse point",
                ));
            }
            let id = crate::config_unlink::windows_file_identity(&file)
                .ok_or_else(|| refuse(path, "cannot verify a native directory identity"))?;
            Ok(Some(Self {
                path: path.to_path_buf(),
                id,
                _handle: file,
            }))
        }
        #[cfg(not(any(unix, windows)))]
        {
            let _ = pin;
            Err(refuse(
                path,
                "directory identity is unavailable on this platform",
            ))
        }
    }

    pub(crate) fn unchanged(&self) -> Result<(), Failure> {
        if Self::read(&self.path, false)?.is_some_and(|now| now.id == self.id) {
            Ok(())
        } else {
            Err(refuse(
                &self.path,
                "managed profile directory identity changed",
            ))
        }
    }
}

pub(crate) enum EraseError {
    // The original profile is untouched; a catalog removal can be rolled back.
    Unchanged(Failure),
    // Data remains at the reported recovery location (or was only partly
    // erased). Never silently register it as a complete original profile.
    Quarantined(Failure),
}

pub(crate) struct Guard {
    base: PathBuf,
    path: PathBuf,
    parents: Vec<Directory>,
    profile: Option<Directory>,
}

impl Guard {
    pub(crate) fn capture(base: &Path, app: &str, profile: &str) -> Result<Self, Failure> {
        let expected = [
            base.to_path_buf(),
            base.join("profiles"),
            base.join("profiles").join(app),
        ];
        let path = expected[2].join(profile);
        let mut parents: Vec<Directory> = Vec::with_capacity(expected.len());
        for parent in expected {
            let Some(native) = Directory::read(&parent, true)? else {
                return Ok(Self {
                    base: base.to_path_buf(),
                    path,
                    parents,
                    profile: None,
                });
            };
            if let Some(root) = parents.first() {
                same_volume(&native, root)?;
            }
            parents.push(native);
        }
        let profile = Directory::read(&path, false)?;
        if let Some(native) = &profile {
            same_volume(native, &parents[0])?;
        }
        Ok(Self {
            base: base.to_path_buf(),
            path,
            parents,
            profile,
        })
    }

    pub(crate) fn present(&self) -> bool {
        self.profile.is_some()
    }

    pub(crate) fn revalidate(&self) -> Result<(), Failure> {
        self.parents.iter().try_for_each(Directory::unchanged)?;
        if let Some(native) = &self.profile {
            native.unchanged()?;
        } else {
            // An absent profile is harmless only as long as the first missing
            // path component stays missing; do not look through a new parent.
            let missing = match self.parents.len() {
                0 => self.base.clone(),
                1 => self.base.join("profiles"),
                2 => self.path.parent().expect("profile parent").to_path_buf(),
                _ => self.path.clone(),
            };
            if Directory::read(&missing, false)?.is_some() {
                return Err(refuse(&missing, "profile path appeared during purge"));
            }
        }
        Ok(())
    }

    pub(crate) fn erase(
        mut self,
        after_verified_move: impl FnOnce(&Path),
    ) -> Result<(), EraseError> {
        self.revalidate().map_err(EraseError::Unchanged)?;
        let Some(native) = self.profile.as_ref() else {
            return Ok(());
        };
        let scratch = scratch_dir(&self.base, "purge").map_err(|e| {
            EraseError::Unchanged(purge_error(&self.base, "quarantine creation", e))
        })?;
        let anchor = match Directory::read(&scratch, true) {
            Ok(Some(dir)) => dir,
            Ok(None) => {
                return Err(EraseError::Unchanged(refuse(
                    &scratch,
                    "purge quarantine disappeared",
                )))
            }
            Err(f) => return Err(EraseError::Unchanged(f)),
        };
        if let Err(f) = self.revalidate() {
            drop(anchor);
            let _ = fs::remove_dir(&scratch);
            return Err(EraseError::Unchanged(f));
        }
        let quarantined = scratch.join("profile");
        if let Err(e) = fs::rename(&self.path, &quarantined) {
            drop(anchor);
            let _ = fs::remove_dir(&scratch);
            return Err(EraseError::Unchanged(purge_error(
                &self.path,
                "quarantine move",
                e,
            )));
        }
        // Verify the directory that was actually moved, not a newly created
        // profile at the old name. Do not recurse into a mismatched tree.
        let staged = (|| {
            self.parents.iter().try_for_each(Directory::unchanged)?;
            anchor.unchanged()?;
            let moved = Directory::read(&quarantined, false)?
                .ok_or_else(|| refuse(&quarantined, "quarantined profile disappeared"))?;
            if moved.id != native.id {
                return Err(refuse(
                    &quarantined,
                    "quarantined profile identity does not match",
                ));
            }
            Ok(())
        })();
        if let Err(f) = staged {
            return Err(EraseError::Quarantined(purge_error(
                &quarantined,
                "recovery required",
                io::Error::other(f.to_string()),
            )));
        }
        // Do not leave a Windows handle to the directory we are about to
        // delete: even a handle sharing DELETE can delay its final removal.
        drop(self.profile.take());
        // Native launcher ownership receipts live beside the profile's data.
        // Use only the transferred and verified directory, while it is still
        // present, to clean up the platform registration.
        after_verified_move(&quarantined);
        fs::remove_dir_all(&quarantined).map_err(|e| {
            EraseError::Quarantined(purge_error(&quarantined, "quarantined data recovery", e))
        })?;
        drop(anchor);
        fs::remove_dir(&scratch)
            .map_err(|e| EraseError::Quarantined(purge_error(&scratch, "quarantine cleanup", e)))
    }
}

pub(crate) fn same_volume(child: &Directory, base: &Directory) -> Result<(), Failure> {
    if child.id.0 != base.id.0 {
        Err(refuse(
            &child.path,
            "a profile path crosses the managed store volume",
        ))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn replacing_an_ancestor_after_validation_invalidates_the_guard() {
        let lab =
            std::env::temp_dir().join(format!("separately-purge-replaced-{}", std::process::id()));
        fs::create_dir(&lab).unwrap();
        let base = fs::canonicalize(&lab).unwrap();
        let app = base.join("profiles/cursor");
        let target = app.join("alpha");
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("owner-canary"), b"original").unwrap();
        let checked = Guard::capture(&base, "cursor", "alpha").unwrap();
        let old = base.join("old-profiles");
        fs::rename(base.join("profiles"), &old).unwrap();
        fs::create_dir_all(&target).unwrap();
        fs::write(target.join("owner-canary"), b"replacement").unwrap();
        assert!(matches!(
            checked.erase(|_| panic!("an unverified move must not clean up native launchers")),
            Err(EraseError::Unchanged(Failure::IsolationBreachRisk { .. }))
        ));
        assert_eq!(
            fs::read(target.join("owner-canary")).unwrap(),
            b"replacement"
        );
        assert_eq!(
            fs::read(old.join("cursor/alpha/owner-canary")).unwrap(),
            b"original"
        );
        fs::remove_dir_all(base).unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn directory_handle_pins_an_ancestor_until_the_purge_guard_is_released() {
        let lab =
            std::env::temp_dir().join(format!("separately-purge-pinned-{}", std::process::id()));
        fs::create_dir(&lab).unwrap();
        let base = fs::canonicalize(&lab).unwrap();
        let app = base.join("profiles").join("cursor");
        fs::create_dir_all(app.join("alpha")).unwrap();
        let checked = Guard::capture(&base, "cursor", "alpha").unwrap();
        let renamed = base.join("profiles").join("renamed");
        assert!(
            fs::rename(&app, &renamed).is_err(),
            "live Windows guard did not pin the app directory"
        );
        drop(checked);
        fs::rename(&app, renamed).unwrap();
        fs::remove_dir_all(base).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn missing_profile_only_stays_absent_until_an_ancestor_is_created() {
        let lab =
            std::env::temp_dir().join(format!("separately-purge-absent-{}", std::process::id()));
        fs::create_dir(&lab).unwrap();
        let base = fs::canonicalize(&lab).unwrap();
        let checked = Guard::capture(&base, "cursor", "alpha").unwrap();
        assert!(!checked.present());
        let app = base.join("profiles/cursor/alpha");
        fs::create_dir_all(&app).unwrap();
        fs::write(app.join("owner-canary"), b"new file").unwrap();
        assert!(matches!(
            checked.erase(|_| panic!("an unverified move must not clean up native launchers")),
            Err(EraseError::Unchanged(Failure::IsolationBreachRisk { .. }))
        ));
        assert_eq!(fs::read(app.join("owner-canary")).unwrap(), b"new file");
        fs::remove_dir_all(base).unwrap();
    }
}
