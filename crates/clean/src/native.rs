//! Thin wrappers over the macOS APIs this crate needs: libproc (running apps), Foundation (Trash) and libc.

use std::ffi::{CStr, CString, c_void};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use objc2::rc::Retained;
use objc2_foundation::NSString;

use crate::plist::{self, Plist};

type CFTypeRef = *const c_void;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: CFTypeRef);
}

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn LSCopyApplicationURLsForBundleIdentifier(id: CFTypeRef, error: *mut CFTypeRef) -> CFTypeRef;
}

/// What a bundle's code signature declares (read from the executable, not validated).
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct SigningInfo {
    /// The developer team ID, if signed with a Developer ID or App Store certificate.
    pub team_id: Option<String>,
    /// True for platform binaries: code that ships as part of macOS.
    pub platform: bool,
    /// App Group identifiers from the `com.apple.security.application-groups` entitlement.
    pub app_groups: Vec<String>,
}

/// A process running from an app bundle.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct RunningApp {
    /// The outermost `.app` bundle the process runs from.
    pub bundle_path: PathBuf,
    pub bundle_id: Option<String>,
    pub name: Option<String>,
    pub executable: Option<String>,
}

/// A running process, for telling whether a cache is in use.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Process {
    pub pid: i32,
    /// The executable's path.
    pub executable: PathBuf,
    /// Its first few arguments (only for this user's processes), so a script run by `node`,
    /// `ruby`, `python` or `java` can be told apart (`npm`, `brew`, `pip`, the Gradle daemon).
    pub args: Vec<String>,
}

impl Process {
    /// The executable's file name.
    pub fn name(&self) -> &str {
        self.executable
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
    }
}

fn all_pids() -> Vec<libc::c_int> {
    // SAFETY: a null buffer asks for the number of pids.
    let n = unsafe { libc::proc_listallpids(std::ptr::null_mut(), 0) };
    if n <= 0 {
        return Vec::new();
    }
    let mut pids = vec![0 as libc::c_int; n as usize + 64];
    let bytes = (pids.len() * std::mem::size_of::<libc::c_int>()) as libc::c_int;
    // SAFETY: the buffer holds `bytes` bytes.
    let n = unsafe { libc::proc_listallpids(pids.as_mut_ptr().cast(), bytes) };
    if n <= 0 {
        return Vec::new();
    }
    pids.truncate(n as usize);
    pids.retain(|&p| p > 0);
    pids
}

fn pid_path(pid: libc::c_int, buf: &mut [u8]) -> Option<PathBuf> {
    // SAFETY: `buf` is PROC_PIDPATHINFO_MAXSIZE bytes.
    let len = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
    (len > 0).then(|| PathBuf::from(std::ffi::OsStr::from_bytes(&buf[..len as usize])))
}

/// Up to `max` arguments after argv[0], from `KERN_PROCARGS2` (empty for other users' processes).
fn pid_args(pid: libc::c_int, max: usize) -> Vec<String> {
    let mut mib = [libc::CTL_KERN, libc::KERN_PROCARGS2, pid];
    let mut size: libc::size_t = 0;
    // SAFETY: sizing call with a null buffer.
    if unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            std::ptr::null_mut(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    } != 0
        || size < 4
    {
        return Vec::new();
    }
    let mut buf = vec![0u8; size];
    // SAFETY: the buffer holds `size` bytes.
    if unsafe {
        libc::sysctl(
            mib.as_mut_ptr(),
            3,
            buf.as_mut_ptr().cast(),
            &mut size,
            std::ptr::null_mut(),
            0,
        )
    } != 0
    {
        return Vec::new();
    }
    buf.truncate(size);
    // The process may have changed between the two calls.
    if buf.len() < 4 {
        return Vec::new();
    }
    // Layout: argc (i32), the exec path, NUL padding, then argc NUL-terminated arguments.
    let argc = i32::from_ne_bytes([buf[0], buf[1], buf[2], buf[3]]).max(0) as usize;
    let mut rest = &buf[4..];
    let skip = rest.iter().position(|&b| b == 0).unwrap_or(rest.len());
    rest = &rest[skip..];
    let start = rest.iter().position(|&b| b != 0).unwrap_or(rest.len());
    rest = &rest[start..];
    rest.split(|&b| b == 0)
        .take(argc)
        .skip(1)
        .take(max)
        .map(|a| String::from_utf8_lossy(a).into_owned())
        .collect()
}

