use crate::{store_lock, Failure};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub(crate) fn refuse(path: &Path, reason: &str) -> Failure {
    Failure::IsolationBreachRisk {
        path: path.to_path_buf(),
        why: reason.into(),
    }
}

fn unlink_error(e: io::Error) -> Failure {
    Failure::PartialSetupRolledBack {
        step: "unlink".into(),
        source: e.to_string(),
    }
}

pub(crate) fn redirected(md: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Include junctions and unknown reparse-point types, not just symlinks.
        md.file_attributes() & 0x400 != 0
    }
    #[cfg(not(windows))]
    {
        md.is_symlink()
    }
}

pub(crate) type FileIdentity = (u64, u64, u64);

#[cfg(unix)]
pub(crate) fn regular_identity(path: &Path) -> Option<FileIdentity> {
    use std::os::unix::fs::MetadataExt;
    let md = fs::symlink_metadata(path).ok()?;
    md.is_file().then_some((md.dev(), md.ino(), 0))
}

#[cfg(windows)]
pub(crate) fn regular_identity(path: &Path) -> Option<FileIdentity> {
    use std::os::windows::fs::OpenOptionsExt;
    use windows::Win32::Storage::FileSystem::FILE_FLAG_OPEN_REPARSE_POINT;
    let file = fs::OpenOptions::new()
        .access_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
        .ok()?;
    let md = file.metadata().ok()?;
    if !md.is_file() || redirected(&md) {
        return None;
    }
    windows_file_identity(&file)
}

