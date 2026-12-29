//! Mounted volumes with their free space (including what macOS can purge), and
//! the size of the Trash.

use std::ffi::c_void;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2_core_foundation::{CFDictionary, CFRetained, CFType};
use objc2_foundation::{
    NSArray, NSNumber, NSString, NSURL, NSURLResourceKey,
    NSURLVolumeAvailableCapacityForImportantUsageKey, NSURLVolumeAvailableCapacityKey,
    NSURLVolumeIsEjectableKey, NSURLVolumeIsInternalKey, NSURLVolumeIsRemovableKey,
    NSURLVolumeLocalizedFormatDescriptionKey, NSURLVolumeNameKey, NSURLVolumeTotalCapacityKey,
};
use serde::Serialize;

use kipimo_core::{empty, files::Volume as Mount};

use crate::cf::{self, Dict};
use crate::iokit::IoObject;

#[link(name = "DiskArbitration", kind = "framework")]
unsafe extern "C" {
    fn DASessionCreate(alloc: *const c_void) -> *const c_void;
    fn DADiskCreateFromVolumePath(
        alloc: *const c_void,
        session: *const c_void,
        path: *const c_void,
    ) -> *const c_void;
    fn DADiskCopyDescription(disk: *const c_void) -> *const c_void;
    fn DADiskCopyIOMedia(disk: *const c_void) -> u32;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub enum VolumeKind {
    /// The startup disk or another internal volume.
    Internal,
    /// A USB, Thunderbolt or SD-card drive.
    External,
    /// A mounted disk image (.dmg).
    DiskImage,
    /// A network share.
    Network,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Volume {
    pub name: String,
    pub path: PathBuf,
    pub kind: VolumeKind,
    /// "APFS", "ExFAT", …
    pub format: String,
    pub total: u64,
    /// Free right now.
    pub available: u64,
    /// Free for things you save, counting space macOS frees on demand (purgeable
    /// caches, local snapshots). This is the number Finder and System Settings show.
    pub available_important: u64,
    /// `available_important − available`: what macOS can purge.
    pub purgeable: u64,
    pub is_root: bool,
    pub is_ejectable: bool,
    pub is_removable: bool,
    /// Whether little free space is worth mentioning: not on a Time Machine disk, which fills by
    /// design, nor on one that can't be written to.
    pub can_run_out: bool,
}

impl Volume {
    pub fn used(&self) -> u64 {
        self.total.saturating_sub(self.available_important)
    }
}

/// The resource keys read for each volume.
struct Keys {
    name: &'static NSURLResourceKey,
    total: &'static NSURLResourceKey,
    available: &'static NSURLResourceKey,
    important: &'static NSURLResourceKey,
    internal: &'static NSURLResourceKey,
    removable: &'static NSURLResourceKey,
    ejectable: &'static NSURLResourceKey,
    format: &'static NSURLResourceKey,
}

impl Keys {
    fn get() -> Keys {
        // SAFETY: Foundation's resource-key constants are valid NSStrings for the process lifetime.
        unsafe {
            Keys {
                name: NSURLVolumeNameKey,
                total: NSURLVolumeTotalCapacityKey,
                available: NSURLVolumeAvailableCapacityKey,
                important: NSURLVolumeAvailableCapacityForImportantUsageKey,
                internal: NSURLVolumeIsInternalKey,
                removable: NSURLVolumeIsRemovableKey,
                ejectable: NSURLVolumeIsEjectableKey,
                format: NSURLVolumeLocalizedFormatDescriptionKey,
            }
        }
    }

    fn array(&self) -> Retained<NSArray<NSURLResourceKey>> {
        NSArray::from_slice(&[
            self.name,
            self.total,
            self.available,
            self.important,
            self.internal,
            self.removable,
            self.ejectable,
            self.format,
        ])
    }
}

struct Values(Retained<objc2_foundation::NSDictionary<NSURLResourceKey, AnyObject>>);

impl Values {
    fn get(&self, key: &NSURLResourceKey) -> Option<Retained<AnyObject>> {
        self.0.objectForKey(key)
    }
    fn u64(&self, key: &NSURLResourceKey) -> Option<u64> {
        self.get(key)?
            .downcast::<NSNumber>()
            .ok()
            .map(|n| n.longLongValue().max(0) as u64)
    }
    fn bool(&self, key: &NSURLResourceKey) -> Option<bool> {
        self.get(key)?
            .downcast::<NSNumber>()
            .ok()
            .map(|n| n.boolValue())
    }
    fn string(&self, key: &NSURLResourceKey) -> Option<String> {
        self.get(key)?
            .downcast::<NSString>()
            .ok()
            .map(|s| s.to_string())
    }
}

/// DiskArbitration's description of the disk behind a mounted volume, and the roles APFS gave
/// the volume ("Data", "Backup", …; none for most drives).
fn disk_description(session: *const c_void, url: &NSURL) -> Option<(Dict, Vec<String>)> {
    if session.is_null() {
        return None;
    }
    let url_ptr: *const NSURL = url;
    // SAFETY: NSURL is toll-free bridged with CFURL; results are +1 or null.
    let disk = unsafe {
        cf::owned::<CFType>(DADiskCreateFromVolumePath(
            std::ptr::null(),
            session,
            url_ptr.cast(),
        ))
    }?;
    // SAFETY: `disk` is a valid DADisk; the media object is ours to release, or 0.
    let media = IoObject(unsafe { DADiskCopyIOMedia(cf::ptr(&*disk)) });
    let roles = media.array("Role");
    let roles = roles.iter().filter_map(|r| cf::string(r)).collect();
    // SAFETY: as above; the description is +1 or null.
    let desc = unsafe { cf::owned::<CFDictionary>(DADiskCopyDescription(cf::ptr(&*disk))) };
    Some((Dict(desc?), roles))
}

/// Classify a volume. Pure, so it can be tested without real disks.
pub(crate) fn classify(
    local: bool,
    internal: Option<bool>,
    device_model: Option<&str>,
    device_protocol: Option<&str>,
) -> VolumeKind {
    if !local {
        return VolumeKind::Network;
    }
    if device_model == Some("Disk Image") || device_protocol == Some("Virtual Interface") {
        return VolumeKind::DiskImage;
    }
    match internal {
        Some(false) => VolumeKind::External,
        _ => VolumeKind::Internal,
    }
}

/// Reads one mounted volume.
fn read_volume(mount: &Mount, session: *const c_void) -> Option<Volume> {
    let (path, local) = (mount.mount_point.as_path(), mount.local);
    let k = Keys::get();
    let url = NSURL::fileURLWithPath(&NSString::from_str(path.to_str()?));
    let v = Values(url.resourceValuesForKeys_error(&k.array()).ok()?);
    let (desc, roles) = local
        .then(|| disk_description(session, &url))
        .flatten()
        .unzip();
    // Time Machine marks its APFS volumes; on older disks it keeps a folder of its own.
    let backups = roles.is_some_and(|r: Vec<String>| r.iter().any(|r| r == "Backup"))
        || local && path.join("Backups.backupdb").is_dir();
    let model = desc.as_ref().and_then(|d| d.string("DADeviceModel"));
    let protocol = desc.as_ref().and_then(|d| d.string("DADeviceProtocol"));
    let internal = v
        .bool(k.internal)
        .or_else(|| desc.as_ref().and_then(|d| d.boolean("DADeviceInternal")));
    let available = v.u64(k.available).unwrap_or(0);
    let available_important = v
        .u64(k.important)
        .filter(|&n| n > 0)
        .unwrap_or(available)
        .max(available);
    Some(Volume {
        name: v
            .string(k.name)
            .unwrap_or_else(|| path.display().to_string()),
        kind: classify(local, internal, model.as_deref(), protocol.as_deref()),
        format: v.string(k.format).unwrap_or_default(),
        total: v.u64(k.total).unwrap_or(0),
        available,
        available_important,
        purgeable: available_important - available,
        is_root: path == Path::new("/"),
        is_ejectable: v.bool(k.ejectable).unwrap_or(false),
        is_removable: v.bool(k.removable).unwrap_or(false),
        // The startup disk's system volume is read-only, but its space is everyone's.
        can_run_out: path == Path::new("/") || !mount.read_only && !backups,
        path: path.to_path_buf(),
    })
}

/// The volumes Finder shows that `wanted` accepts, from the kernel's own table: it answers at
/// once even when a network share has stopped responding.
fn read_mounts(wanted: impl Fn(&Mount) -> bool) -> Vec<Volume> {
    // SAFETY: a null allocator means the default one; the session is +1.
    let session: Option<CFRetained<CFType>> =
        unsafe { cf::owned(DASessionCreate(std::ptr::null())) };
    let session = session.as_deref().map(cf::ptr).unwrap_or(std::ptr::null());
    kipimo_core::files::mounts()
        .iter()
        .filter(|m| m.browsable && wanted(m))
        .filter_map(|m| read_volume(m, session))
        .collect()
}

/// Every user-visible mounted volume, network shares included (which can be slow to answer).
pub fn volumes() -> Vec<Volume> {
    read_mounts(|_| true)
}

/// The startup disk alone, so no other drive can hold it up.
pub fn boot_volume() -> Option<Volume> {
    read_mounts(|m| m.mount_point == Path::new("/")).pop()
}

/// Other internal volumes and plugged-in drives, by name. Never touches a network share, and
/// leaves out disk images.
pub fn other_drives() -> Vec<Volume> {
    let mut v = read_mounts(|m| m.local && m.mount_point != Path::new("/"));
    v.retain(|v| matches!(v.kind, VolumeKind::Internal | VolumeKind::External));
    v.sort_by_key(|v| v.name.to_lowercase());
    v
}

/// Free space on the startup volume (important-usage capacity) without
/// enumerating every volume. Cheap enough for a background check.
pub fn boot_free_bytes() -> Option<u64> {
    let k = Keys::get();
    let url = NSURL::fileURLWithPath(&NSString::from_str("/"));
    let v = Values(
        url.resourceValuesForKeys_error(&NSArray::from_slice(&[k.important, k.available]))
            .ok()?,
    );
    v.u64(k.important)
        .filter(|&n| n > 0)
        .or_else(|| v.u64(k.available))
}

// ── Trash ──────────────────────────────────────────────────────────────────

/// The size of one folder.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TreeSize {
    pub bytes: u64,
    /// Items at the top level.
    pub items: u64,
}

#[derive(Clone, Copy, Debug, Default, Serialize, PartialEq, Eq)]
pub struct TrashSize {
    /// Space the items take on disk.
    pub bytes: u64,
    /// Items at the top level, as Finder counts them.
    pub items: u64,
    /// The part of `bytes` on the startup disk.
    pub on_startup_disk: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum TrashError {
    /// macOS refused access: Kipimo needs Full Disk Access to read the Trash.
    NoAccess,
    /// Some other I/O error.
    Unreadable,
}

/// Size of the user's Trash, on every local drive.
pub fn trash_size() -> Result<TrashSize, TrashError> {
    let mut total = TrashSize::default();
    for (i, d) in empty::folders().iter().enumerate() {
        match tree_size(d, None) {
            Ok(s) => {
                if i == 0 {
                    total.on_startup_disk = s.bytes;
                }
                total.bytes += s.bytes;
                total.items += s.items;
            }
            // The first is the one at home; without it there is no answer.
            Err(e) if i == 0 => {
                return Err(match e.kind() {
                    io::ErrorKind::PermissionDenied => TrashError::NoAccess,
                    _ => TrashError::Unreadable,
                });
            }
            Err(_) => {}
        }
    }
    Ok(total)
}

/// Every Trash folder with its last-modified time, which changes whenever something is put in
/// or taken out. Lets a background check skip measuring again.
pub fn trash_stamp() -> Vec<(PathBuf, Option<std::time::SystemTime>)> {
    stamp(empty::folders())
}

fn stamp(dirs: impl IntoIterator<Item = PathBuf>) -> Vec<(PathBuf, Option<std::time::SystemTime>)> {
    dirs.into_iter()
        .map(|d| {
            let modified = std::fs::metadata(&d).and_then(|m| m.modified()).ok();
            (d, modified)
        })
        .collect()
}

/// Space a folder takes on disk (allocated blocks, hard links counted once,
/// symlinks not followed) and how many entries sit directly inside it.
/// Errors only if `root` itself can't be read; unreadable subfolders are skipped.
pub fn tree_size(root: &Path, cancel: Option<&AtomicBool>) -> io::Result<TreeSize> {
    let items = std::fs::read_dir(root)?.count() as u64;
    let never = AtomicBool::new(false);
    let sized = kipimo_core::size::measure(
        &[root.to_path_buf()],
        4,
        cancel.unwrap_or(&never),
        &mut |_| {},
    );
    Ok(TreeSize {
        bytes: sized.totals[0].bytes,
        items,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("kipimo-sys-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn tree_size_counts_top_level_items_and_blocks() {
        let d = temp("tree");
        std::fs::write(d.join("a.txt"), vec![1u8; 10_000]).unwrap();
        std::fs::create_dir_all(d.join("folder/inner")).unwrap();
        std::fs::write(d.join("folder/inner/b.bin"), vec![2u8; 50_000]).unwrap();
        std::os::unix::fs::symlink("/System", d.join("link")).unwrap();
        let s = tree_size(&d, None).unwrap();
        assert_eq!(s.items, 3);
        assert!(s.bytes >= 60_000, "{}", s.bytes);
        // The symlink isn't followed into /System.
        assert!(s.bytes < 10_000_000);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn tree_size_counts_hard_links_once() {
        let d = temp("links");
        std::fs::write(d.join("a"), vec![1u8; 100_000]).unwrap();
        std::fs::hard_link(d.join("a"), d.join("b")).unwrap();
        let s = tree_size(&d, None).unwrap();
        assert_eq!(s.items, 2);
        assert!(s.bytes < 200_000, "{}", s.bytes);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn tree_size_missing_root_is_an_error() {
        assert!(tree_size(Path::new("/nonexistent/kipimo"), None).is_err());
    }

    #[test]
    fn tree_size_stops_when_cancelled() {
        let d = temp("cancel");
        std::fs::write(d.join("a"), b"x").unwrap();
        let flag = AtomicBool::new(true);
        assert_eq!(tree_size(&d, Some(&flag)).unwrap().bytes, 0);
        std::fs::remove_dir_all(&d).unwrap();
    }

    #[test]
    fn a_change_in_any_trash_folder_changes_the_stamp() {
        let (a, b) = (temp("stamp-a"), temp("stamp-b"));
        let dirs = [a.clone(), b.clone()];
        let before = stamp(dirs.clone());
        assert_eq!(stamp(dirs.clone()), before);
        std::thread::sleep(std::time::Duration::from_millis(10));
        std::fs::write(b.join("deleted.txt"), b"x").unwrap();
        assert_ne!(stamp(dirs), before);
        std::fs::remove_dir_all(&a).unwrap();
        std::fs::remove_dir_all(&b).unwrap();
    }

    #[test]
    fn classifies_volumes() {
        assert_eq!(classify(false, None, None, None), VolumeKind::Network);
        assert_eq!(
            classify(true, Some(true), Some("APPLE SSD"), Some("Apple Fabric")),
            VolumeKind::Internal
        );
        assert_eq!(
            classify(
                true,
                Some(false),
                Some("Disk Image"),
                Some("Virtual Interface")
            ),
            VolumeKind::DiskImage
        );
        assert_eq!(
            classify(true, Some(false), Some("Extreme SSD"), Some("USB")),
            VolumeKind::External
        );
    }

    #[test]
    fn live_boot_volume() {
        let v = boot_volume().expect("a startup volume");
        assert!(v.is_root);
        assert!(v.total > 0 && v.available_important >= v.available);
        assert_eq!(v.kind, VolumeKind::Internal);
        assert!(boot_free_bytes().unwrap() > 0);
        assert!(other_drives().iter().all(|d| !d.is_root));
    }
}
