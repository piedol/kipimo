//! Junk that isn't in one known folder: old installers, the build folders of projects nobody has
//! touched for a while, and what apps that are gone left behind.

use std::os::macos::fs::MetadataExt;
use std::sync::Arc;

use super::discover::{
    Child, Discovery, Live, children, mtime, now_unix, older_than, root_in_home,
};
use super::*;
use crate::apps::{AppIndex, AppTarget, vendor};
use crate::env::StaticRunningApps;
use crate::leftovers::{self, LeftoverKind, id_or_child};
use crate::native;

// ── Installers ─────────────────────────────────────────────────────────────

const INSTALLERS: &[&str] = &["dmg", "pkg", "mpkg", "xip"];

/// Disk images and packages lying directly in Downloads or on the Desktop.
pub(super) fn installers(env: &Env, d: &mut Discovery, opts: &ScanOptions) {
    for folder in ["Downloads", "Desktop"] {
        let root = env.home.join(folder);
        if !root_in_home(env, &root) {
            continue;
        }
        let list = match children(&root) {
            Ok(list) => list,
            Err(permission) => {
                d.root_unreadable |= permission;
                continue;
            }
        };
        for c in list {
            let ext = Path::new(&c.name).extension().unwrap_or_default();
            if c.is_link || !INSTALLERS.iter().any(|e| ext.eq_ignore_ascii_case(e)) {
                continue;
            }
            // A download can carry the server's date; when it was saved counts too.
            let saved = mtime(&c.path).max(born(&c.path));
            if older_than(env, saved, opts.installer_age_days) {
                d.item(c.path, c.name, true).modified = saved;
            } else {
                d.skip(c.path, c.name, SkipReason::Recent, false);
            }
        }
    }
}

fn born(path: &Path) -> Option<i64> {
    Some(fs::symlink_metadata(path).ok()?.st_birthtime())
}

// ── Project build folders ──────────────────────────────────────────────────

/// A folder a build tool makes, and the files beside it that prove it did.
const BUILDS: &[(&str, &[&str])] = &[
    ("node_modules", &["package.json"]),
    (".next", &["package.json"]),
    ("target", &["Cargo.toml", "pom.xml"]),
    (".build", &["Package.swift"]),
    ("Pods", &["Podfile"]),
    ("build", &["build.gradle", "build.gradle.kts"]),
];

/// Folders in the home that hold no projects.
const NOT_PROJECTS: &[&str] = &[
    "Applications",
    "Library",
    "Movies",
    "Music",
    "Pictures",
    "Public",
];

const DEPTH: usize = 7;
/// Enough for any home folder; stops a pathological one from holding up the scan.
const MAX_FOLDERS: usize = 100_000;

/// Build folders of projects that haven't changed for a while.
pub(super) fn project_builds(env: &Env, d: &mut Discovery, opts: &ScanOptions, live: &Live) {
    // Other volumes mounted in the home (OrbStack's Docker images, say) aren't its projects.
    let Some(volume) = fs::metadata(&env.home).ok().map(|m| m.st_dev()) else {
        return;
    };
    let mut queue = vec![(env.home.clone(), 0)];
    let mut seen = 0;
    while let Some((dir, depth)) = queue.pop() {
        seen += 1;
        if seen > MAX_FOLDERS {
            break;
        }
        let list = match children(&dir) {
            Ok(list) => list,
            Err(permission) => {
                d.root_unreadable |= permission && depth == 0;
                continue;
            }
        };
        for c in list.iter().filter(|c| c.is_dir && !c.is_link) {
            if is_build(c, &list) {
                let project = dir.file_name().unwrap_or_default().to_string_lossy();
                let label = format!("{project} · {}", c.name);
                let touched = last_touched(env, &dir, &c.path, opts.project_idle_days);
                if let Some(app) = live.user_of("", &c.path) {
                    d.skip(c.path.clone(), label, SkipReason::InUse { app }, false);
                } else if older_than(env, touched, opts.project_idle_days) {
                    d.item(c.path.clone(), label, true).modified = touched;
                } else {
                    d.skip(c.path.clone(), label, SkipReason::Recent, false);
                }
            } else if depth < DEPTH
                && !c.name.starts_with('.')
                && !(depth == 0 && NOT_PROJECTS.contains(&c.name.as_str()))
                && Path::new(&c.name).extension().is_none_or(|e| e != "app")
                && is_local(&c.path, volume)
            {
                queue.push((c.path.clone(), depth + 1));
            }
        }
    }
}

