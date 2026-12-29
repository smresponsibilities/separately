use crate::{parse_pids, Failure};
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const GUARD: &str = "store.lease";
const LEGACY_MARKER: &str = "store.lock";
const MARKER_TAG: &str = "separately-store-lease-v2 ";
const MAX_MARKER: u64 = 256;
static SEQUENCE: AtomicU64 = AtomicU64::new(0);

fn nonce() -> String {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let serial = SEQUENCE.fetch_add(1, Ordering::Relaxed);
    format!("{}-{now}-{serial}", std::process::id())
}

/// Stage a complete, private file without taking ownership of any file left
/// by another writer or process. The writer is closed before publication.
pub(super) fn stage_file(base: &Path, label: &str, bytes: &[u8]) -> io::Result<PathBuf> {
    let path = base.join(format!(".{label}.pending-{}", nonce()));
    let mut opts = fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    let mut file = opts.open(&path)?;
    let prepared = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = prepared {
        let _ = fs::remove_file(&path);
        return Err(error);
    }
    Ok(path)
}

fn regular_file(path: &Path) -> io::Result<Option<fs::Metadata>> {
    match fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() => Ok(Some(metadata)),
        Ok(_) => Err(io::Error::other("expected a regular store lock file")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error),
    }
}

fn marker_at(path: &Path) -> io::Result<Option<String>> {
    let Some(info) = regular_file(path)? else {
        return Ok(None);
    };
    if info.len() > MAX_MARKER {
        return Err(io::Error::other(
            "store marker exceeds the supported length",
        ));
    }
    let mut marker = String::new();
    match fs::File::open(path) {
        Ok(file) => {
            file.take(MAX_MARKER + 1).read_to_string(&mut marker)?;
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    }
    if marker.len() as u64 > MAX_MARKER {
        return Err(io::Error::other("store marker changed while reading"));
    }
    Ok(Some(marker))
}

fn generated_marker(marker: &str) -> bool {
    let mut lines = marker.lines();
    let Some(pid) = lines
        .next()
        .and_then(|pid| pid.parse::<u32>().ok())
        .filter(|pid| *pid != 0)
    else {
        return false;
    };
    let Some(token) = lines.next().and_then(|s| s.strip_prefix(MARKER_TAG)) else {
        return false;
    };
    let mut fields = token.split('-');
    fields.next().and_then(|x| x.parse::<u32>().ok()) == Some(pid)
        && fields.next().and_then(|x| x.parse::<u128>().ok()).is_some()
        && fields.next().and_then(|x| x.parse::<u64>().ok()).is_some()
        && fields.next().is_none()
        && lines.next().is_none()
}

fn open_guard(path: &Path) -> io::Result<fs::File> {
    regular_file(path)?;
    let file = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(path)?;
    let actual = regular_file(path)?.ok_or_else(|| io::Error::other("store lease disappeared"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let opened = file.metadata()?;
        if (actual.dev(), actual.ino()) != (opened.dev(), opened.ino()) {
            return Err(io::Error::other("store lease changed while opening"));
        }
    }
    #[cfg(not(unix))]
    let _ = actual;
    Ok(file)
}

fn pause(deadline: Instant) -> bool {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if remaining.is_zero() {
        return false;
    }
    std::thread::sleep(remaining.min(Duration::from_millis(25)));
    true
}

/// An exclusive native file lock, explicitly ended by its owner. Closing a
/// Unix descriptor alone does not end the lock while a duplicate (including
/// a fork's pre-exec copy of a CLOEXEC descriptor) is still open.
pub(super) struct ExclusiveLease(fs::File);

impl ExclusiveLease {
    pub(super) fn from_locked(file: fs::File) -> Self {
        Self(file)
    }
}

impl Drop for ExclusiveLease {
    fn drop(&mut self) {
        // Release this owner before close. If the OS refuses unlock, the
        // descriptor is still closed as the fail-closed fallback.
        let _ = self.0.unlock();
    }
}

/// Serializes catalog transactions across threads and processes. The OS
/// owns the stable lock, and the fully written v1-path marker also lets
/// older binaries recognize a live mutation instead of racing an empty file.
pub(super) struct StoreLock {
    path: PathBuf,
    marker: String,
    _guard: ExclusiveLease,
}

impl StoreLock {
    pub(super) fn acquire(base: &Path) -> Result<Self, Failure> {
        Self::acquire_until(base, Instant::now() + Duration::from_secs(10))
    }

    pub(super) fn root(&self) -> &Path {
        self.path.parent().expect("store lease has a root")
    }

    fn acquire_until(base: &Path, deadline: Instant) -> Result<Self, Failure> {
        let lock_error = |e: io::Error| Failure::PartialSetupRolledBack {
            step: "store lease".into(),
            source: e.to_string(),
        };
        fs::create_dir_all(base).map_err(lock_error)?;
        let base = fs::canonicalize(base).map_err(lock_error)?;
        let path = base.join(LEGACY_MARKER);
        let guard = open_guard(&base.join(GUARD)).map_err(lock_error)?;
        let busy = |marker: Option<&str>| Failure::ProfileLocked {
            profile: path.clone(),
            pids: marker.map(parse_pids).unwrap_or_default(),
        };
        loop {
            match guard.try_lock() {
                Ok(()) => break,
                Err(fs::TryLockError::WouldBlock) if pause(deadline) => {}
                Err(fs::TryLockError::WouldBlock) => {
                    return Err(busy(marker_at(&path).ok().flatten().as_deref()));
                }
                Err(fs::TryLockError::Error(error)) => return Err(lock_error(error)),
            }
        }

        // Own explicit release from the moment the lock is acquired, including
        // legacy marker conflicts and failed publication.
        let guard = ExclusiveLease::from_locked(guard);
        let marker = format!("{}\n{MARKER_TAG}{}\n", std::process::id(), nonce());
        loop {
            if let Some(found) = marker_at(&path).map_err(lock_error)? {
                if generated_marker(&found)
                    && marker_at(&path).map_err(lock_error)?.as_ref() == Some(&found)
                {
                    // No current writer can own a v2 marker while this OS
                    // lease is held. Never reclaim an unknown legacy file.
                    match fs::remove_file(&path) {
                        Ok(()) => {}
                        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                        Err(error) => return Err(lock_error(error)),
                    }
                } else {
                    if !pause(deadline) {
                        return Err(busy(Some(&found)));
                    }
                    continue;
                }
            }

            let staged = stage_file(&base, "store-lock", marker.as_bytes()).map_err(lock_error)?;
            let published = fs::hard_link(&staged, &path);
            let _ = fs::remove_file(staged);
            match published {
                Ok(()) => {
                    return Ok(Self {
                        path,
                        marker,
                        _guard: guard,
                    })
                }
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists && pause(deadline) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                    return Err(busy(marker_at(&path).ok().flatten().as_deref()));
                }
                Err(error) => return Err(lock_error(error)),
            }
        }
    }
}

impl Drop for StoreLock {
    fn drop(&mut self) {
        if marker_at(&self.path).ok().flatten().as_ref() == Some(&self.marker) {
            let _ = fs::remove_file(&self.path);
        }
        // Field Drop ends the native lease only after the compatibility marker
        // is removed (and never unlinks the stable inode).
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TestStore(PathBuf);

    impl TestStore {
        fn new(suffix: &str) -> Self {
            let root = std::env::temp_dir()
                .join(format!("separately-store-lock-tests-{suffix}-{}", nonce()));
            fs::create_dir(&root).unwrap();
            Self(root)
        }
    }

    impl Drop for TestStore {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn catalog_mutations_in_the_same_process_cannot_steal_a_live_store_lock() {
        let dir = TestStore::new("same-process");
        let lock = StoreLock::acquire(&dir.0).unwrap();
        let marker = dir.0.join(LEGACY_MARKER);
        let original = fs::read_to_string(&marker).unwrap();
        assert_eq!(parse_pids(&original), [std::process::id()]);
        let contender = StoreLock::acquire_until(&dir.0, Instant::now());
        assert!(matches!(contender, Err(ref error) if error.code() == 30));
        assert_eq!(fs::read_to_string(&marker).unwrap(), original);
        drop(lock);
        assert!(dir.0.join(GUARD).is_file());
        assert!(StoreLock::acquire(&dir.0).is_ok());
    }

    #[test]
    fn unfinished_or_foreign_legacy_locks_are_not_removed() {
        let dir = TestStore::new("legacy");
        let path = dir.0.join(LEGACY_MARKER);
        for legacy in [
            String::new(),
            format!("{}\n", std::process::id()),
            "unknown bytes".into(),
        ] {
            fs::write(&path, &legacy).unwrap();
            let rejected = StoreLock::acquire_until(&dir.0, Instant::now());
            assert!(matches!(rejected, Err(ref error) if error.code() == 30));
            assert_eq!(fs::read_to_string(&path).unwrap(), legacy);
        }

        fs::remove_file(&path).unwrap();
        let guard = StoreLock::acquire(&dir.0).unwrap();
        fs::write(&path, "not our marker").unwrap();
        drop(guard);
        assert_eq!(fs::read_to_string(&path).unwrap(), "not our marker");
    }

    #[ignore = "child fixture for abandoned_process_recovery"]
    #[test]
    fn exit_while_owning_store_lease() {
        let Some(root) = std::env::var_os("SEPARATELY_TEST_ABANDONED_LEASE") else {
            return;
        };
        let _guard = StoreLock::acquire(Path::new(&root)).unwrap();
        std::process::exit(0);
    }

    #[test]
    fn abandoned_process_recovery() {
        let dir = TestStore::new("abandoned");
        let exit = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "store_lock::tests::exit_while_owning_store_lease",
                "--ignored",
            ])
            .env("SEPARATELY_TEST_ABANDONED_LEASE", &dir.0)
            .output()
            .unwrap();
        assert!(exit.status.success(), "{exit:?}");
        let path = dir.0.join(LEGACY_MARKER);
        let old = fs::read_to_string(&path).unwrap();
        assert!(generated_marker(&old));
        let guard = StoreLock::acquire_until(&dir.0, Instant::now()).unwrap();
        assert_ne!(fs::read_to_string(&path).unwrap(), old);
        drop(guard);
        assert!(!path.exists());
        assert!(dir.0.join(GUARD).is_file());
    }

    #[cfg(unix)]
    #[test]
    fn saving_catalog_never_writes_through_a_preexisting_staging_symlink() {
        let dir = TestStore::new("catalog-symlink");
        let outside = TestStore::new("other-user-file");
        let settings = outside.0.join("saved-settings");
        fs::write(&settings, "unaltered").unwrap();
        let old = dir
            .0
            .join(format!("profiles.json.tmp-{}", std::process::id()));
        std::os::unix::fs::symlink(&settings, &old).unwrap();
        let _guard = StoreLock::acquire(&dir.0).unwrap();
        crate::save_store(&dir.0, &std::collections::BTreeMap::new()).unwrap();
        assert_eq!(fs::read_to_string(settings).unwrap(), "unaltered");
        assert!(fs::symlink_metadata(old).unwrap().is_symlink());
        assert!(crate::load_store(&dir.0).unwrap().is_empty());
    }
}

#[cfg(all(test, unix))]
mod inherited_lease_fixture {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    use std::process::{Child, Command, Stdio};
    use std::sync::mpsc;

    struct Inheritor(Child);

    impl Inheritor {
        fn spawn(file: &fs::File) -> Self {
            const CHILD_FD: std::ffi::c_int = 93;
            unsafe extern "C" {
                fn dup2(oldfd: std::ffi::c_int, newfd: std::ffi::c_int) -> std::ffi::c_int;
            }
            let source = file.as_raw_fd();
            assert_ne!(source, CHILD_FD);
            let mut command = Command::new("/bin/sh");
            command
                .args([
                    "-c",
                    r#"test -e /dev/fd/93 || exit 73; printf 'lease-inherited\n'; IFS= read -r _"#,
                ])
                .stdin(Stdio::piped())
                .stdout(Stdio::piped());
            // SAFETY: Only the child executes this async-signal-safe dup2.
            // The parent keeps the original lease open through spawn. This
            // deliberately preserves a duplicate in the fixture process;
            // production descriptors are never made inheritable.
            unsafe {
                command.pre_exec(move || {
                    if dup2(source, CHILD_FD) < 0 {
                        return Err(io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            let mut child = Self(command.spawn().unwrap());
            let output = child.0.stdout.take().unwrap();
            let (tx, rx) = mpsc::channel();
            let reader = std::thread::spawn(move || {
                let mut line = String::new();
                BufReader::new(output).read_line(&mut line).unwrap();
                let _ = tx.send(line);
            });
            assert_eq!(
                rx.recv_timeout(Duration::from_secs(3)).unwrap(),
                "lease-inherited\n"
            );
            reader.join().unwrap();
            child
        }

        fn still_running(&mut self) {
            assert!(self.0.try_wait().unwrap().is_none());
        }
    }

    impl Drop for Inheritor {
        fn drop(&mut self) {
            if let Some(mut input) = self.0.stdin.take() {
                let _ = input.write_all(b"done\n");
            }
            let _ = self.0.wait();
        }
    }

    struct Lab(PathBuf);

    impl Lab {
        fn new(name: &str) -> Self {
            let path = std::env::temp_dir().join(format!("separately-lease-{name}-{}", nonce()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for Lab {
        fn drop(&mut self) {
            fs::remove_dir_all(&self.0).unwrap();
        }
    }

    #[test]
    fn store_excludes_a_contender_until_owner_finishes_then_releases_while_child_lives() {
        let lab = Lab::new("catalog-child");
        let first = StoreLock::acquire(&lab.0).unwrap();
        let mut child = Inheritor::spawn(&first._guard.0);
        assert!(matches!(
            StoreLock::acquire_until(&lab.0, Instant::now()),
            Err(Failure::ProfileLocked { .. })
        ));
        assert!(lab.0.join(LEGACY_MARKER).exists());
        drop(first);
        child.still_running();
        assert!(!lab.0.join(LEGACY_MARKER).exists());
        let next = StoreLock::acquire_until(&lab.0, Instant::now()).unwrap();
        assert!(lab.0.join(LEGACY_MARKER).exists());
        assert!(matches!(
            StoreLock::acquire_until(&lab.0, Instant::now()),
            Err(Failure::ProfileLocked { .. })
        ));
        child.still_running();
        drop(next);
        assert!(!lab.0.join(LEGACY_MARKER).exists());
    }

    #[test]
    fn profile_run_removes_pid_marker_then_releases_while_child_lives() {
        let lab = Lab::new("profile-child");
        let mut entries = std::collections::BTreeMap::new();
        entries.insert(
            ("cursor".to_string(), "profile".to_string()),
            crate::Entry {
                app: "cursor".to_string(),
                profile: "profile".to_string(),
                badge: None,
                proxy: None,
                links: Default::default(),
                link_mode: None,
                oauth_acknowledged: false,
                status: crate::Status::Untested,
            },
        );
        crate::save_store(&lab.0, &entries).unwrap();
        fs::create_dir_all(crate::profile_dir(&lab.0, "cursor", "profile").join("data")).unwrap();
        let first = crate::ProfileRun::acquire(&lab.0, "cursor", "profile").unwrap();
        let mut child = Inheritor::spawn(&first._lock.0);
        assert!(matches!(
            crate::ProfileRun::acquire(&lab.0, "cursor", "profile"),
            Err(Failure::ProfileLocked { .. })
        ));
        assert_eq!(
            crate::locked_pids(&lab.0, "cursor", "profile"),
            vec![std::process::id()]
        );
        drop(first);
        child.still_running();
        assert!(!crate::profile_dir(&lab.0, "cursor", "profile")
            .join("lock")
            .exists());
        let next = crate::ProfileRun::acquire(&lab.0, "cursor", "profile").unwrap();
        assert!(matches!(
            crate::ProfileRun::acquire(&lab.0, "cursor", "profile"),
            Err(Failure::ProfileLocked { .. })
        ));
        child.still_running();
        drop(next);
        assert!(crate::locked_pids(&lab.0, "cursor", "profile").is_empty());
    }

    #[test]
    fn inherited_fixture_proves_that_close_only_keeps_the_native_lock() {
        // Verify post-exit release in a one-test process. A parallel test can
        // independently fork while the owner File is open and temporarily
        // retain the same lock, even after this specific child is reaped.
        let result = Command::new(std::env::current_exe().unwrap())
            .args([
                "--ignored",
                "--exact",
                "store_lock::inherited_lease_fixture::close_only_isolated_worker",
                "--test-threads=1",
            ])
            .env("SEPARATELY_TEST_CLOSE_ONLY_WORKER", "1")
            .output()
            .unwrap();
        assert!(result.status.success(), "{result:?}");
        assert!(
            String::from_utf8_lossy(&result.stdout).contains("1 passed"),
            "{result:?}"
        );
    }

    #[test]
    #[ignore = "child fixture; invoked in a dedicated one-test process"]
    fn close_only_isolated_worker() {
        assert_eq!(
            std::env::var("SEPARATELY_TEST_CLOSE_ONLY_WORKER").as_deref(),
            Ok("1")
        );
        let lab = Lab::new("close-only");
        let path = lab.0.join("proof.lock");
        let owner = open_guard(&path).unwrap();
        owner.try_lock().unwrap();
        let mut child = Inheritor::spawn(&owner);
        drop(owner);
        child.still_running();
        let other = open_guard(&path).unwrap();
        assert!(matches!(
            other.try_lock(),
            Err(fs::TryLockError::WouldBlock)
        ));
        drop(child);
        other.try_lock().unwrap();
        other.unlock().unwrap();
    }
}