/// Every running process but this one, through libproc and `sysctl` (no `ps`).
pub(crate) fn processes() -> Vec<Process> {
    let me = std::process::id() as libc::c_int;
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    all_pids()
        .into_iter()
        .filter(|&pid| pid != me)
        .filter_map(|pid| {
            Some(Process {
                pid,
                executable: pid_path(pid, &mut buf)?,
                args: pid_args(pid, 4),
            })
        })
        .collect()
}

/// Lists the app bundles that have a running process, through `proc_listallpids` and
/// `proc_pidpath` (libproc). Helper apps nested in a bundle count as their outer app.
pub(crate) fn running_apps() -> Vec<RunningApp> {
    let mut bundles: Vec<PathBuf> = Vec::new();
    let mut buf = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    for pid in all_pids() {
        let Some(path) = pid_path(pid, &mut buf) else {
            continue;
        };
        if let Some(bundle) = kipimo_core::enclosing_app(&path)
            && !bundles.contains(&bundle)
        {
            bundles.push(bundle);
        }
    }
    bundles
        .into_iter()
        .map(|bundle_path| {
            let info = crate::apps::BundleInfo::read(&bundle_path);
            RunningApp {
                bundle_id: info.as_ref().and_then(|i| i.bundle_id.clone()),
                name: info.as_ref().map(|i| i.name.clone()),
                executable: info.as_ref().and_then(|i| i.executable.clone()),
                bundle_path,
            }
        })
        .collect()
}

/// Whether Launch Services knows an app with this bundle ID, on any drive.
pub(crate) fn app_known(bundle_id: &str) -> bool {
    let id = NSString::from_str(bundle_id);
    // SAFETY: NSString is toll-free bridged with CFString; no error is asked for. The result is
    // null when there is no such app, else an array to release.
    unsafe {
        let apps = LSCopyApplicationURLsForBundleIdentifier(
            Retained::as_ptr(&id).cast(),
            std::ptr::null_mut(),
        );
        if apps.is_null() {
            return false;
        }
        CFRelease(apps);
    }
    true
}

/// `kern.osversion`, the macOS build (for example `25G83`).
pub(crate) fn os_build() -> Option<String> {
    let name = CString::new("kern.osversion").ok()?;
    let mut buf = [0u8; 64];
    let mut len = buf.len();
    // SAFETY: sysctlbyname into a fixed buffer.
    let rc = unsafe {
        libc::sysctlbyname(
            name.as_ptr(),
            buf.as_mut_ptr().cast(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 || len == 0 {
        return None;
    }
    let s = CStr::from_bytes_until_nul(&buf[..len]).ok()?;
    Some(s.to_string_lossy().into_owned())
}

/// True if the path lives on a read-only volume (the sealed system volume, a mounted image).
pub(crate) fn on_read_only_volume(path: &Path) -> bool {
    let Ok(c) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: statfs into a zeroed buffer.
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(c.as_ptr(), &mut st) } != 0 {
        return false;
    }
    st.f_flags & libc::MNT_RDONLY as u32 != 0
}

/// `access(path, W_OK)`: can this user modify the item (or add/remove entries in the folder)?
pub(crate) fn writable(path: &Path) -> bool {
    let Ok(c) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: plain access(2).
    unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
}

/// Reads `Contents/Info.plist`-style metadata helpers used by several modules.
pub(crate) fn read_info_plist(bundle: &Path) -> Option<Plist> {
    plist::read(&bundle.join("Contents/Info.plist"))
        .or_else(|| plist::read(&bundle.join("Info.plist")))
        .or_else(|| plist::read(&bundle.join("WrappedBundle/Info.plist")))
}