fn is_build(c: &Child, beside: &[Child]) -> bool {
    let has = |names: &[&str]| beside.iter().any(|c| names.contains(&c.name.as_str()));
    let mut builds = BUILDS.iter();
    builds.any(|(folder, proof)| c.name == *folder && has(proof))
}

/// When the project was last worked on: the newest of its own files, its Git state and what the
/// build folder holds.
fn last_touched(env: &Env, project: &Path, build: &Path, days: u64) -> Option<i64> {
    let git = project.join(".git");
    let git = [git.join("index"), git.join("HEAD"), git.join("logs/HEAD")];
    let built = children(build).unwrap_or_default();
    let known = git.iter().chain(built.iter().map(|c| &c.path));
    let known = known.filter_map(|p| mtime(p)).max();
    if known.is_some() && !older_than(env, known, days) {
        return known;
    }
    let own = newest(env, project, days, |c, beside| {
        !c.name.starts_with('.') && !is_build(c, beside)
    });
    own.max(known)
}

/// How many entries [`newest`] looks at.
const MAX_ENTRIES: usize = 200_000;

/// When anything in `root` last changed, down to the last file. Stops at the first change
/// within `days`, which settles it, and says "now" when there is too much to look through or
/// part of it is only in iCloud. `enter` picks the folders to look into.
fn newest(
    env: &Env,
    root: &Path,
    days: u64,
    enter: impl Fn(&Child, &[Child]) -> bool,
) -> Option<i64> {
    let volume = fs::symlink_metadata(root).ok()?.st_dev();
    let mut newest = mtime(root);
    let mut folders = vec![root.to_path_buf()];
    let mut seen = 0;
    while let Some(folder) = folders.pop() {
        let list = children(&folder).unwrap_or_default();
        seen += list.len();
        if seen > MAX_ENTRIES {
            return Some(now_unix(env));
        }
        for c in &list {
            newest = newest.max(mtime(&c.path));
            if !older_than(env, newest, days) {
                return newest;
            }
            if c.is_dir && !c.is_link && enter(c, &list) {
                if !is_local(&c.path, volume) {
                    return Some(now_unix(env));
                }
                folders.push(c.path.clone());
            }
        }
    }
    newest
}

/// On this volume, and not kept in iCloud only (listing it would download it).
fn is_local(dir: &Path, volume: u64) -> bool {
    fs::symlink_metadata(dir)
        .is_ok_and(|m| m.st_dev() == volume && m.st_flags() & kipimo_core::files::SF_DATALESS == 0)
}

// ── What gone apps left ────────────────────────────────────────────────────

/// Folders in `~/Library` whose entries macOS names after an app's bundle ID.
const NAMED_BY_ID: &[&str] = &[
    "Containers",
    "HTTPStorages",
    "Saved Application State",
    "WebKit",
];

/// Caches and logs have categories of their own, launch agents have Startup items.
const LISTED_ELSEWHERE: &[LeftoverKind] = &[
    LeftoverKind::Caches,
    LeftoverKind::Logs,
    LeftoverKind::LaunchAgent,
];

/// Where software that isn't an app lives, in either Library.
const PLUG_INS: &[&str] = &[
    "Audio/Plug-Ins/Components",
    "Audio/Plug-Ins/HAL",
    "Audio/Plug-Ins/VST",
    "Audio/Plug-Ins/VST3",
    "Extensions",
    "Filesystems",
    "Input Methods",
    "Internet Plug-Ins",
    "PreferencePanes",
    "QuickLook",
    "Screen Savers",
];

