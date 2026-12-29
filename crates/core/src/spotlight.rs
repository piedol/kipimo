//! What Spotlight knows about a file.

use std::ffi::c_void;
use std::path::Path;

use objc2::rc::{Retained, autoreleasepool};
use objc2::runtime::AnyObject;
use objc2_foundation::{NSDate, NSString};

type CFTypeRef = *const c_void;

#[link(name = "CoreFoundation", kind = "framework")]
unsafe extern "C" {
    fn CFRelease(cf: CFTypeRef);
}

#[link(name = "CoreServices", kind = "framework")]
unsafe extern "C" {
    fn MDItemCreate(allocator: CFTypeRef, path: CFTypeRef) -> CFTypeRef;
    fn MDItemCopyAttribute(item: CFTypeRef, name: CFTypeRef) -> CFTypeRef;
    static kMDItemLastUsedDate: CFTypeRef;
}

/// Spotlight's `kMDItemLastUsedDate` for a path, as Unix seconds.
pub fn last_used(path: &Path) -> Option<i64> {
    autoreleasepool(|_| {
        let s = NSString::from_str(path.to_str()?);
        // SAFETY: NSString is toll-free bridged with CFString; the item is released below.
        let item = unsafe { MDItemCreate(std::ptr::null(), Retained::as_ptr(&s).cast()) };
        if item.is_null() {
            return None;
        }
        // SAFETY: valid MDItem and attribute name; the value is +1 (or null).
        let value = unsafe { MDItemCopyAttribute(item, kMDItemLastUsedDate) };
        unsafe { CFRelease(item) };
        if value.is_null() {
            return None;
        }
        // SAFETY: CF objects are Objective-C objects; we take over the +1.
        let obj: Retained<AnyObject> = unsafe { Retained::from_raw(value as *mut AnyObject) }?;
        obj.downcast_ref::<NSDate>()
            .map(|d| d.timeIntervalSince1970() as i64)
    })
}
