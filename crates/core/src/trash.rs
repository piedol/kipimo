//! Moving things to the Trash.
//!
//! [`SystemTrash`] uses `-[NSFileManager trashItemAtURL:resultingItemURL:error:]`, the call
//! Apple's own `/usr/bin/trash` uses. It writes Finder's "Put Back" records (`ptbL`/`ptbN` in
//! the Trash folder's `.DS_Store`), needs no permission to control Finder and never deletes
//! anything. Checked on macOS 26.6 on a scratch disk image. It moves the item at the path
//! itself, so a symbolic link moves as a link and its target is never touched.

use std::path::{Path, PathBuf};

use objc2::rc::{Retained, autoreleasepool};
use objc2_foundation::{NSFileManager, NSURL};

/// Why a move to the Trash failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrashError {
    /// macOS refused: this user may not write there, or (for an app) App Management is off.
    PermissionDenied(String),
    /// The item is gone.
    NotFound,
    Other(String),
}

impl std::fmt::Display for TrashError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            TrashError::PermissionDenied(m) | TrashError::Other(m) => f.write_str(m),
            TrashError::NotFound => f.write_str("it no longer exists"),
        }
    }
}

/// Moves one item to the Trash and returns where it landed (if known). Tests use their own.
pub trait Trasher: Send + Sync {
    fn trash(&self, path: &Path) -> Result<Option<PathBuf>, TrashError>;
}

/// The real Trash.
pub struct SystemTrash;

impl Trasher for SystemTrash {
    fn trash(&self, path: &Path) -> Result<Option<PathBuf>, TrashError> {
        autoreleasepool(|_| {
            let url =
                NSURL::from_file_path(path).ok_or_else(|| TrashError::Other("bad path".into()))?;
            let mut landed: Option<Retained<NSURL>> = None;
            NSFileManager::defaultManager()
                .trashItemAtURL_resultingItemURL_error(&url, Some(&mut landed))
                .map_err(|err| {
                    let message = err.localizedDescription().to_string();
                    const EACCES: isize = libc::EACCES as isize;
                    const EPERM: isize = libc::EPERM as isize;
                    match err.code() {
                        // NSFileNoSuchFileError
                        4 => TrashError::NotFound,
                        // NSFileReadNoPermissionError, NSFileWriteNoPermissionError
                        257 | 513 | EACCES | EPERM => TrashError::PermissionDenied(message),
                        code => TrashError::Other(format!("{message} (code {code})")),
                    }
                })?;
            Ok(landed.and_then(|u| u.to_file_path()))
        })
    }
}

/// Refuses every move, so nothing can reach the real Trash by accident.
pub struct NoTrash;

impl Trasher for NoTrash {
    fn trash(&self, _path: &Path) -> Result<Option<PathBuf>, TrashError> {
        Err(TrashError::Other("no Trash configured".into()))
    }
}

/// For tests: a Trash that is a folder of the test's own, and a record of what went there.
#[doc(hidden)]
pub struct FolderTrash {
    pub dir: PathBuf,
    moved: std::sync::Mutex<Vec<PathBuf>>,
}

impl FolderTrash {
    pub fn new(dir: PathBuf) -> FolderTrash {
        std::fs::create_dir_all(&dir).unwrap();
        FolderTrash {
            dir,
            moved: Default::default(),
        }
    }

    pub fn moved(&self) -> Vec<PathBuf> {
        self.moved.lock().unwrap().clone()
    }
}

impl Trasher for FolderTrash {
    fn trash(&self, path: &Path) -> Result<Option<PathBuf>, TrashError> {
        let mut moved = self.moved.lock().unwrap();
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let mut landed = self.dir.join(&*name);
        if landed.symlink_metadata().is_ok() {
            landed = self.dir.join(format!("{name} {}", moved.len()));
        }
        std::fs::rename(path, &landed).map_err(|e| match e.kind() {
            std::io::ErrorKind::PermissionDenied => TrashError::PermissionDenied(e.to_string()),
            std::io::ErrorKind::NotFound => TrashError::NotFound,
            _ => TrashError::Other(e.to_string()),
        })?;
        moved.push(path.to_path_buf());
        Ok(Some(landed))
    }
}