fn plug_in_ids(env: &Env) -> Vec<String> {
    PLUG_INS
        .iter()
        .flat_map(|folder| [env.library(folder), env.system_library(folder)])
        .filter_map(|folder| children(&folder).ok())
        .flatten()
        .filter_map(|c| {
            let info = native::read_info_plist(&c.path)?;
            Some(info.str("CFBundleIdentifier")?.to_owned())
        })
        .collect()
}

/// Files of apps that are no longer on this Mac. An app counts as gone only when nothing
/// installed has its ID or its maker's, macOS doesn't know it on any drive, and its files
/// haven't changed for a while.
pub(super) fn gone_apps(env: &Env, d: &mut Discovery, opts: &ScanOptions) {
    // One look at what's running for all of them.
    let env = &Env {
        running: Arc::new(StaticRunningApps(env.running.snapshot())),
        ..env.clone()
    };
    let never = AtomicBool::new(false);
    let index = AppIndex::build(env, &never);
    let plug_ins = plug_in_ids(env);
    let makers: HashSet<String> = index
        .apps
        .iter()
        .flat_map(|a| a.bundle_id.iter().chain(&a.related_ids))
        .chain(&plug_ins)
        .map(|id| vendor(id))
        .collect();
    let mut ids: Vec<String> = NAMED_BY_ID
        .iter()
        .filter_map(|folder| children(&env.library(folder)).ok())
        .flatten()
        .filter_map(|c| bundle_id(&c.name))
        .filter(|id| !makers.contains(&vendor(id)))
        .collect();
    ids.sort_by_key(|id| id.to_ascii_lowercase());
    // `com.foo.app.helper` belongs to `com.foo.app`.
    ids.dedup_by(|id, app| id_or_child(id, app).is_some());
    let mut listed = HashSet::new();
    for id in ids {
        if env.installed.knows(&id) {
            continue;
        }
        let target = AppTarget::from_bundle_id(&id, None);
        let found = leftovers::find(env, &target, &index, &never, false);
        let paths: Vec<PathBuf> = found
            .leftovers
            .into_iter()
            .filter(|l| !l.needs_admin && !LISTED_ELSEWHERE.contains(&l.kind))
            .map(|l| l.path)
            .collect();
        let days = opts.gone_app_days;
        let touched = paths
            .iter()
            .filter_map(|p| newest(env, p, days, |_, _| true));
        let touched = touched.max();
        if found.target_running || !older_than(env, touched, days) {
            continue;
        }
        for path in paths {
            if listed.insert(path.clone()) {
                d.item(path, id.clone(), true);
            }
        }
    }
}

/// The bundle ID a file in one of these folders is named after: three parts or more, not Apple's.
fn bundle_id(name: &str) -> Option<String> {
    let id = [".savedState", ".binarycookies"]
        .iter()
        .find_map(|end| name.strip_suffix(end))
        .unwrap_or(name);
    let part = |p: &str| {
        !p.is_empty()
            && p.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    };
    let ok = id.split('.').count() >= 3
        && id.split('.').all(part)
        && !vendor(id).eq_ignore_ascii_case("com.apple");
    ok.then(|| id.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bundle_ids_in_file_names() {
        let id = |n: &str| bundle_id(n);
        assert_eq!(
            id("com.realvnc.vncviewer.savedState").as_deref(),
            Some("com.realvnc.vncviewer")
        );
        assert_eq!(
            id("com.hnc.Discord.binarycookies").as_deref(),
            Some("com.hnc.Discord")
        );
        assert_eq!(id("com.apple.Safari"), None);
        assert_eq!(id("desktop.WhatsApp"), None);
        assert_eq!(id("Creative Cloud Content Manager.node"), None);
        assert_eq!(id("C6A5A0FD-B5E2-4975-8D7C-3529E56ACE10"), None);
    }
}
