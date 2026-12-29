use crate::config_unlink::{inspect, redirected, refuse, regular_identity, FileIdentity};
use crate::{pid_alive, store_lock, Failure};
use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

const MAX_BYTES: u64 = 512;

fn err(e: io::Error) -> Failure {
    Failure::PartialSetupRolledBack {
        step: "runtime marker".into(),
        source: e.to_string(),
    }
}

#[derive(Debug, PartialEq, Eq)]
struct Record {
    id: FileIdentity,
    raw: String,
    pids: Vec<u32>,
}

impl Record {
    fn read(base: &Path, path: &Path) -> Result<Option<Self>, Failure> {
        let Some(md) = inspect(base, path)? else {
            return Ok(None);
        };
        if !md.is_file() || redirected(&md) || md.len() > MAX_BYTES {
            return Err(refuse(
                path,
                "runtime marker is redirected or not a recognized regular file",
            ));
        }
        let id = regular_identity(path)
            .ok_or_else(|| refuse(path, "cannot verify the runtime marker identity"))?;
        let file = fs::File::open(path).map_err(err)?;
        let opened = opened_identity(&file)?;
        if opened != Some(id) {
            return Err(refuse(
                path,
                "runtime marker identity changed before reading",
            ));
        }
        let mut bytes = Vec::new();
        file.take(MAX_BYTES + 1)
            .read_to_end(&mut bytes)
            .map_err(err)?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(refuse(path, "runtime marker grew while reading"));
        }
        let raw = String::from_utf8(bytes)
            .map_err(|_| refuse(path, "runtime marker is not recognized"))?;
        let pids = raw
            .lines()
            .map(|line| {
                pid(line).ok_or_else(|| {
                    refuse(
                        path,
                        "unrecognized runtime marker; move it aside without editing it",
                    )
                })
            })
            .collect::<Result<Vec<_>, _>>()?;
        if pids.is_empty() {
            return Err(refuse(
                path,
                "empty runtime marker; move it aside without editing it",
            ));
        }
        Ok(Some(Self { id, raw, pids }))
    }

    fn live(&self) -> Vec<u32> {
        let mut live: Vec<_> = self
            .pids
            .iter()
            .copied()
            .filter(|&pid| pid_alive(pid))
            .collect();
        live.sort_unstable();
        live.dedup();
        live
    }

    fn unlink_if_identical(&self, base: &Path, path: &Path) -> Result<(), Failure> {
        if Self::read(base, path)?.as_ref() != Some(self) {
            return Err(refuse(path, "runtime marker changed; leaving it in place"));
        }
        fs::remove_file(path).map_err(err)
    }
}

pub(crate) fn opened_identity(file: &fs::File) -> Result<Option<FileIdentity>, Failure> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let md = file.metadata().map_err(err)?;
        Ok(md.is_file().then_some((md.dev(), md.ino(), 0)))
    }
    #[cfg(windows)]
    {
        Ok(crate::config_unlink::windows_file_identity(file))
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = file;
        Ok(None)
    }
}

fn pid(line: &str) -> Option<u32> {
    line.trim().parse().ok().filter(|&v| v != 0)
}

pub(crate) struct OwnedMarker {
    base: PathBuf,
    path: PathBuf,
    record: Record,
    // Keep the old file's identity reserved through cleanup, even if an
    // independent process removes the path and writes the same numeric PID.
    _identity_handle: fs::File,
}

impl OwnedMarker {
    pub(crate) fn publish(base: &Path, dir: &Path, pid: u32) -> Result<Self, Failure> {
        if pid == 0 {
            return Err(refuse(dir, "invalid runtime PID"));
        }
        let base = fs::canonicalize(base).map_err(err)?;
        // Preserve the relative managed path when the store itself was
        // explicitly selected through a real alias; never canonicalize the
        // profile path, which could follow a redirected child.
        let profiles = base.join("profiles");
        let profile = dir
            .file_name()
            .ok_or_else(|| refuse(dir, "missing profile name"))?;
        let app = dir
            .parent()
            .and_then(Path::file_name)
            .ok_or_else(|| refuse(dir, "missing application name"))?;
        let dir = profiles.join(app).join(profile);
        let path = dir.join("lock");
        let old = Record::read(&base, &path)?;
        let Some(dir_metadata) = inspect(&base, &dir)? else {
            return Err(refuse(&dir, "profile directory is missing"));
        };
        if !dir_metadata.is_dir() || redirected(&dir_metadata) {
            return Err(refuse(&dir, "profile directory is redirected"));
        }
        if let Some(old) = old {
            let pids = old.live();
            if !pids.is_empty() {
                return Err(Failure::ProfileLocked { profile: dir, pids });
            }
            // Remove just this stale, recognized name, not its target or bytes.
            old.unlink_if_identical(&base, &path)?;
        }
        // Preserve the exact historical PID-only on-disk format (used by
        // native readiness checks and older clients).
        let raw = format!("{pid}\n");
        let staged = store_lock::stage_file(&dir, "runtime-marker", raw.as_bytes()).map_err(err)?;
        let result = (|| {
            let identity_handle = fs::File::open(&staged).map_err(err)?;
            let id = opened_identity(&identity_handle)?
                .ok_or_else(|| refuse(&staged, "cannot verify new runtime marker"))?;
            if regular_identity(&staged) != Some(id) {
                return Err(refuse(&staged, "staged runtime marker identity changed"));
            }
            // Publish a complete record without replacing a path that became
            // occupied, and without ever writing through an existing path.
            fs::hard_link(&staged, &path).map_err(err)?;
            let record = Record {
                id,
                raw,
                pids: vec![pid],
            };
            if Record::read(&base, &path)?.as_ref() != Some(&record) {
                return Err(refuse(&path, "runtime marker changed after publication"));
            }
            Ok(Self {
                base,
                path,
                record,
                _identity_handle: identity_handle,
            })
        })();
        let _ = fs::remove_file(staged);
        result
    }

    pub(crate) fn release(&self) -> Result<(), Failure> {
        self.record.unlink_if_identical(&self.base, &self.path)
    }
}

pub(crate) fn live_pids(base: &Path, dir: &Path) -> Result<Vec<u32>, Failure> {
    Ok(Record::read(base, &dir.join("lock"))?
        .map(|read| read.live())
        .unwrap_or_default())
}

pub(crate) fn remove_for_pid(base: &Path, dir: &Path, pid: u32) -> Result<(), Failure> {
    let path = dir.join("lock");
    if let Some(record) = Record::read(base, &path)? {
        if record.pids != [pid] {
            return Err(refuse(&path, "runtime marker belongs to another process"));
        }
        record.unlink_if_identical(base, &path)?;
    }
    Ok(())
}
