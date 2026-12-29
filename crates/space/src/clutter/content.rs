//! Files with the same contents.

use std::ffi::c_void;
use std::fs::File;
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use super::{Found, Group, Progress, grouped, keep_order, parallel};

/// Groups of equal files among `files`: same length, then the same first and last bytes, then
/// the same SHA-256 of everything. Each step reads only what the one before left over.
pub fn copies(
    files: &[Found],
    min: u64,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Progress),
) -> Vec<Group> {
    let large_enough = files.iter().filter(|f| f.len >= min);
    let mut alike = grouped(large_enough.map(|f| (Some(f.len), f)));
    for whole in [false, true] {
        let items: Vec<(usize, &Found)> = alike
            .iter()
            .enumerate()
            .flat_map(|(i, g)| g.iter().map(move |f| (i, *f)))
            .collect();
        let hashes = parallel(
            &items,
            cancel,
            |(_, f)| hash(&f.path, whole, cancel).ok(),
            &mut |done| progress(Progress::Comparing(done, items.len())),
        );
        let keyed = items.iter().zip(hashes).map(|((group, f), hash)| {
            let key = hash.flatten().map(|h| (*group, h));
            (key, *f)
        });
        alike = grouped(keyed);
    }
    let group = |files: Vec<&Found>| {
        let mut files: Vec<Found> = files.into_iter().cloned().collect();
        files.sort_by_key(keep_order);
        Group { files }
    };
    alike.into_iter().map(group).collect()
}

/// CommonCrypto's `CC_SHA256_CTX`.
#[repr(C)]
#[derive(Default)]
struct Context {
    count: [u32; 2],
    hash: [u32; 8],
    buffer: [u32; 16],
}

// libcommonCrypto, part of libSystem.
unsafe extern "C" {
    fn CC_SHA256_Init(c: *mut Context) -> i32;
    fn CC_SHA256_Update(c: *mut Context, data: *const c_void, len: u32) -> i32;
    fn CC_SHA256_Final(md: *mut u8, c: *mut Context) -> i32;
}

const ENDS: usize = 16 * 1024;
const CHUNK: usize = 1 << 20;

fn open(path: &Path) -> io::Result<File> {
    let file = File::open(path)?;
    // Reading gigabytes once shouldn't push everything else out of the disk cache.
    // SAFETY: a valid descriptor and a command without a pointer.
    unsafe { libc::fcntl(file.as_raw_fd(), libc::F_NOCACHE, 1) };
    Ok(file)
}

/// Between two chunks, since a file can take minutes.
fn go_on(cancel: &AtomicBool) -> io::Result<()> {
    if cancel.load(Ordering::Relaxed) {
        return Err(io::ErrorKind::Interrupted.into());
    }
    Ok(())
}

/// The SHA-256 of a file, or of its first and last bytes only.
fn hash(path: &Path, whole: bool, cancel: &AtomicBool) -> io::Result<[u8; 32]> {
    let mut file = open(path)?;
    let mut context = Context::default();
    // SAFETY: `context` has CommonCrypto's layout; each update reads initialised bytes.
    unsafe { CC_SHA256_Init(&mut context) };
    let mut add = |bytes: &[u8]| unsafe {
        CC_SHA256_Update(&mut context, bytes.as_ptr().cast(), bytes.len() as u32);
    };
    if whole {
        let mut buf = vec![0; CHUNK];
        loop {
            go_on(cancel)?;
            match file.read(&mut buf)? {
                0 => break,
                n => add(&buf[..n]),
            }
        }
    } else {
        let len = file.metadata()?.len();
        let mut buf = vec![0; ENDS.min(len as usize)];
        file.read_exact_at(&mut buf, 0)?;
        add(&buf);
        let end = len - buf.len() as u64;
        file.read_exact_at(&mut buf, end)?;
        add(&buf);
    }
    let mut out = [0; 32];
    // SAFETY: `out` has room for a SHA-256.
    unsafe { CC_SHA256_Final(out.as_mut_ptr(), &mut context) };
    Ok(out)
}

/// Whether two files hold the same bytes right now.
pub fn equal(a: &Path, b: &Path, cancel: &AtomicBool) -> io::Result<bool> {
    let (a, b) = (open(a)?, open(b)?);
    let len = a.metadata()?.len();
    if b.metadata()?.len() != len {
        return Ok(false);
    }
    let (mut x, mut y) = (vec![0; CHUNK], vec![0; CHUNK]);
    let mut at = 0;
    while at < len {
        go_on(cancel)?;
        let n = CHUNK.min((len - at) as usize);
        a.read_exact_at(&mut x[..n], at)?;
        b.read_exact_at(&mut y[..n], at)?;
        if x[..n] != y[..n] {
            return Ok(false);
        }
        at += n as u64;
    }
    Ok(true)
}
