use crate::{parse_json_text, store_from_json, store_lock, store_path, Entry, Failure, StoreLock};
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

type Entries = BTreeMap<(String, String), Entry>;

enum SnapshotError {
    Corrupt { bytes: Vec<u8>, cause: String },
    Unavailable(Failure),
}

fn io_failure(error: io::Error) -> Failure {
    Failure::PartialSetupRolledBack {
        step: "catalog access".into(),
        source: error.to_string(),
    }
}

pub(super) fn verify_regular_or_missing(path: &Path) -> Result<bool, Failure> {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(io_failure(error)),
    };
    #[cfg(windows)]
    let redirected = {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    };
    #[cfg(not(windows))]
    let redirected = false;
    if !meta.is_file() || redirected {
        return Err(Failure::IsolationBreachRisk {
            path: path.to_path_buf(),
            why: "expected a regular profile catalog, not a directory or redirected file".into(),
        });
    }
    Ok(true)
}

fn inspect(base: &Path) -> Result<Entries, SnapshotError> {
    let path = store_path(base);
    if !verify_regular_or_missing(&path).map_err(SnapshotError::Unavailable)? {
        return Ok(BTreeMap::new());
    }
    let bytes = fs::read(&path).map_err(|error| SnapshotError::Unavailable(io_failure(error)))?;
    let parsed = std::str::from_utf8(&bytes)
        .map_err(|error| error.to_string())
        .and_then(parse_json_text)
        .and_then(store_from_json);
    parsed.map_err(|cause| SnapshotError::Corrupt { bytes, cause })
}

/// Read-only callers may diagnose an invalid store without moving it.
pub(super) fn snapshot(base: &Path) -> Result<Entries, String> {
    inspect(base).map_err(|error| match error {
        SnapshotError::Corrupt { cause, .. } => cause,
        SnapshotError::Unavailable(failure) => failure.to_string(),
    })
}

/// A dry-run preview must not create a lease, a marker, or a corruption backup.
pub(super) fn read_only(base: &Path) -> Result<Entries, Failure> {
    match inspect(base) {
        Ok(entries) => Ok(entries),
        Err(SnapshotError::Unavailable(failure)) => Err(failure),
        Err(SnapshotError::Corrupt { cause, .. }) => Err(Failure::StoreCorrupt {
            path: store_path(base),
            backup: store_path(base),
            why: format!("{cause} (dry-run did not back up or replace the store)"),
        }),
    }
}

pub(super) fn load(base: &Path) -> Result<Entries, Failure> {
    match inspect(base) {
        Ok(entries) => Ok(entries),
        Err(SnapshotError::Unavailable(failure)) => Err(failure),
        Err(SnapshotError::Corrupt { .. }) => {
            // Re-read only after obtaining the same native lease writers use.
            // The invalid unleased snapshot may already have been repaired.
            let lease = StoreLock::acquire(base)?;
            load_locked(&lease)
        }
    }
}

fn backup_new(base: &Path, bytes: &[u8]) -> Result<PathBuf, Failure> {
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let staged = store_lock::stage_file(base, "catalog-backup", bytes).map_err(io_failure)?;
    let published = (|| {
        for suffix in 0..128 {
            let name = if suffix == 0 {
                format!("profiles.json.corrupt.{timestamp}.bak")
            } else {
                format!("profiles.json.corrupt.{timestamp}.{suffix}.bak")
            };
            let path = base.join(name);
            match fs::hard_link(&staged, &path) {
                Ok(()) => return Ok(path),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(error) => return Err(io_failure(error)),
            }
        }
        Err(io_failure(io::Error::other(
            "could not reserve an unused catalog backup filename",
        )))
    })();
    let _ = fs::remove_file(staged);
    published
}

/// Recover only proven malformed file contents, and only under a catalog
/// lease. Never report a backup that could not actually be published.
pub(super) fn load_locked(lease: &StoreLock) -> Result<Entries, Failure> {
    let base = lease.root();
    let (bytes, cause) = match inspect(base) {
        Ok(entries) => return Ok(entries),
        Err(SnapshotError::Unavailable(failure)) => return Err(failure),
        Err(SnapshotError::Corrupt { bytes, cause }) => (bytes, cause),
    };
    let path = store_path(base);
    let unchanged =
        verify_regular_or_missing(&path)? && fs::read(&path).map_err(io_failure)? == bytes;
    if !unchanged {
        return Err(io_failure(io::Error::other(
            "catalog changed during inspection; nothing was moved",
        )));
    }
    let backup = backup_new(base, &bytes)?;
    let unchanged =
        verify_regular_or_missing(&path)? && fs::read(&path).map_err(io_failure)? == bytes;
    if !unchanged {
        return Err(io_failure(io::Error::other(format!(
            "catalog changed after backup to {}; current catalog left untouched",
            backup.display()
        ))));
    }
    fs::remove_file(&path).map_err(|error| {
        io_failure(io::Error::other(format!(
            "backup saved to {}, but the original could not be removed: {error}",
            backup.display()
        )))
    })?;
    Err(Failure::StoreCorrupt {
        path,
        backup,
        why: cause,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recovery_rereads_under_the_lease_instead_of_backing_up_a_repair() {
        let base =
            std::env::temp_dir().join(format!("separately-store-repair-{}", std::process::id()));
        fs::create_dir_all(&base).unwrap();
        let path = store_path(&base);
        fs::write(&path, "invalid before writer repaired it").unwrap();
        assert!(matches!(inspect(&base), Err(SnapshotError::Corrupt { .. })));
        let lease = StoreLock::acquire(&base).unwrap();
        crate::save_store(&base, &Entries::new()).unwrap();
        let repaired = fs::read(&path).unwrap();
        assert!(load_locked(&lease).unwrap().is_empty());
        assert_eq!(fs::read(&path).unwrap(), repaired);
        assert!(!fs::read_dir(&base).unwrap().any(|entry| {
            entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with("profiles.json.corrupt.")
        }));
        drop(lease);
        fs::remove_dir_all(base).unwrap();
    }
}
