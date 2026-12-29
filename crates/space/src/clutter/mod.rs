//! Clutter in the user's own folders: files that exist twice, photos that look alike, and files
//! that are large or haven't been touched for long.
//!
//! [`find`] reads folders the user chose and changes nothing. [`remove`] moves files to the
//! Trash after checking each one again; a copy only goes while a byte-for-byte equal file stays.
//!
//! Left out altogether: hidden files, `~/Library`, apps and other packages, software projects
//! (they are full of files that are the same on purpose), and iCloud files that aren't
//! downloaded, which reading would download.

mod content;
mod photos;

use std::collections::{HashMap, HashSet};
use std::ffi::{CString, OsStr};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, mpsc};
use std::time::Duration;

use kipimo_core::files::{self, BulkReader, Dir, Kind};
use kipimo_core::size;
use kipimo_core::spotlight;
use kipimo_core::trash::{SystemTrash, TrashError, Trasher};

use crate::model::{TrashOutcome, TrashResult, TrashSkip};
use crate::trash::{Protections, extension_is_sealed};

/// What counts as clutter.
#[derive(Clone, Debug)]
pub struct ClutterOptions {
    /// Smaller copies aren't worth anyone's time.
    pub min_copy: u64,
    pub min_photo: u64,
    /// Large whatever its age.
    pub large: u64,
    /// Large enough to mention once it is old.
    pub large_if_old: u64,
    pub old_days: u64,
}

impl Default for ClutterOptions {
    fn default() -> Self {
        ClutterOptions {
            min_copy: 100_000,
            min_photo: 50_000,
            large: 100_000_000,
            large_if_old: 10_000_000,
            old_days: 365,
        }
    }
}

/// A file (or a document package, such as a Logic project) found by [`find`].
#[derive(Clone, Debug, PartialEq)]
pub struct Found {
    pub path: PathBuf,
    /// The length of its contents.
    pub len: u64,
    /// What the disk gets back once it is gone: nothing while a hard link or an APFS clone
    /// still holds the same blocks.
    pub frees: u64,
    /// Unix seconds: the last sign of use, which is when it was opened, changed or added.
    pub touched: i64,
    /// `touched` is when it was opened.
    pub opened: bool,
    modified: (i64, i64),
}

/// Files of which one is enough.
#[derive(Clone, Debug, PartialEq)]
pub struct Group {
    /// The one Kipimo suggests keeping comes first.
    pub files: Vec<Found>,
}