#[cfg(windows)]
pub(crate) fn windows_file_identity(file: &fs::File) -> Option<FileIdentity> {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::Storage::FileSystem::{
        FileIdInfo, GetFileInformationByHandleEx, FILE_ID_INFO,
    };
    let mut info = FILE_ID_INFO::default();
    // SAFETY: the live File owns the handle; info has the exact FileIdInfo layout.
    unsafe {
        GetFileInformationByHandleEx(
            HANDLE(file.as_raw_handle()),
            FileIdInfo,
            (&mut info as *mut FILE_ID_INFO).cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    }
    .ok()?;
    let bytes = info.FileId.Identifier;
    (bytes != [0; 16]).then(|| {
        (
            info.VolumeSerialNumber,
            u64::from_le_bytes(bytes[..8].try_into().expect("eight bytes")),
            u64::from_le_bytes(bytes[8..].try_into().expect("eight bytes")),
        )
    })
}

#[cfg(not(any(unix, windows)))]
pub(crate) fn regular_identity(_path: &Path) -> Option<FileIdentity> {
    None
}

pub(crate) fn same_regular_file(a: &Path, b: &Path) -> bool {
    regular_identity(a).is_some_and(|id| regular_identity(b) == Some(id))
}

// Windows read_link can return a DOS or UNC presentation path for an
// absolute link whose registered source was returned by canonicalize as a
// verbatim path. Compare namespace spelling without following the link.
pub(crate) fn same_link_destination(actual: &Path, expected: &Path) -> bool {
    if actual == expected {
        return true;
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        let mut a = actual.components();
        let mut b = expected.components();
        let prefix = match (a.next(), b.next()) {
            (Some(Component::Prefix(a)), Some(Component::Prefix(b))) => {
                match (a.kind(), b.kind()) {
                    (
                        Prefix::Disk(x) | Prefix::VerbatimDisk(x),
                        Prefix::Disk(y) | Prefix::VerbatimDisk(y),
                    ) => x.eq_ignore_ascii_case(&y),
                    (
                        Prefix::UNC(x, a) | Prefix::VerbatimUNC(x, a),
                        Prefix::UNC(y, b) | Prefix::VerbatimUNC(y, b),
                    ) => x == y && a == b,
                    _ => false,
                }
            }
            _ => false,
        };
        // Never widen equivalence to relative paths, device namespaces, or
        // path normalization through parent/current-directory components.
        prefix
            && a.next() == Some(Component::RootDir)
            && b.next() == Some(Component::RootDir)
            && a.clone().all(|part| matches!(part, Component::Normal(_)))
            && a.eq(b)
    }
    #[cfg(not(windows))]
    {
        false
    }
}

// Check every parent from the selected store, never using a redirected profile
// data directory or intermediate directory to reach a registered leaf.
pub(crate) fn inspect(base: &Path, target: &Path) -> Result<Option<fs::Metadata>, Failure> {
    let rel = target
        .strip_prefix(base)
        .map_err(|_| refuse(target, "outside the active store"))?;
    let mut components = rel.components().peekable();
    let mut current = base.to_path_buf();
    while let Some(part) = components.next() {
        current.push(part);
        let md = match fs::symlink_metadata(&current) {
            Ok(md) => md,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => {
                return Err(Failure::PartialSetupRolledBack {
                    step: "inspect managed config path".into(),
                    source: e.to_string(),
                })
            }
        };
        if components.peek().is_none() {
            return Ok(Some(md));
        }
        if redirected(&md) || !md.is_dir() {
            return Err(refuse(&current, "parent is redirected or not a directory"));
        }
    }
    Err(refuse(target, "not a file inside the store"))
}

pub(crate) fn present_owned(
    base: &Path,
    target: &Path,
    source: &Path,
    copy: bool,
) -> Result<bool, Failure> {
    let Some(md) = inspect(base, target)? else {
        return Ok(false);
    };
    let owned = if md.is_symlink() {
        same_link_destination(&fs::read_link(target).map_err(unlink_error)?, source)
    } else {
        md.is_file() && !redirected(&md) && same_regular_file(target, source)
    };
    if !owned {
        return Err(refuse(
            target,
            "no longer matches the registered shared file",
        ));
    }
    if copy && !fs::metadata(target).map_err(unlink_error)?.is_file() {
        return Err(refuse(target, "--copy requires a regular shared file"));
    }
    Ok(true)
}

pub(crate) fn scratch_dir(parent: &Path, action: &str) -> io::Result<PathBuf> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let builder = fs::DirBuilder::new();
    #[cfg(unix)]
    let builder = {
        use std::os::unix::fs::DirBuilderExt;
        let mut builder = builder;
        builder.mode(0o700);
        builder
    };
    for _ in 0..128 {
        let path = parent.join(format!(
            ".separately-{action}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        match builder.create(&path) {
            Ok(()) => return Ok(path),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => (),
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::other(
        "cannot reserve a private config staging directory",
    ))
}

pub(crate) fn remove_leaf(path: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::fs::FileTypeExt;
        if fs::symlink_metadata(path)?.file_type().is_symlink_dir() {
            return fs::remove_dir(path);
        }
    }
    fs::remove_file(path)
}

pub(crate) struct Edit {
    target: PathBuf,
    source: PathBuf,
    scratch: Option<PathBuf>,
    staged_copy: Option<PathBuf>,
    moved: bool,
    copied: bool,
}

impl Edit {
    pub(crate) fn new(target: PathBuf, source: PathBuf) -> Self {
        Self {
            target,
            source,
            scratch: None,
            staged_copy: None,
            moved: false,
            copied: false,
        }
    }

    fn prepare(&mut self, copy: bool) -> Result<(), Failure> {
        let parent = self.target.parent().expect("validated file inside store");
        let path = scratch_dir(parent, "unlink").map_err(unlink_error)?;
        self.scratch = Some(path.clone());
        if copy {
            // The staging directory is exclusively ours; the staged copy is
            // published without overwriting any unexpected leaf.
            let name = store_lock::stage_file(&path, "copy", &[]).map_err(unlink_error)?;
            self.staged_copy = Some(name.clone());
            let mut input = fs::File::open(&self.target).map_err(unlink_error)?;
            let mut output = fs::OpenOptions::new()
                .write(true)
                .open(name)
                .map_err(unlink_error)?;
            io::copy(&mut input, &mut output).map_err(unlink_error)?;
            output.sync_all().map_err(unlink_error)?;
        }
        Ok(())
    }

    fn stage_old(&mut self) -> Result<(), Failure> {
        let before = self
            .scratch
            .as_ref()
            .expect("prepared edit")
            .join("previous");
        fs::rename(&self.target, before).map_err(unlink_error)?;
        self.moved = true;
        if let Some(copy) = &self.staged_copy {
            fs::hard_link(copy, &self.target).map_err(unlink_error)?;
            self.copied = true;
        }
        Ok(())
    }

    fn restore(&mut self) -> io::Result<()> {
        if self.copied {
            if !same_regular_file(
                &self.target,
                self.staged_copy.as_ref().expect("staged copy"),
            ) {
                return Err(io::Error::other("profile file was replaced during unlink"));
            }
            fs::remove_file(&self.target)?;
        }
        if self.moved {
            match fs::symlink_metadata(&self.target) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => (),
                Err(e) => return Err(e),
                Ok(_) => return Err(io::Error::other("profile path was recreated during unlink")),
            }
            let before = self
                .scratch
                .as_ref()
                .expect("prepared edit")
                .join("previous");
            fs::rename(before, &self.target)?;
            self.moved = false;
        }
        Ok(())
    }

    fn cleanup(&self) -> io::Result<()> {
        let Some(scratch) = &self.scratch else {
            return Ok(());
        };
        if self.moved {
            // Owned leaves are only symlinks or confirmed hardlinks. Never
            // recursively remove a path moved from profile data.
            let previous = scratch.join("previous");
            remove_leaf(&previous)?;
        }
        if let Some(copy) = &self.staged_copy {
            fs::remove_file(copy)?;
        }
        fs::remove_dir(scratch)
    }
}

