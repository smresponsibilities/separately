use crate::{config_unlink, Failure};
use std::fs;
use std::io::{self, IsTerminal};
use std::os::fd::AsRawFd;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

// Desktop shortcuts do not use terminal job control. Give their normal
// launches an owned group whose life can outlast the executable wrapper.
// Do not change interactive terminal semantics or bubblewrap's own session.
pub(crate) fn prepare_desktop_group(cmd: &mut Command, sandbox: bool) -> Result<bool, Failure> {
    if sandbox || io::stdin().is_terminal() {
        return Ok(false);
    }
    let readable = fs::read("/proc/self/stat")
        .ok()
        .and_then(|contents| stat_group(&contents))
        .is_some();
    if !readable {
        return Err(Failure::EnvUnsupported {
            missing: "cannot verify Linux desktop process lifetime without /proc".into(),
            fix: "run from a normal Linux desktop session with its process filesystem mounted"
                .into(),
        });
    }
    cmd.process_group(0);
    Ok(true)
}

fn worker_lease_path(base: &Path, app: &str, profile: &str) -> PathBuf {
    base.join("lifecycle-locks")
        .join(app)
        .join(format!(".{profile}.desktop-worker"))
}

fn lease_error(error: io::Error) -> Failure {
    Failure::PartialSetupRolledBack {
        step: "desktop worker lease".into(),
        source: error.to_string(),
    }
}

fn open_worker_lease(base: &Path, path: &Path, create: bool) -> Result<Option<fs::File>, Failure> {
    match config_unlink::inspect(base, path)? {
        Some(meta) if !meta.is_file() || config_unlink::redirected(&meta) => {
            return Err(config_unlink::refuse(
                path,
                "desktop worker lease is not a regular file",
            ));
        }
        Some(_) => (),
        None if !create => return Ok(None),
        None => {
            match fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(path)
            {
                Ok(_) => (),
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => (),
                Err(error) => return Err(lease_error(error)),
            }
        }
    }
    // Worker processes receive read-only access to a dedicated file, never
    // the controller's main profile lease or catalog.
    const O_NOFOLLOW: i32 = 0x20000;
    const O_NONBLOCK: i32 = 0x800;
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(O_NOFOLLOW | O_NONBLOCK)
        .open(path)
        .map_err(lease_error)?;
    let meta = file.metadata().map_err(lease_error)?;
    if !meta.is_file() {
        return Err(config_unlink::refuse(
            path,
            "desktop worker lease changed while opening",
        ));
    }
    Ok(Some(file))
}

/// Checked while the caller already holds the controller's profile lease.
pub(crate) fn desktop_worker_running(
    base: &Path,
    app: &str,
    profile: &str,
) -> Result<bool, Failure> {
    let path = worker_lease_path(base, app, profile);
    let Some(file) = open_worker_lease(base, &path, false)? else {
        return Ok(false);
    };
    match file.try_lock() {
        Ok(()) => Ok(false),
        Err(fs::TryLockError::WouldBlock) => Ok(true),
        Err(fs::TryLockError::Error(error)) => Err(lease_error(error)),
    }
}

// An OFD read lock lives with the same inherited, read-only descriptor as
// the authoritative flock. A distinct open description can query it without
// taking a lock and briefly rejecting a simultaneous launch or purge.
fn worker_status_lock(file: &fs::File, command: i32, kind: i32) -> io::Result<i16> {
    // SAFETY: flock is an integer-only libc structure. All unused fields
    // start at zero (including l_pid, required for the OFD commands).
    let mut lock: libc::flock = unsafe { std::mem::zeroed() };
    lock.l_type = kind as _;
    lock.l_whence = libc::SEEK_SET as _;
    // SAFETY: the open File outlives fcntl, which accesses the initialized
    // structure only during the call.
    if unsafe { libc::fcntl(file.as_raw_fd(), command, &mut lock) } < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(lock.l_type)
    }
}

pub(crate) fn desktop_worker_status(
    base: &Path,
    app: &str,
    profile: &str,
) -> Result<bool, Failure> {
    let path = worker_lease_path(base, app, profile);
    let Some(file) = open_worker_lease(base, &path, false)? else {
        return Ok(false);
    };
    worker_status_lock(&file, libc::F_OFD_GETLK, libc::F_WRLCK)
        .map(|kind| kind != libc::F_UNLCK as i16)
        .map_err(lease_error)
}

