//! What browsers keep about their user: caches, cookies and history, per browser and profile.
//! Everything goes to the Trash, and only while the browser is closed: a running one has its
//! databases open.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use kipimo_core::files::is_privacy_denial;
use kipimo_core::size;
use serde::Serialize;

use crate::env::Env;
use crate::trash::{Zone, move_to_trash};
use crate::types::{ItemResult, SkipReason};

/// A kind of data a browser keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DataKind {
    /// Copies of pages and pictures. Loaded again when needed.
    Caches,
    /// Clearing them signs the user out of websites.
    Cookies,
    /// Visited pages, searches made from the address bar and the list of downloads.
    History,
}

impl DataKind {
    pub const ALL: [DataKind; 3] = [DataKind::Caches, DataKind::Cookies, DataKind::History];
}

/// One kind of data in one profile.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BrowserData {
    pub kind: DataKind,
    /// A database comes before the files that go with it.
    pub paths: Vec<PathBuf>,
    pub bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Profile {
    /// The browser's folder for it, which tells profiles apart.
    pub folder: PathBuf,
    /// The name the browser shows; none for a browser without profiles.
    pub name: Option<String>,
    /// What there is to clear, in the order of [`DataKind::ALL`].
    pub data: Vec<BrowserData>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Browser {
    pub name: &'static str,
    /// The bundle it runs from, if it is open.
    pub running: Option<PathBuf>,
    /// Keeps history in one file with the bookmarks, so only the browser can clear it.
    pub history_with_bookmarks: bool,
    /// macOS lets no app read its data without Full Disk Access.
    pub needs_access: bool,
    pub profiles: Vec<Profile>,
}

/// One thing to clear: a kind of data in the profile at `folder`.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Choice {
    pub folder: PathBuf,
    pub kind: DataKind,
}

#[derive(Clone, Copy, PartialEq)]
enum Family {
    Chromium,
    Firefox,
    Safari,
}

