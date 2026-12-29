//! Emptying the Trash: the one place where Kipimo deletes anything for good.
//!
//! The caller lists what is in the Trash ([`contents`]), tells the user, and passes that same
//! list to [`empty`]. Each item is known by its inode, so nothing put in the Trash meanwhile goes
//! with it, even under the same name. Only entries directly inside a Trash folder are accepted,
//! links are removed without following them, and a disk mounted inside is left alone.

use std::ffi::{CStr, CString, OsStr};
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::files::{self, Dir};
use crate::{fake_home, home_dir};

/// The user's Trash folder at home.
pub fn home_folder() -> PathBuf {
    home_dir()
        .unwrap_or_else(|| PathBuf::from("/"))
        .join(".Trash")
}

/// The user's Trash folders: the one at home, then those on other local drives
/// (`/Volumes/X/.Trashes/<uid>`), which Finder shows and empties as one. Network shares are left
/// out: one that stopped responding would block whoever asks. With a synthetic home
/// (development builds), only that one.
pub fn folders() -> Vec<PathBuf> {
    if fake_home().is_some() {
        return vec![home_folder()];
    }
    // SAFETY: no preconditions.
    let uid = unsafe { libc::getuid() }.to_string();
    let others = files::mounts()
        .into_iter()
        .filter(|m| m.local && m.mount_point.starts_with("/Volumes"))
        .map(|m| m.mount_point.join(".Trashes").join(&uid))
        .filter(|p| p.is_dir());
    std::iter::once(home_folder()).chain(others).collect()
}

/// Something in the Trash.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub path: PathBuf,
    /// Its volume and inode.
    id: (u64, u64),
}

fn id(st: &libc::stat) -> (u64, u64) {
    (st.st_dev as u64, st.st_ino)
}

/// Everything in these Trash folders, apart from Finder's own notes (`.DS_Store`). Folders that
/// can't be read are left out.
pub fn contents(folders: &[PathBuf]) -> Vec<Item> {
    let mut items = Vec::new();
    for folder in folders {
        let Ok(dir) = Dir::open(folder) else { continue };
        for name in dir.names().unwrap_or_default() {
            if name.as_c_str() != c".DS_Store"
                && let Ok(st) = dir.entry(&name)
            {
                items.push(Item {
                    path: folder.join(OsStr::from_bytes(name.to_bytes())),
                    id: id(&st),
                });
            }
        }
    }
    items
}

/// What [`empty`] did.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Emptied {
    /// Items that are gone completely.
    pub removed: usize,
    /// Bytes given back: a file that also lives on elsewhere (a hard link, an APFS clone) frees
    /// only what it shares with nothing else.
    pub freed: u64,
    /// The files and folders that couldn't be deleted, and why.
    pub kept: Vec<(PathBuf, String)>,
}

impl Emptied {
    fn keep(&mut self, path: PathBuf, why: impl ToString) {
        self.kept.push((path, why.to_string()));
    }
}

/// Deletes these items for good. What is no longer there is passed over.
pub fn empty(items: &[Item]) -> Emptied {
    let mut done = Emptied::default();
    for item in items {
        let (Some(folder), Some(name)) = (item.path.parent(), item.path.file_name()) else {
            continue;
        };
        if !is_trash_folder(folder) {
            done.keep(item.path.clone(), "it isn't in the Trash");
            continue;
        }
        let (Ok(dir), Ok(name)) = (Dir::open(folder), CString::new(name.as_bytes())) else {
            continue;
        };
        // Gone, or another item by the same name.
        if !dir.entry(&name).is_ok_and(|st| id(&st) == item.id) {
            continue;
        }
        if delete(&dir, &name, &item.path, item.id.0, &mut done) {
            done.removed += 1;
        }
    }
    done
}