pub(crate) fn apply(
    base: &Path,
    edits: &mut [Edit],
    copy: bool,
    save: impl FnOnce() -> Result<(), Failure>,
) -> Result<(), Failure> {
    let result = (|| {
        for edit in edits.iter_mut() {
            if !present_owned(base, &edit.target, &edit.source, copy)? {
                return Err(refuse(&edit.target, "shared path changed before staging"));
            }
            edit.prepare(copy)?;
        }
        for edit in edits.iter_mut() {
            if !present_owned(base, &edit.target, &edit.source, copy)? {
                return Err(refuse(&edit.target, "shared path changed before unlink"));
            }
            edit.stage_old()?;
        }
        save()
    })();
    let committed = result.is_ok();
    let mut errors = Vec::new();
    for edit in edits.iter_mut().rev() {
        let cleanup = if committed { Ok(()) } else { edit.restore() }.and_then(|()| edit.cleanup());
        if let Err(e) = cleanup {
            if let Some(dir) = &edit.scratch {
                errors.push(format!("{}: {e}", dir.display()));
            }
        }
    }
    if !errors.is_empty() {
        let state = if committed {
            "catalog saved"
        } else {
            "catalog unchanged"
        };
        return Err(unlink_error(io::Error::other(format!(
            "{state}; staged unlink files may need recovery: {}",
            errors.join("; ")
        ))));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restores_every_link_if_the_catalog_write_fails() {
        let lab =
            std::env::temp_dir().join(format!("separately-unlink-rollback-{}", std::process::id()));
        fs::create_dir(&lab).unwrap();
        let mut edits = Vec::new();
        for label in ["a", "b"] {
            let source = lab.join(format!("{label}-source"));
            let target = lab.join(format!("{label}-target"));
            fs::write(&source, label).unwrap();
            fs::hard_link(&source, &target).unwrap();
            edits.push(Edit::new(target, source));
        }
        let result = apply(&lab, &mut edits, true, || {
            for label in ["a", "b"] {
                assert!(!same_regular_file(
                    &lab.join(format!("{label}-target")),
                    &lab.join(format!("{label}-source"))
                ));
            }
            Err(unlink_error(io::Error::other(
                "synthetic catalog write failure",
            )))
        });
        assert!(result.is_err());
        for edit in edits {
            assert!(same_regular_file(&edit.target, &edit.source));
        }
        assert_eq!(fs::read_dir(&lab).unwrap().count(), 4);
        fs::remove_dir_all(lab).unwrap();
    }
}

#[cfg(all(test, windows))]
#[test]
fn registered_windows_symlink_compares_exact_dos_or_unc_spelling_without_resolving() {
    assert!(same_link_destination(
        Path::new(r"C:\shared\file.json"),
        Path::new(r"\\?\C:\shared\file.json")
    ));
    assert!(same_link_destination(
        Path::new(r"\\host\share\file.json"),
        Path::new(r"\\?\UNC\host\share\file.json")
    ));
    assert!(!same_link_destination(
        Path::new(r"C:\shared\unrelated.json"),
        Path::new(r"\\?\C:\shared\file.json")
    ));
    assert!(!same_link_destination(
        Path::new(r"C:shared\file.json"),
        Path::new(r"\\?\C:\shared\file.json")
    ));
    assert!(!same_link_destination(
        Path::new(r"\\.\C:\shared\file.json"),
        Path::new(r"\\?\C:\shared\file.json")
    ));
}