/// A browser: its name, its bundle ids and its folder in `~/Library/Application Support` (its
/// caches are at the same place in `~/Library/Caches`).
struct Known(Family, &'static str, &'static [&'static str], &'static str);

const SAFARI: Known = Known(Family::Safari, "Safari", &["com.apple.Safari"], "");

#[rustfmt::skip]
const KNOWN: [Known; 18] = [
    SAFARI,
    Known(Family::Chromium, "Google Chrome", &["com.google.Chrome"], "Google/Chrome"),
    Known(Family::Chromium, "Google Chrome Beta", &["com.google.Chrome.beta"], "Google/Chrome Beta"),
    Known(Family::Chromium, "Google Chrome Dev", &["com.google.Chrome.dev"], "Google/Chrome Dev"),
    Known(Family::Chromium, "Google Chrome Canary", &["com.google.Chrome.canary"], "Google/Chrome Canary"),
    // Every Firefox keeps its profiles in the same folder.
    Known(Family::Firefox, "Firefox", &["org.mozilla.firefox", "org.mozilla.firefoxdeveloperedition", "org.mozilla.nightly"], "Firefox"),
    Known(Family::Chromium, "Microsoft Edge", &["com.microsoft.edgemac"], "Microsoft Edge"),
    Known(Family::Chromium, "Brave", &["com.brave.Browser"], "BraveSoftware/Brave-Browser"),
    Known(Family::Chromium, "Arc", &["company.thebrowser.Browser"], "Arc/User Data"),
    Known(Family::Chromium, "Dia", &["company.thebrowser.dia"], "Dia/User Data"),
    Known(Family::Chromium, "Comet", &["ai.perplexity.comet"], "Comet"),
    Known(Family::Chromium, "Vivaldi", &["com.vivaldi.Vivaldi"], "Vivaldi"),
    Known(Family::Chromium, "Opera", &["com.operasoftware.Opera"], "com.operasoftware.Opera"),
    Known(Family::Chromium, "Opera GX", &["com.operasoftware.OperaGX"], "com.operasoftware.OperaGX"),
    Known(Family::Chromium, "Chromium", &["org.chromium.Chromium"], "Chromium"),
    Known(Family::Firefox, "Zen", &["app.zen-browser.zen"], "zen"),
    Known(Family::Firefox, "LibreWolf", &["io.gitlab.librewolf-community", "org.mozilla.librewolf"], "librewolf"),
    Known(Family::Firefox, "Waterfox", &["net.waterfox.waterfox"], "Waterfox"),
];

/// In a Chromium profile. History's databases have others that repeat parts of it.
const CHROMIUM_CACHES: &[&str] = &[
    "Cache",
    "Code Cache",
    "GPUCache",
    "DawnCache",
    "DawnGraphiteCache",
    "DawnWebGPUCache",
];
const CHROMIUM_COOKIES: &[&str] = &["Cookies", "Network/Cookies"];
const CHROMIUM_HISTORY: &[&str] = &[
    "History",
    // The addresses of visited pages, next to their icons.
    "Favicons",
    "Visited Links",
    "Top Sites",
    "Shortcuts",
    "Network Action Predictor",
];

/// What SQLite puts next to a database.
const SIDECARS: [&str; 4] = ["-wal", "-shm", "-journal", "-lock"];

/// The browsers with data on this Mac. `safari` is false when reading Safari's would make
/// macOS ask.
pub fn browsers(env: &Env, safari: bool, cancel: &AtomicBool) -> Vec<Browser> {
    let running = running(env);
    let mut out = Vec::new();
    for known in &KNOWN {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let Known(family, name, ids, _) = known;
        let found = if *family == Family::Safari && !safari {
            Err(io::Error::from_raw_os_error(libc::EPERM))
        } else {
            profiles(env, known)
        };
        let needs_access = found.as_ref().is_err_and(is_privacy_denial);
        let mut profiles = found.unwrap_or_default();
        profiles.retain(|p| !p.data.is_empty());
        if profiles.is_empty() && !needs_access {
            continue;
        }
        out.push(Browser {
            name,
            running: ids.iter().find_map(|id| Some(running.get(*id)?.1.clone())),
            history_with_bookmarks: *family == Family::Firefox,
            needs_access,
            profiles,
        });
    }
    measure(env, &mut out, cancel);
    out
}

/// Moves what was chosen to the Trash. Finds it anew first, and leaves a browser that is
/// running by now alone.
pub fn clear(env: &Env, choices: &[Choice], cancel: &AtomicBool) -> Vec<ItemResult> {
    let mut out = Vec::new();
    for known in &KNOWN {
        let chosen = |p: &Profile| choices.iter().any(|c| c.folder == p.folder);
        // Only what was chosen needs reading: Safari's folders are protected.
        if known.0 == Family::Safari && !choices.iter().any(|c| c.folder == safari_folder(env)) {
            continue;
        }
        let mut found = profiles(env, known).unwrap_or_default();
        found.retain(chosen);
        for profile in found {
            for data in profile.data {
                let choice = Choice {
                    folder: profile.folder.clone(),
                    kind: data.kind,
                };
                if choices.contains(&choice) {
                    clear_one(env, known, data, cancel, &mut out);
                }
            }
        }
    }
    out
}

fn clear_one(
    env: &Env,
    known: &Known,
    data: BrowserData,
    cancel: &AtomicBool,
    out: &mut Vec<ItemResult>,
) {
    let running = running(env);
    let in_use = known.2.iter().find_map(|id| running.get(*id));
    let sizes = size::measure(&data.paths, env.threads, cancel, &mut |_| {});
    let mut stuck: Option<PathBuf> = None;
    for (path, measured) in data.paths.into_iter().zip(sizes.totals) {
        // A database that stayed needs the files that go with it.
        let goes_with = |main: &PathBuf| is_sidecar(&path, main);
        if stuck.as_ref().is_some_and(goes_with) {
            continue;
        }
        let result = if cancel.load(Ordering::Relaxed) {
            ItemResult::skipped(path, measured.bytes, SkipReason::Cancelled)
        } else if let Some((app, _)) = in_use {
            let app = app.clone();
            ItemResult::skipped(path, measured.bytes, SkipReason::InUse { app })
        } else {
            move_to_trash(env, &path, measured.bytes, Zone::Home)
        };
        if !result.moved() {
            stuck = Some(result.path.clone());
        }
        out.push(result);
    }
}

fn is_sidecar(path: &Path, main: &Path) -> bool {
    let (path, main) = (path.to_string_lossy(), main.to_string_lossy());
    path.strip_prefix(&*main)
        .is_some_and(|end| SIDECARS.contains(&end))
}

/// Names and bundles of the running apps, by bundle id.
fn running(env: &Env) -> HashMap<String, (String, PathBuf)> {
    let apps = env.running.snapshot().into_iter();
    apps.filter_map(|a| {
        let id = a.bundle_id?;
        let name = a.name.unwrap_or_else(|| id.clone());
        Some((id, (name, a.bundle_path)))
    })
    .collect()
}

fn safari_folder(env: &Env) -> PathBuf {
    env.library("Safari")
}

/// The browser's profiles with the files each has, unmeasured. An error if its folder can't be
/// read.
fn profiles(env: &Env, known: &Known) -> io::Result<Vec<Profile>> {
    let Known(family, _, _, folder) = known;
    let support = env.library("Application Support").join(folder);
    let caches = env.library("Caches").join(folder);
    let found = match family {
        Family::Safari => {
            let folder = safari_folder(env);
            fs::read_dir(&folder)?;
            let container = env.library("Containers/com.apple.Safari/Data/Library");
            vec![profile(
                folder.clone(),
                None,
                [
                    vec![
                        env.library("Caches/com.apple.Safari"),
                        container.join("Caches/com.apple.Safari"),
                    ],
                    vec![container.join("Cookies/Cookies.binarycookies")],
                    vec![
                        folder.join("History.db"),
                        folder.join("RecentlyClosedTabs.plist"),
                        folder.join("Downloads.plist"),
                    ],
                ],
            )]
        }
        Family::Chromium => {
            let names = chromium_names(&support);
            let mut folders = subfolders(&support)?;
            // Opera's folder used to be its only profile.
            folders.push(support.clone());
            folders.retain(|f| f.join("Preferences").is_file());
            // Chromium's own, never shown to the user.
            folders.retain(|f| !f.ends_with("System Profile") && !f.ends_with("Guest Profile"));
            let profile = |f: PathBuf| {
                let inside = |names: &[&str]| names.iter().map(|n| f.join(n)).collect();
                let mut cache: Vec<PathBuf> = inside(CHROMIUM_CACHES);
                let dir = f.strip_prefix(&support).unwrap_or(Path::new(""));
                if f == support {
                    let names = CHROMIUM_CACHES.iter();
                    cache.extend(names.map(|n| caches.join(n)));
                } else {
                    cache.push(caches.join(dir));
                }
                let name = names.get(&*dir.to_string_lossy()).cloned();
                let name = name.or_else(|| Some(dir.to_string_lossy().into_owned()));
                let data = [cache, inside(CHROMIUM_COOKIES), inside(CHROMIUM_HISTORY)];
                profile(f.clone(), name.filter(|n| !n.is_empty()), data)
            };
            folders.into_iter().map(profile).collect()
        }
        Family::Firefox => {
            let folders = subfolders(&support.join("Profiles"))?;
            let profile = |f: PathBuf| {
                let dir = f.file_name()?.to_str()?;
                // `x1y2z3.default-release`
                let name = dir.split_once('.').map_or(dir, |(_, name)| name);
                let data = [
                    vec![caches.join("Profiles").join(dir)],
                    vec![f.join("cookies.sqlite")],
                    vec![],
                ];
                Some(profile(f.clone(), Some(name.to_owned()), data))
            };
            folders.into_iter().filter_map(profile).collect()
        }
    };
    Ok(found)
}

/// A profile with those of the files that exist, for each of [`DataKind::ALL`].
fn profile(folder: PathBuf, name: Option<String>, files: [Vec<PathBuf>; 3]) -> Profile {
    let mut data = Vec::new();
    for (kind, files) in DataKind::ALL.into_iter().zip(files) {
        let with_sidecars = files.into_iter().flat_map(|main| {
            let beside = SIDECARS.map(|end| {
                let mut path = main.clone().into_os_string();
                path.push(end);
                PathBuf::from(path)
            });
            std::iter::once(main).chain(beside)
        });
        let there = |p: &PathBuf| {
            let meta = fs::symlink_metadata(p);
            meta.is_ok_and(|m| !m.is_symlink())
        };
        let paths: Vec<PathBuf> = with_sidecars.filter(there).collect();
        if !paths.is_empty() {
            data.push(BrowserData {
                kind,
                paths,
                bytes: 0,
            });
        }
    }
    Profile { folder, name, data }
}

fn subfolders(folder: &Path) -> io::Result<Vec<PathBuf>> {
    let mut out: Vec<PathBuf> = fs::read_dir(folder)?
        .flatten()
        .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
        .map(|e| e.path())
        .collect();
    out.sort();
    Ok(out)
}

/// The names Chromium shows for its profiles, by folder.
fn chromium_names(support: &Path) -> HashMap<String, String> {
    let read = || {
        let state = fs::read(support.join("Local State")).ok()?;
        let state: serde_json::Value = serde_json::from_slice(&state).ok()?;
        let profiles = state["profile"]["info_cache"].as_object()?;
        let name = |(dir, p): (&String, &serde_json::Value)| {
            Some((dir.clone(), p["name"].as_str()?.to_owned()))
        };
        Some(profiles.iter().filter_map(name).collect())
    };
    read().unwrap_or_default()
}

fn measure(env: &Env, browsers: &mut [Browser], cancel: &AtomicBool) {
    let data = |b: &mut [Browser], f: &mut dyn FnMut(&mut BrowserData)| {
        let profiles = b.iter_mut().flat_map(|b| &mut b.profiles);
        profiles.flat_map(|p| &mut p.data).for_each(f);
    };
    let mut paths = Vec::new();
    data(browsers, &mut |d| paths.extend(d.paths.iter().cloned()));
    let mut sizes = size::measure(&paths, env.threads, cancel, &mut |_| {})
        .totals
        .into_iter();
    data(browsers, &mut |d| {
        let mine = sizes.by_ref().take(d.paths.len());
        d.bytes = mine.map(|m| m.bytes).sum();
    });
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use kipimo_core::trash::{FolderTrash, TrashError, Trasher};

    use super::*;
    use crate::env::StaticRunningApps;
    use crate::native::RunningApp;
    use crate::types::ItemOutcome;

    struct Mac {
        env: Env,
        root: PathBuf,
    }

    impl Drop for Mac {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn mac(name: &str, files: &[&str]) -> Mac {
        let root = std::env::temp_dir().join(format!("kipimo-privacy-{name}-{}", unsafe {
            libc::getpid()
        }));
        let _ = fs::remove_dir_all(&root);
        let home = root.join("home");
        for f in files {
            let path = home.join("Library").join(f);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(path, "x").unwrap();
        }
        let trash = root.join("trash");
        fs::create_dir_all(&trash).unwrap();
        let mut env = Env::new(fs::canonicalize(home).unwrap(), &root);
        env.trash = Arc::new(FolderTrash::new(trash));
        Mac { env, root }
    }

    const CHROME: &[&str] = &[
        "Application Support/Google/Chrome/Default/Preferences",
        "Application Support/Google/Chrome/Default/Cookies",
        "Application Support/Google/Chrome/Default/Cookies-journal",
        "Application Support/Google/Chrome/Default/History",
        "Application Support/Google/Chrome/Default/Bookmarks",
        "Application Support/Google/Chrome/Default/Login Data",
        "Application Support/Google/Chrome/Default/GPUCache/data",
        "Application Support/Google/Chrome/Profile 1/Preferences",
        "Application Support/Google/Chrome/Profile 1/History",
        "Application Support/Google/Chrome/System Profile/Preferences",
        "Application Support/Google/Chrome/System Profile/History",
        "Caches/Google/Chrome/Default/Cache/data",
    ];
    const FIREFOX: &[&str] = &[
        "Application Support/Firefox/Profiles/a1.default-release/cookies.sqlite",
        "Application Support/Firefox/Profiles/a1.default-release/cookies.sqlite-wal",
        "Application Support/Firefox/Profiles/a1.default-release/places.sqlite",
        "Application Support/Firefox/Profiles/b2.default/times.json",
        "Caches/Firefox/Profiles/a1.default-release/cache2/entry",
    ];

    fn find(env: &Env) -> Vec<Browser> {
        browsers(env, true, &AtomicBool::new(false))
    }

    fn all(browsers: &[Browser]) -> Vec<Choice> {
        let profiles = browsers.iter().flat_map(|b| &b.profiles);
        let choice = |p: &Profile, d: &BrowserData| Choice {
            folder: p.folder.clone(),
            kind: d.kind,
        };
        profiles
            .flat_map(|p| p.data.iter().map(move |d| choice(p, d)))
            .collect()
    }

    #[test]
    fn finds_each_browser_and_profile() {
        let mac = mac("find", &[CHROME, FIREFOX].concat());
        let support = mac.env.library("Application Support/Google/Chrome");
        fs::write(
            support.join("Local State"),
            r#"{"profile":{"info_cache":{"Default":{"name":"Work"}}}}"#,
        )
        .unwrap();
        let found = find(&mac.env);
        let names: Vec<_> = found.iter().map(|b| b.name).collect();
        assert_eq!(names, ["Google Chrome", "Firefox"]);
        let chrome = &found[0].profiles;
        let names: Vec<_> = chrome.iter().map(|p| p.name.as_deref().unwrap()).collect();
        assert_eq!(names, ["Work", "Profile 1"]);
        let kinds: Vec<_> = chrome[0].data.iter().map(|d| d.kind).collect();
        assert_eq!(kinds, DataKind::ALL);
        assert!(chrome[0].data.iter().all(|d| d.bytes > 0));
        // Its history shares a file with the bookmarks; the empty profile has nothing.
        let firefox = &found[1];
        assert!(firefox.history_with_bookmarks);
        assert_eq!(firefox.profiles.len(), 1);
        assert_eq!(firefox.profiles[0].name.as_deref(), Some("default-release"));
        let kinds: Vec<_> = firefox.profiles[0].data.iter().map(|d| d.kind).collect();
        assert_eq!(kinds, [DataKind::Caches, DataKind::Cookies]);
    }

    #[test]
    fn clears_only_what_was_chosen() {
        let mac = mac("clear", &[CHROME, FIREFOX].concat());
        let profile = mac.env.library("Application Support/Google/Chrome/Default");
        let choice = Choice {
            folder: profile.clone(),
            kind: DataKind::Cookies,
        };
        let done = clear(&mac.env, &[choice], &AtomicBool::new(false));
        assert_eq!(done.len(), 2);
        assert!(done.iter().all(ItemResult::moved));
        assert!(!profile.join("Cookies").exists());
        assert!(!profile.join("Cookies-journal").exists());
        assert!(profile.join("History").exists());

        // Everything on offer: bookmarks and passwords are never part of it.
        clear(&mac.env, &all(&find(&mac.env)), &AtomicBool::new(false));
        assert!(find(&mac.env).is_empty());
        assert!(profile.join("Bookmarks").exists());
        assert!(profile.join("Login Data").exists());
        assert!(profile.join("Preferences").exists());
        let firefox = "Application Support/Firefox/Profiles/a1.default-release/places.sqlite";
        assert!(mac.env.library(firefox).exists());
    }

    #[test]
    fn a_database_that_stays_keeps_the_files_that_go_with_it() {
        struct Stuck(FolderTrash);
        impl Trasher for Stuck {
            fn trash(&self, path: &Path) -> Result<Option<PathBuf>, TrashError> {
                if path.ends_with("Cookies") {
                    return Err(TrashError::Other("no".into()));
                }
                self.0.trash(path)
            }
        }
        let mut mac = mac("stuck", CHROME);
        let trash = FolderTrash::new(mac.root.join("trash"));
        mac.env.trash = Arc::new(Stuck(trash));
        let done = clear(&mac.env, &all(&find(&mac.env)), &AtomicBool::new(false));
        assert_eq!(done.iter().filter(|r| !r.moved()).count(), 1);
        let profile = mac.env.library("Application Support/Google/Chrome/Default");
        assert!(profile.join("Cookies").exists());
        assert!(profile.join("Cookies-journal").exists());
        assert!(!profile.join("History").exists());
    }

    #[test]
    fn leaves_a_running_browser_alone() {
        let mut mac = mac("running", CHROME);
        let choices = all(&find(&mac.env));
        mac.env.running = Arc::new(StaticRunningApps(vec![RunningApp {
            bundle_path: "/Applications/Google Chrome.app".into(),
            bundle_id: Some("com.google.Chrome".into()),
            name: Some("Google Chrome".into()),
            executable: None,
        }]));
        assert!(find(&mac.env)[0].running.is_some());
        let done = clear(&mac.env, &choices, &AtomicBool::new(false));
        let in_use = |r: &ItemResult| matches!(&r.outcome, ItemOutcome::Skipped { reason: SkipReason::InUse { app } } if app == "Google Chrome");
        assert!(!done.is_empty() && done.iter().all(in_use));
        for f in CHROME {
            assert!(mac.env.library(f).exists());
        }
    }

    #[test]
    fn safari_waits_for_full_disk_access() {
        let mac = mac("safari", &["Safari/History.db", "Safari/History.db-wal"]);
        let found = browsers(&mac.env, false, &AtomicBool::new(false));
        assert!(found[0].needs_access && found[0].profiles.is_empty());
        let found = find(&mac.env);
        assert!(!found[0].needs_access);
        assert_eq!(found[0].profiles[0].data[0].paths.len(), 2);
    }
}