/// Deletes one entry of `dir` and everything in it, carrying on past what can't be deleted.
/// `true` when all of it is gone.
fn delete(dir: &Dir, name: &CStr, path: &Path, volume: u64, done: &mut Emptied) -> bool {
    let st = match dir.entry(name) {
        Ok(st) => st,
        Err(e) => {
            done.keep(path.into(), e);
            return false;
        }
    };
    let folder = st.st_mode & libc::S_IFMT == libc::S_IFDIR;
    if st.st_dev as u64 != volume {
        done.keep(path.into(), "a disk is mounted there");
        return false;
    }
    let mut freed = 0;
    if folder {
        // Folders without write permission (Go's module cache, for one) can't be emptied as
        // they are.
        if st.st_mode & 0o700 != 0o700 {
            let _ = dir.unlock(name);
        }
        let inside = dir.child(name).and_then(|d| Ok((d.names()?, d)));
        let (names, inside) = match inside {
            Ok(i) => i,
            Err(e) => {
                done.keep(path.into(), e);
                return false;
            }
        };
        let mut all = true;
        for name in names {
            let path = path.join(OsStr::from_bytes(name.to_bytes()));
            all &= delete(&inside, &name, &path, volume, done);
        }
        if !all {
            return false;
        }
    } else if st.st_nlink <= 1 {
        // The last of its links.
        let size = st.st_blocks.max(0) as u64 * 512;
        freed = dir.private_size(name).map_or(size, |own| own.min(size));
    }
    match dir.delete(name, folder) {
        Ok(()) => {
            done.freed += freed;
            true
        }
        Err(e) => {
            done.keep(path.into(), e);
            false
        }
    }
}

