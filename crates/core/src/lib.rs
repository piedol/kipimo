//! What every Kipimo crate shares: the user's home folder, reading folders in bulk and sizing
//! them, moving things to the Trash and emptying it.

pub mod empty;
pub mod files;
pub mod size;
pub mod spotlight;
pub mod trash;

use std::ffi::{CStr, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// Development builds only: `KIPIMO_FAKE_HOME` / `KIPIMO_FAKE_ROOT` stand in for the home
/// folder and `/`, so the app can be exercised on a synthetic Mac (a throwaway disk image).
/// Release builds ignore them.
pub fn fake_home() -> Option<PathBuf> {
    dev_var("KIPIMO_FAKE_HOME")
}

/// See [`fake_home`].
pub fn fake_root() -> Option<PathBuf> {
    dev_var("KIPIMO_FAKE_ROOT")
}

fn dev_var(name: &str) -> Option<PathBuf> {
    if cfg!(debug_assertions) {
        std::env::var_os(name)
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    } else {
        None
    }
}

/// The user's home folder: the password database's answer, which a changed `$HOME` can't
/// mislead, else `$HOME`.
pub fn home_dir() -> Option<PathBuf> {
    if let Some(home) = fake_home() {
        return Some(home);
    }
    // SAFETY: getpwuid_r with a caller-owned buffer; the result is copied out before it goes.
    let recorded = unsafe {
        let mut pwd: libc::passwd = std::mem::zeroed();
        let mut result: *mut libc::passwd = std::ptr::null_mut();
        let mut buf = vec![0 as libc::c_char; 4096];
        let rc = libc::getpwuid_r(
            libc::getuid(),
            &mut pwd,
            buf.as_mut_ptr(),
            buf.len(),
            &mut result,
        );
        (rc == 0 && !result.is_null() && !pwd.pw_dir.is_null())
            .then(|| PathBuf::from(OsStr::from_bytes(CStr::from_ptr(pwd.pw_dir).to_bytes())))
    };
    recorded.or_else(|| {
        std::env::var_os("HOME")
            .filter(|h| !h.is_empty())
            .map(PathBuf::from)
    })
}

/// The outermost app bundle `path` is in, if any: a helper belongs to the app that ships it.
pub fn enclosing_app(path: &Path) -> Option<PathBuf> {
    let is_app = |p: &&Path| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("app"));
    path.ancestors()
        .filter(is_app)
        .last()
        .map(Path::to_path_buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_helper_belongs_to_its_app() {
        let app = |p: &str| enclosing_app(Path::new(p));
        assert_eq!(
            app("/Applications/zoom.us.app/Contents/Library/ZoomUpdater.app/Contents/MacOS/x"),
            Some(PathBuf::from("/Applications/zoom.us.app"))
        );
        assert_eq!(app("/opt/homebrew/bin/node"), None);
    }
}
