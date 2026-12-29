use std::fs;
use std::process::Command;

use super::*;
use crate::tests::Temp;
use kipimo_core::trash::FolderTrash;

const LEN: usize = 300_000;

fn found_in(root: &Temp) -> Clutter {
    let options = ClutterOptions::default();
    find(
        std::slice::from_ref(&root.0),
        &options,
        &AtomicBool::new(false),
        &mut |_| {},
    )
}

/// A file of `LEN` bytes that only equals others with the same `seed`.
fn noise(root: &Temp, rel: &str, seed: u32) -> PathBuf {
    let path = root.file(rel, 0);
    let mut x = seed.wrapping_mul(2_654_435_761) | 1;
    let bytes = (0..LEN).map(|_| {
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        x as u8
    });
    fs::write(&path, bytes.collect::<Vec<u8>>()).unwrap();
    path
}

fn names(group: &Group) -> Vec<String> {
    let name = |f: &Found| f.path.file_name().unwrap().to_string_lossy().into_owned();
    group.files.iter().map(name).collect()
}

fn outcome(removals: &[Removal], bin: &Temp) -> Vec<TrashOutcome> {
    let go_on = AtomicBool::new(false);
    let bin = FolderTrash::new(bin.0.clone());
    let results = remove_with(removals, &bin, &go_on);
    results.into_iter().map(|r| r.outcome).collect()
}

fn copy_of(file: &Found, others: &[&Found]) -> Removal {
    Removal {
        file: file.clone(),
        reason: Reason::CopyOf(others.iter().map(|f| f.path.clone()).collect()),
    }
}

#[test]
fn finds_equal_files_and_suggests_the_one_that_was_put_somewhere() {
    let root = Temp::new("copies");
    noise(&root, "Downloads/report.pdf", 1);
    noise(&root, "Papers/report copy.pdf", 1);
    noise(&root, "Papers/report.pdf", 1);
    noise(&root, "Papers/other.pdf", 2);
    // The same length and the same ends, but not the same file.
    let near = noise(&root, "Papers/near.pdf", 1);
    let mut bytes = fs::read(&near).unwrap();
    bytes[LEN / 2] ^= 1;
    fs::write(&near, bytes).unwrap();

    let clutter = found_in(&root);
    assert_eq!(clutter.copies.len(), 1);
    let group = &clutter.copies[0];
    assert_eq!(
        names(group),
        ["report.pdf", "report copy.pdf", "report.pdf"]
    );
    assert!(group.files[0].path.starts_with(root.0.join("Papers")));
    assert!(group.frees() >= 2 * LEN as u64);
}

#[test]
fn hard_links_and_clones_are_no_copies_worth_removing() {
    let root = Temp::new("shared");
    let file = noise(&root, "a.bin", 1);
    fs::hard_link(&file, root.0.join("b.bin")).unwrap();
    let cloned = noise(&root, "c.bin", 2);
    let status = Command::new("/bin/cp")
        .arg("-c")
        .args([&cloned, &root.0.join("d.bin")])
        .status();
    assert!(status.unwrap().success());
    assert_eq!(found_in(&root).copies, []);
}

#[test]
fn leaves_projects_packages_and_hidden_files_out() {
    let root = Temp::new("left-out");
    noise(&root, "one.bin", 1);
    noise(&root, "project/package.json", 1);
    noise(&root, "project/src/two.bin", 1);
    noise(&root, "Tool.app/Contents/three.bin", 1);
    noise(&root, ".hidden/four.bin", 1);
    let clutter = found_in(&root);
    assert_eq!((clutter.files, clutter.projects), (1, 1));
    assert_eq!(clutter.copies, []);
}

#[test]
fn the_last_copy_stays_whatever_is_asked() {
    let root = Temp::new("last");
    let bin = Temp::new("last-bin");
    noise(&root, "a.bin", 1);
    noise(&root, "b.bin", 1);
    let group = found_in(&root).copies.remove(0);
    let [a, b] = &group.files[..] else { panic!() };

    // Both at once.
    let both = [copy_of(a, &[b]), copy_of(b, &[a])];
    let refused = TrashOutcome::Skipped(TrashSkip::OnlyCopy);
    assert_eq!(outcome(&both, &bin), [refused.clone(), refused.clone()]);

    // The other one changed after the scan, keeping its length.
    let original = fs::read(&b.path).unwrap();
    let mut bytes = original.clone();
    bytes[LEN / 2] ^= 1;
    fs::write(&b.path, bytes).unwrap();
    assert_eq!(outcome(&[copy_of(a, &[b])], &bin)[0], refused);
    // And so it isn't the file the user was shown any more.
    let changed = TrashOutcome::Skipped(TrashSkip::Changed);
    assert_eq!(outcome(&[copy_of(b, &[a])], &bin), [changed]);

    // The other one became another name of the same file.
    fs::remove_file(&b.path).unwrap();
    fs::hard_link(&a.path, &b.path).unwrap();
    assert_eq!(outcome(&[copy_of(a, &[b])], &bin), [refused]);

    fs::remove_file(&b.path).unwrap();
    fs::write(&b.path, original).unwrap();
    let moved = outcome(&[copy_of(a, &[b])], &bin);
    assert!(matches!(moved[0], TrashOutcome::Moved { .. }), "{moved:?}");
    assert!(!a.path.exists() && b.path.exists());
}