impl Group {
    /// What removing all but the first frees.
    pub fn frees(&self) -> u64 {
        self.files[1..].iter().map(|f| f.frees).sum()
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Clutter {
    /// Byte-for-byte equal files; the group that frees the most first.
    pub copies: Vec<Group>,
    /// Photos that look alike.
    pub photos: Vec<Group>,
    /// Large and old files, the largest first.
    pub large: Vec<Found>,
    pub files: u64,
    /// Software projects that were left out.
    pub projects: u64,
    /// Folders macOS didn't let Kipimo read.
    pub unreadable: u64,
    pub cancelled: bool,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Progress {
    /// Files seen so far.
    Listing(u64),
    /// Files compared, of how many.
    Comparing(usize, usize),
    /// Photos looked at, of how many.
    Photos(usize, usize),
}

/// Documents that are folders inside: listed whole when they are large.
const DOCUMENT_PACKAGES: &[&str] = &[
    "imovielibrary",
    "fcpbundle",
    "logicx",
    "band",
    "sparsebundle",
];

/// A folder with one of these is a software project.
const PROJECT_FILES: &[&str] = &[
    ".git",
    "Cargo.toml",
    "package.json",
    "Package.swift",
    "go.mod",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "CMakeLists.txt",
    "Makefile",
    "pyproject.toml",
    "Gemfile",
    "composer.json",
];

const UF_HIDDEN: u32 = 0x8000;

/// Looks through `roots` and everything inside them. Blocking: call it on a background thread.
pub fn find(
    roots: &[PathBuf],
    options: &ClutterOptions,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Progress),
) -> Clutter {
    let mut out = Clutter::default();
    let list = list(roots, options, cancel, progress, &mut out);
    let old = now() - options.old_days as i64 * 86_400;
    let large = list
        .files
        .iter()
        .filter(|f| f.frees >= options.large_if_old);
    out.large = large.cloned().chain(list.packages).collect();
    for i in 0..out.large.len() {
        if cancel.load(Ordering::Relaxed) {
            // The rest may look older than it is.
            out.large.truncate(i);
            break;
        }
        // The file system notes a file's first reading after a change, not the later ones.
        let f = &mut out.large[i];
        if let Some(when) = spotlight::last_used(&f.path).filter(|w| *w >= f.touched) {
            (f.touched, f.opened) = (when, true);
        }
    }
    let is_large = |f: &Found| f.frees >= options.large || f.touched < old;
    out.large.retain(is_large);
    out.large.sort_by_key(|f| std::cmp::Reverse(f.frees));

    out.copies = content::copies(&list.files, options.min_copy, cancel, progress);
    // Of files that are the same, one is enough to compare with other photos.
    let extra: HashSet<&Path> = out
        .copies
        .iter()
        .flat_map(|g| &g.files[1..])
        .map(|f| f.path.as_path())
        .collect();
    let photos: Vec<&Found> = list
        .files
        .iter()
        .filter(|f| f.len >= options.min_photo && photos::is_photo(&f.path))
        .filter(|f| !extra.contains(f.path.as_path()))
        .collect();
    out.photos = photos::alike(&photos, cancel, progress);
    for groups in [&mut out.copies, &mut out.photos] {
        groups.retain(|g| g.frees() > 0);
        groups.sort_by_key(|g| std::cmp::Reverse(g.frees()));
    }
    out.cancelled = cancel.load(Ordering::Relaxed);
    out
}

struct Listing {
    files: Vec<Found>,
    packages: Vec<Found>,
}

/// Every file worth a look, each hard-linked one once.
fn list(
    roots: &[PathBuf],
    options: &ClutterOptions,
    cancel: &AtomicBool,
    progress: &mut dyn FnMut(Progress),
    out: &mut Clutter,
) -> Listing {
    let smallest = options.min_copy.min(options.min_photo);
    let library = kipimo_core::home_dir()
        .and_then(|h| files::real_path(&h).ok())
        .map(|h| h.join("Library"));
    let mut found = Listing {
        files: Vec::new(),
        packages: Vec::new(),
    };
    let mut linked = HashSet::new();
    let mut seen = HashSet::new();
    let mut reader = BulkReader::new();
    // The flag marks a folder the user chose, which is read whatever it is.
    let mut folders: Vec<(PathBuf, bool)> = roots
        .iter()
        .filter_map(|r| Some((files::real_path(r).ok()?, true)))
        .collect();
    let stop = || cancel.load(Ordering::Relaxed);
    while let Some((path, chosen)) = folders.pop() {
        if stop() {
            break;
        }
        let dir = match Dir::open(&path) {
            Ok(dir) => dir,
            Err(e) => {
                out.unreadable += u64::from(files::is_privacy_denial(&e));
                continue;
            }
        };
        let Ok(stat) = dir.stat() else { continue };
        // One chosen folder can be inside another.
        if !seen.insert((stat.dev, stat.ino)) {
            continue;
        }
        let mut project = false;
        let mut inside = Vec::new();
        let mut candidates: Vec<(CString, u64)> = Vec::new();
        let mut packages = Vec::new();
        let mut count = 0;
        let read = reader.read_all(&dir, true, stop, |e| {
            project |= PROJECT_FILES.iter().any(|p| p.as_bytes() == e.name);
            let hidden = e.name.starts_with(b".") || e.flags & UF_HIDDEN != 0;
            if hidden || e.error != 0 || e.flags & files::SF_DATALESS != 0 {
                return;
            }
            let name = OsStr::from_bytes(e.name);
            match e.kind {
                Kind::Dir if e.mount_point => {}
                Kind::Dir if extension_is_sealed(name) => {
                    let ext = Path::new(name).extension().unwrap_or_default();
                    if DOCUMENT_PACKAGES
                        .iter()
                        .any(|p| ext.eq_ignore_ascii_case(p))
                    {
                        packages.push(path.join(name));
                    }
                }
                Kind::Dir => inside.push(path.join(name)),
                Kind::File => {
                    count += 1;
                    if e.alloc < smallest {
                        return;
                    }
                    let shared = e.link_count > 1;
                    if shared && !linked.insert((stat.dev, e.file_id)) {
                        return;
                    }
                    let frees = if shared {
                        0
                    } else {
                        e.private_size.unwrap_or(e.alloc)
                    };
                    if let Ok(name) = CString::new(e.name) {
                        candidates.push((name, frees));
                    }
                }
                Kind::Symlink | Kind::Other => {}
            }
        });
        if read.is_err() || (project && !chosen) {
            out.projects += u64::from(project);
            continue;
        }
        let before = out.files;
        out.files += count;
        if before / 1000 != out.files / 1000 {
            progress(Progress::Listing(out.files));
        }
        for (name, frees) in candidates {
            let Ok(st) = dir.entry(&name) else { continue };
            let changed = st.st_mtime.max(st.st_birthtime);
            found.files.push(Found {
                path: path.join(OsStr::from_bytes(name.as_bytes())),
                len: st.st_size.max(0) as u64,
                frees,
                touched: changed.max(st.st_atime),
                opened: st.st_atime > changed,
                modified: (st.st_mtime, st.st_mtime_nsec),
            });
        }
        for package in packages {
            found.packages.extend(measured(package, options, cancel));
        }
        inside.retain(|p| Some(p) != library.as_ref());
        folders.extend(inside.into_iter().map(|p| (p, false)));
    }
    progress(Progress::Listing(out.files));
    found
}

/// A document package, when it is large.
fn measured(path: PathBuf, options: &ClutterOptions, cancel: &AtomicBool) -> Option<Found> {
    let meta = path.symlink_metadata().ok()?;
    let total = size::measure(std::slice::from_ref(&path), 4, cancel, &mut |_| {});
    let bytes = total.totals.first()?.bytes;
    (bytes >= options.large).then(|| Found {
        path,
        len: bytes,
        frees: bytes,
        touched: meta.mtime().max(meta.ctime()),
        opened: false,
        modified: (meta.mtime(), meta.mtime_nsec()),
    })
}

fn now() -> i64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    now.map_or(0, |d| d.as_secs() as i64)
}

/// The order in which files of a group deserve to stay: what frees nothing anyway, then what
/// was put somewhere rather than left where downloads land, then the plainest name (copies get
/// a suffix) and the oldest.
fn keep_order(f: &Found) -> (bool, bool, usize, i64) {
    let landed = f.path.ancestors().any(|a| {
        a.file_name()
            .is_some_and(|n| n == "Downloads" || n == "Desktop")
    });
    let name = f.path.file_name().map_or(0, OsStr::len);
    (f.frees > 0, landed, name, f.modified.0)
}

/// Runs `work` for every item on several threads and calls `tick` on this one as they finish.
/// Items left when `cancel` is set stay `None`.
fn parallel<T: Sync, R: Send>(
    items: &[T],
    cancel: &AtomicBool,
    work: impl Fn(&T) -> R + Sync,
    tick: &mut dyn FnMut(usize),
) -> Vec<Option<R>> {
    let threads = std::thread::available_parallelism().map_or(4, |n| n.get().min(8));
    let next = AtomicUsize::new(0);
    let results: Mutex<Vec<Option<R>>> = Mutex::new(items.iter().map(|_| None).collect());
    let (done, finished) = mpsc::channel::<()>();
    std::thread::scope(|scope| {
        for _ in 0..threads.min(items.len()) {
            let (done, next, results, work) = (done.clone(), &next, &results, &work);
            scope.spawn(move || {
                files::disable_dataless_materialization();
                files::keep_access_times();
                while !cancel.load(Ordering::Relaxed) {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(i) else { break };
                    let result = work(item);
                    results.lock().unwrap_or_else(|e| e.into_inner())[i] = Some(result);
                    let _ = done.send(());
                }
            });
        }
        drop(done);
        let mut count = 0;
        loop {
            match finished.recv_timeout(Duration::from_millis(200)) {
                Ok(()) => count += 1,
                Err(mpsc::RecvTimeoutError::Timeout) => tick(count),
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
            if count % 50 == 1 {
                tick(count);
            }
        }
    });
    results.into_inner().unwrap_or_else(|e| e.into_inner())
}

/// A file to remove.
#[derive(Clone, Debug)]
pub struct Removal {
    pub file: Found,
    pub reason: Reason,
}

/// What makes a file one to spare.
#[derive(Clone, Debug)]
pub enum Reason {
    /// One of these is the same, byte for byte, and stays.
    CopyOf(Vec<PathBuf>),
    /// One of these looks like it and stays.
    LooksLike(Vec<PathBuf>),
    /// The user has no use for it.
    Unwanted,
}

/// Moves files to the Trash. Each is checked again first: that it hasn't changed since [`find`]
/// saw it, that it isn't anywhere Kipimo leaves alone, and that what it duplicates is still there
/// and isn't being removed too.
pub fn remove(removals: &[Removal], cancel: &AtomicBool) -> Vec<TrashResult> {
    remove_with(removals, &SystemTrash, cancel)
}

fn remove_with(removals: &[Removal], trash: &dyn Trasher, cancel: &AtomicBool) -> Vec<TrashResult> {
    files::disable_dataless_materialization();
    let rules = Protections::now();
    let going: HashSet<&Path> = removals.iter().map(|r| r.file.path.as_path()).collect();
    let stopped = || match cancel.load(Ordering::Relaxed) {
        true => Err(TrashSkip::Cancelled),
        false => Ok(()),
    };
    let one = |r: &Removal| -> Result<TrashOutcome, TrashSkip> {
        stopped()?;
        let Found {
            path,
            len,
            modified,
            frees,
            ..
        } = &r.file;
        rules.check(path)?;
        let meta = path.symlink_metadata().map_err(|_| TrashSkip::NotFound)?;
        if (meta.is_file() && meta.len() != *len) || (meta.mtime(), meta.mtime_nsec()) != *modified
        {
            return Err(TrashSkip::Changed);
        }
        // Another name of the same file is no second copy.
        let stays = |other: &&PathBuf| {
            let other_meta = other.symlink_metadata();
            !going.contains(other.as_path())
                && other_meta
                    .is_ok_and(|m| m.is_file() && (m.dev(), m.ino()) != (meta.dev(), meta.ino()))
        };
        let kept = match &r.reason {
            Reason::CopyOf(others) => others
                .iter()
                .filter(stays)
                .any(|o| content::equal(path, o, cancel).unwrap_or(false)),
            Reason::LooksLike(others) => others.iter().any(|o| stays(&o)),
            Reason::Unwanted => true,
        };
        // An interrupted comparison says nothing about the copies.
        stopped()?;
        if !kept {
            return Err(TrashSkip::OnlyCopy);
        }
        Ok(match trash.trash(path) {
            Ok(trashed_to) => TrashOutcome::Moved {
                trashed_to,
                bytes: *frees,
                files: 1,
            },
            Err(TrashError::NotFound) => return Err(TrashSkip::NotFound),
            Err(e) => TrashOutcome::Failed {
                error: e.to_string(),
            },
        })
    };
    let results = removals.iter().map(|r| TrashResult {
        path: r.file.path.clone(),
        outcome: one(r).unwrap_or_else(TrashOutcome::Skipped),
    });
    results.collect()
}

/// Splits items into groups by a key, dropping those without one or alone.
fn grouped<T, K: std::hash::Hash + Eq>(
    items: impl IntoIterator<Item = (Option<K>, T)>,
) -> Vec<Vec<T>> {
    let mut groups: HashMap<K, Vec<T>> = HashMap::new();
    for (key, item) in items {
        if let Some(key) = key {
            groups.entry(key).or_default().push(item);
        }
    }
    groups.into_values().filter(|g| g.len() > 1).collect()
}

#[cfg(test)]
mod tests;
