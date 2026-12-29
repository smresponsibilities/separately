use crate::{invalid, store_lock, Failure};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

fn exists(path: &Path) -> Failure {
    invalid(
        "probe output",
        0,
        format!(
            "{} already exists; choose a new output file",
            path.display()
        ),
    )
}

fn io_failure(error: io::Error) -> Failure {
    Failure::PartialSetupRolledBack {
        step: "probe output".into(),
        source: error.to_string(),
    }
}

fn checked_output(path: &Path) -> Result<PathBuf, Failure> {
    let path = std::path::absolute(path).map_err(io_failure)?;
    if path.file_name().is_none() {
        return Err(invalid("probe output", 0, "expected an output filename"));
    }
    match fs::symlink_metadata(&path) {
        Ok(_) => Err(exists(&path)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(path),
        Err(error) => Err(io_failure(error)),
    }
}

fn output_identity(path: &Path) -> PathBuf {
    let Some(parent) = path.parent() else {
        return path.to_path_buf();
    };
    let Some(name) = path.file_name() else {
        return path.to_path_buf();
    };
    fs::canonicalize(parent).map_or_else(|_| path.to_path_buf(), |parent| parent.join(name))
}

/// Fast preflight before a real application is started. The writer must
/// still enforce exclusive publication because the destination can change.
pub fn check_probe_outputs(recipe: Option<&Path>, report: Option<&Path>) -> Result<(), Failure> {
    let recipe = recipe.map(checked_output).transpose()?;
    let report = report.map(checked_output).transpose()?;
    if let (Some(recipe), Some(report)) = (recipe, report) {
        let recipe = output_identity(&recipe);
        let report = output_identity(&report);
        #[cfg(windows)]
        let same = recipe.as_os_str().eq_ignore_ascii_case(report.as_os_str());
        #[cfg(not(windows))]
        let same = recipe == report;
        if same {
            return Err(invalid(
                "probe output",
                0,
                "recipe and report must use different output files",
            ));
        }
    }
    Ok(())
}

/// Stage a complete private file and publish it without replacing anything
/// already at the destination (including a file created during verification).
pub(super) fn publish_new(path: &Path, contents: &[u8]) -> Result<(), Failure> {
    let path = checked_output(path)?;
    let parent = path.parent().ok_or_else(|| {
        invalid(
            "probe output",
            0,
            "expected an output file with a parent directory",
        )
    })?;
    fs::create_dir_all(parent).map_err(io_failure)?;
    let staged = store_lock::stage_file(parent, "probe-output", contents).map_err(io_failure)?;
    let published = fs::hard_link(&staged, &path);
    let _ = fs::remove_file(&staged);
    published.map_err(|error| {
        if error.kind() == io::ErrorKind::AlreadyExists {
            exists(&path)
        } else {
            io_failure(error)
        }
    })
}