#[test]
fn stopping_finds_and_removes_nothing_more() {
    let root = Temp::new("stop");
    let bin = Temp::new("stop-bin");
    noise(&root, "a.bin", 1);
    noise(&root, "b.bin", 1);
    let stopped = AtomicBool::new(true);
    let group = found_in(&root).copies.remove(0);
    let removal = copy_of(&group.files[0], &[&group.files[1]]);
    let trash = FolderTrash::new(bin.0.clone());
    let results = remove_with(&[removal], &trash, &stopped);
    let cancelled = TrashOutcome::Skipped(TrashSkip::Cancelled);
    assert_eq!(results[0].outcome, cancelled);
    assert!(group.files[0].path.exists());

    // In the middle: once the files are listed.
    let stop = AtomicBool::new(false);
    let folders = std::slice::from_ref(&root.0);
    let options = ClutterOptions {
        large: 1,
        ..Default::default()
    };
    let clutter = find(folders, &options, &stop, &mut |p| {
        if matches!(p, Progress::Listing(_)) {
            stop.store(true, Ordering::Relaxed);
        }
    });
    assert!(clutter.cancelled && clutter.files == 2);
    assert_eq!(clutter.copies, []);
    // Nobody asked when these were last used.
    assert_eq!(clutter.large, []);
}

/// Writes a picture of `blobs` coloured squares as a BMP and has `sips` save it as a photo.
fn photo(root: &Temp, rel: &str, seed: u32, size: usize, quality: u32) -> PathBuf {
    const SIDE: usize = 1200;
    let mut pixels = vec![90u8; SIDE * SIDE * 3];
    let mut x = seed;
    let mut next = |max: usize| {
        x = x.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (x >> 8) as usize % max
    };
    for _ in 0..60 {
        let (left, top, side) = (next(SIDE - 300), next(SIDE - 300), 60 + next(240));
        let colour = [next(256) as u8, next(256) as u8, next(256) as u8];
        for y in top..top + side {
            for x in left..left + side {
                pixels[(y * SIDE + x) * 3..][..3].copy_from_slice(&colour);
            }
        }
    }
    let mut bmp = b"BM".to_vec();
    let sizes = [
        54 + pixels.len() as u32,
        0,
        54,
        40,
        SIDE as u32,
        SIDE as u32,
    ];
    bmp.extend(sizes.iter().flat_map(|v| v.to_le_bytes()));
    bmp.extend([1, 0, 24, 0]);
    bmp.extend([0; 24]);
    bmp.extend(pixels);
    let raw = root.file("raw.bmp", 0);
    fs::write(&raw, bmp).unwrap();
    let out = root.file(rel, 0);
    let result = Command::new("/usr/bin/sips")
        .args(["-s", "format", "jpeg", "-s", "formatOptions"])
        .arg(quality.to_string())
        .args(["-z", &size.to_string(), &size.to_string()])
        .arg(&raw)
        .arg("--out")
        .arg(&out)
        .output()
        .unwrap();
    assert!(result.status.success(), "{result:?}");
    fs::remove_file(raw).unwrap();
    out
}

#[test]
fn photos_that_look_alike_are_grouped_best_first() {
    let root = Temp::new("photos");
    let bin = Temp::new("photos-bin");
    photo(&root, "small.jpg", 7, 900, 80);
    photo(&root, "full.jpg", 7, 1200, 95);
    photo(&root, "another.jpg", 8, 1200, 95);
    let clutter = found_in(&root);
    assert_eq!(clutter.photos.len(), 1, "{:?}", clutter.photos);
    let group = &clutter.photos[0];
    assert_eq!(names(group), ["full.jpg", "small.jpg"]);

    let [best, other] = &group.files[..] else {
        panic!()
    };
    let removal = |file: &Found, like: &Found| Removal {
        file: file.clone(),
        reason: Reason::LooksLike(vec![like.path.clone()]),
    };
    let both = [removal(best, other), removal(other, best)];
    let refused = TrashOutcome::Skipped(TrashSkip::OnlyCopy);
    assert_eq!(outcome(&both, &bin), [refused.clone(), refused]);
    let moved = outcome(&[removal(other, best)], &bin);
    assert!(matches!(moved[0], TrashOutcome::Moved { .. }), "{moved:?}");
}

#[test]
fn large_files_and_old_ones_are_listed() {
    let root = Temp::new("large");
    let old = root.file("old.zip", 2_000_000);
    root.file("new.zip", 2_000_000);
    root.file("huge.zip", 5_000_000);
    root.file("Song.logicx/data.bin", 6_000_000);
    let long_ago = Command::new("/usr/bin/touch")
        .args(["-t", "202001010000"])
        .arg(&old)
        .status();
    assert!(long_ago.unwrap().success());
    let options = ClutterOptions {
        large: 4_000_000,
        large_if_old: 1_000_000,
        ..Default::default()
    };
    let clutter = find(
        std::slice::from_ref(&root.0),
        &options,
        &AtomicBool::new(false),
        &mut |_| {},
    );
    let names: Vec<_> = (clutter.large.iter())
        .map(|f| f.path.file_name().unwrap().to_string_lossy())
        .collect();
    assert_eq!(names, ["Song.logicx", "huge.zip", "old.zip"]);
}