pub(crate) fn lend_desktop_worker_lease(
    cmd: &mut Command,
    base: &Path,
    app: &str,
    profile: &str,
) -> Result<fs::File, Failure> {
    let path = worker_lease_path(base, app, profile);
    let file = open_worker_lease(base, &path, true)?
        .ok_or_else(|| config_unlink::refuse(&path, "desktop worker lease was not created"))?;
    file.try_lock().map_err(|error| match error {
        fs::TryLockError::WouldBlock => Failure::ProfileLocked {
            profile: crate::profile_dir(base, app, profile),
            pids: vec![],
        },
        fs::TryLockError::Error(error) => lease_error(error),
    })?;
    if let Err(error) = worker_status_lock(&file, libc::F_OFD_SETLK, libc::F_RDLCK) {
        // Keep the established lifecycle protection even on a filesystem
        // that cannot report OFD activity. A query failure stays "unknown".
        if !matches!(
            error.raw_os_error(),
            Some(libc::ENOSYS | libc::EOPNOTSUPP | libc::EINVAL)
        ) {
            return Err(lease_error(error));
        }
    }
    let fd = file.as_raw_fd();

    // SAFETY: the caller keeps this File open through spawn. The child uses
    // only async-signal-safe fcntl on its own descriptor table and does not
    // change the parent's close-on-exec flag or any other descriptor.
    unsafe {
        cmd.pre_exec(move || {
            unsafe extern "C" {
                fn fcntl(fd: i32, cmd: i32, ...) -> i32;
            }
            const F_GETFD: i32 = 1;
            const F_SETFD: i32 = 2;
            const FD_CLOEXEC: i32 = 1;
            let flags = fcntl(fd, F_GETFD);
            if flags < 0 || fcntl(fd, F_SETFD, flags & !FD_CLOEXEC) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    // Do not explicitly unlock this file: flock is shared by the inherited
    // open description and must survive when only the worker still holds it.
    Ok(file)
}

fn proc_stat_fields(bytes: &[u8]) -> Option<std::str::SplitWhitespace<'_>> {
    // The process name can contain spaces, parentheses, and non-UTF-8 bytes.
    // Only parse the ASCII fields after its final closing parenthesis.
    let close = bytes.iter().rposition(|byte| *byte == b')')?;
    Some(
        std::str::from_utf8(&bytes[close + 1..])
            .ok()?
            .split_whitespace(),
    )
}

fn state_is_live(state: &str) -> bool {
    !matches!(state, "Z" | "X" | "x")
}

pub(crate) fn pid_is_alive(pid: u32) -> bool {
    let entry = PathBuf::from(format!("/proc/{pid}"));
    if let Some(alive) = fs::read(entry.join("stat"))
        .ok()
        .and_then(|bytes| proc_stat_fields(&bytes)?.next().map(state_is_live))
    {
        return alive;
    }
    // Failure to inspect a state is not proof of death. Treat permission
    // errors and a missing proc mount as unknown/live instead of clearing the
    // marker. Only a missing PID in a mounted proc is an ordinary exit.
    match entry.symlink_metadata() {
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            Path::new("/proc/self/stat").symlink_metadata().is_err()
        }
        _ => true,
    }
}

fn stat_group(bytes: &[u8]) -> Option<(i32, bool)> {
    let mut fields = proc_stat_fields(bytes)?;
    let state = fields.next()?;
    let _parent = fields.next()?;
    let group = fields.next()?.parse().ok()?;
    Some((group, state_is_live(state)))
}

fn group_exists(group: i32) -> bool {
    unsafe extern "C" {
        fn kill(pid: i32, signal: i32) -> i32;
    }
    const ESRCH: i32 = 3;
    // A positive group from the spawned child makes the negative identifier
    // a group selector. Signal zero only queries existence; no signal is sent.
    let result = unsafe { kill(-group, 0) };
    result == 0 || io::Error::last_os_error().raw_os_error() != Some(ESRCH)
}

fn group_has_live_processes(group: i32) -> bool {
    if !group_exists(group) {
        return false;
    }
    let Ok(entries) = fs::read_dir("/proc") else {
        return true;
    };
    let mut saw_group = false;
    let mut incomplete = false;
    for entry in entries {
        let Ok(entry) = entry else {
            incomplete = true;
            continue;
        };
        if entry.file_name().to_string_lossy().parse::<u32>().is_err() {
            continue;
        }
        match fs::read(entry.path().join("stat")) {
            Ok(contents) => match stat_group(&contents) {
                Some((member_group, live)) if member_group == group => {
                    if live {
                        return true;
                    }
                    saw_group = true;
                }
                Some(_) => {}
                None => incomplete = true,
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(_) => incomplete = true,
        }
    }
    // An orphan zombie cannot touch the profile. Only accept a zombie-only
    // result when the scan could actually observe the group and was complete.
    if saw_group && !incomplete {
        return false;
    }
    group_exists(group)
}

pub(crate) fn wait_for_desktop_group(leader: u32) {
    let Ok(group) = i32::try_from(leader) else {
        return;
    };
    if group > 0 {
        while group_has_live_processes(group) {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stopped_or_blocked_processes_still_own_their_resources() {
        for state in ["R", "S", "D", "T", "t", "I", "unknown"] {
            assert!(state_is_live(state), "state {state} must remain protected");
        }
        for state in ["Z", "X", "x"] {
            assert!(!state_is_live(state), "state {state} has already exited");
        }
    }

    #[test]
    fn proc_group_parser_handles_complex_process_names_and_ignores_zombies() {
        assert_eq!(
            stat_group(b"123 (app ) with \xff) S 1 123 100"),
            Some((123, true))
        );
        assert_eq!(
            stat_group(b"456 (finished) Z 1 123 100"),
            Some((123, false))
        );
        assert_eq!(stat_group(b"456 (broken)"), None);
    }
}