/// `…/.Trash` or `…/.Trashes/<uid>`, with no link on the way in.
fn is_trash_folder(folder: &Path) -> bool {
    let named = |p: &Path, name: &str| p.file_name().is_some_and(|n| n == name);
    let real = |p: &Path| fs::symlink_metadata(p).is_ok_and(|m| m.is_dir());
    if named(folder, ".Trash") {
        return real(folder);
    }
    folder
        .parent()
        .is_some_and(|t| named(t, ".Trashes") && real(t) && real(folder))
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    struct Temp(PathBuf);

    impl Temp {
        fn new(name: &str) -> Temp {
            let dir = std::env::temp_dir().join(format!("kipimo-{name}-{}", std::process::id()));
            let _ = fs::remove_dir_all(&dir);
            fs::create_dir_all(dir.join(".Trash")).unwrap();
            Temp(dir)
        }
        fn trash(&self) -> PathBuf {
            self.0.join(".Trash")
        }
    }

    impl Drop for Temp {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn list(t: &Temp) -> Vec<Item> {
        contents(&[t.trash()])
    }

    fn item(path: &Path) -> Item {
        use std::os::unix::fs::MetadataExt;
        let m = fs::symlink_metadata(path).unwrap();
        Item {
            path: path.into(),
            id: (m.dev(), m.ino()),
        }
    }

    #[test]
    fn empties_the_trash_and_nothing_it_links_to() {
        let t = Temp::new("empty");
        let trash = t.trash();
        let outside = t.0.join("Documents");
        fs::create_dir_all(&outside).unwrap();
        fs::write(outside.join("thesis.txt"), b"keep me").unwrap();
        fs::write(trash.join("old.bin"), vec![1u8; 100_000]).unwrap();
        // Read-only folders, as in Go's module cache.
        let module = trash.join("mod/pkg");
        fs::create_dir_all(&module).unwrap();
        fs::write(module.join("a.go"), vec![1u8; 50_000]).unwrap();
        std::os::unix::fs::symlink(&outside, module.join("link")).unwrap();
        fs::set_permissions(&module, fs::Permissions::from_mode(0o555)).unwrap();
        std::os::unix::fs::symlink(&outside, trash.join("shortcut")).unwrap();
        fs::write(trash.join(".DS_Store"), b"put back").unwrap();

        let items = list(&t);
        assert_eq!(items.len(), 3);
        // Thrown away after the user was asked: stays.
        fs::write(trash.join("later.txt"), b"x").unwrap();
        let done = empty(&items);
        assert_eq!((done.removed, &done.kept), (3, &vec![]));
        assert!((150_000..200_000).contains(&done.freed), "{}", done.freed);
        assert_eq!(list(&t), [item(&trash.join("later.txt"))]);
        assert!(outside.join("thesis.txt").exists());
        // Asked again with a stale list: nothing to do, nothing to complain about.
        assert_eq!(empty(&items), Emptied::default());
    }

    #[test]
    fn another_item_by_the_same_name_stays() {
        let t = Temp::new("same-name");
        let report = t.trash().join("report.pdf");
        fs::write(&report, b"old").unwrap();
        let items = list(&t);
        fs::rename(&report, t.0.join("report.pdf")).unwrap();
        fs::write(&report, b"new").unwrap();
        assert_eq!(empty(&items), Emptied::default());
        assert_eq!(fs::read(&report).unwrap(), b"new");
    }

    #[test]
    fn refuses_anything_outside_a_trash_folder() {
        let t = Temp::new("refuse");
        let file = t.0.join("report.pdf");
        fs::write(&file, b"x").unwrap();
        let real = t.0.join("Real");
        fs::create_dir_all(real.join("inner")).unwrap();
        let linked = t.0.join("other");
        fs::create_dir_all(&linked).unwrap();
        std::os::unix::fs::symlink(&real, linked.join(".Trash")).unwrap();
        fs::create_dir_all(t.trash().join("folder/deep")).unwrap();
        for path in [
            file,
            t.trash(),
            t.trash().join("folder/deep"),
            linked.join(".Trash/inner"),
        ] {
            let done = empty(&[item(&path)]);
            assert_eq!((done.removed, done.kept.len()), (0, 1), "{path:?}");
            assert!(path.exists());
        }
        // No name of its own to delete.
        assert_eq!(empty(&[item(&t.trash().join(".."))]), Emptied::default());
        assert!(t.0.exists());
    }

    #[test]
    fn a_locked_file_is_kept_and_named_and_the_rest_goes() {
        let t = Temp::new("locked");
        let folder = t.trash().join("folder");
        fs::create_dir_all(&folder).unwrap();
        for name in ["a", "locked", "z"] {
            fs::write(folder.join(name), b"x").unwrap();
        }
        let locked = folder.join("locked");
        let path = CString::new(locked.as_os_str().as_bytes()).unwrap();
        // SAFETY: a valid C string.
        unsafe { libc::chflags(path.as_ptr(), libc::UF_IMMUTABLE) };
        let done = empty(&list(&t));
        assert_eq!((done.removed, done.kept.len()), (0, 1));
        assert_eq!(done.kept[0].0, locked);
        assert_eq!(fs::read_dir(&folder).unwrap().count(), 1);
        // SAFETY: as above.
        unsafe { libc::chflags(path.as_ptr(), 0) };
    }

    #[test]
    fn only_space_that_comes_back_counts() {
        const MB: usize = 1_000_000;
        let t = Temp::new("freed");
        let write = |p: &Path| fs::write(p, vec![7u8; 4 * MB]).unwrap();
        // Both links go: the space comes back once.
        write(&t.trash().join("one"));
        fs::hard_link(t.trash().join("one"), t.trash().join("two")).unwrap();
        // The other link stays: nothing does.
        write(&t.0.join("kept"));
        fs::hard_link(t.0.join("kept"), t.trash().join("three")).unwrap();
        // `fs::copy` clones on APFS: the original keeps the space.
        write(&t.0.join("original"));
        fs::copy(t.0.join("original"), t.trash().join("clone")).unwrap();
        let done = empty(&list(&t));
        assert_eq!(done.removed, 4);
        let mb = done.freed / MB as u64;
        assert!((4..5).contains(&mb), "{}", done.freed);
    }
}
