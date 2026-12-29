//! What each junk category holds: the folders it looks in, and the rules for leaving things alone.

use super::*;
use crate::native;

pub(super) struct Found {
    pub path: PathBuf,
    pub label: String,
    pub default_selected: bool,
    pub note: Option<String>,
    pub modified: Option<i64>,
}

pub(super) struct Skip {
    pub found: Found,
    pub reason: SkipReason,
    pub measure: bool,
}

#[derive(Default)]
pub(super) struct Discovery {
    pub items: Vec<Found>,
    pub skipped: Vec<Skip>,
    pub root_unreadable: bool,
}

impl Discovery {
    pub fn item(
        &mut self,
        path: PathBuf,
        label: impl Into<String>,
        default_selected: bool,
    ) -> &mut Found {
        let modified = mtime(&path);
        self.items.push(Found {
            path,
            label: label.into(),
            default_selected,
            note: None,
            modified,
        });
        self.items.last_mut().expect("just pushed")
    }

    pub fn skip(
        &mut self,
        path: PathBuf,
        label: impl Into<String>,
        reason: SkipReason,
        measure: bool,
    ) {
        let modified = mtime(&path);
        self.skipped.push(Skip {
            found: Found {
                path,
                label: label.into(),
                default_selected: false,
                note: None,
                modified,
            },
            reason,
            measure,
        });
    }
}

/// A tool whose cache must be left alone while it runs.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Tool {
    Brew,
    Node,
    Cargo,
    RustAnalyzer,
    Pip,
    Gradle,
    CocoaPods,
    Go,
}

impl Tool {
    /// The running process that is this tool, if any (its display name).
    fn running(self, procs: &[Process]) -> Option<&'static str> {
        procs.iter().any(|p| self.is(p)).then_some(match self {
            Tool::Brew => "Homebrew",
            Tool::Node => "Node.js",
            Tool::Cargo => "Cargo",
            Tool::RustAnalyzer => "rust-analyzer",
            Tool::Pip => "pip",
            Tool::Gradle => "Gradle",
            Tool::CocoaPods => "CocoaPods",
            Tool::Go => "Go",
        })
    }

    fn is(self, p: &Process) -> bool {
        let name = p.name();
        let script = |names: &[&str]| {
            p.args.iter().any(|a| {
                let file = Path::new(a)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(a);
                names.iter().any(|n| file.eq_ignore_ascii_case(n))
            })
        };
        match self {
            // `brew` is a shell script that runs Homebrew's own Ruby.
            Tool::Brew => {
                name == "brew"
                    || p.executable.to_string_lossy().contains("/Homebrew/")
                    || script(&["brew", "brew.sh", "brew.rb"])
            }
            // npm, Yarn and pnpm are scripts run by node.
            Tool::Node => ["node", "npm", "npx", "yarn", "pnpm", "corepack", "bun"]
                .iter()
                .any(|n| name.eq_ignore_ascii_case(n)),
            Tool::Cargo => name == "cargo" || name == "rustc",
            Tool::RustAnalyzer => name.starts_with("rust-analyzer"),
            Tool::Pip => {
                name.starts_with("pip")
                    || (name.to_ascii_lowercase().starts_with("python")
                        && (script(&["pip", "pip3"]) || p.args.iter().any(|a| a == "pip")))
            }
            // The Gradle daemon is a JVM with Gradle on its class path.
            Tool::Gradle => {
                name == "gradle"
                    || (name == "java"
                        && p.args
                            .iter()
                            .any(|a| a.to_ascii_lowercase().contains("gradle")))
            }
            Tool::CocoaPods => name == "pod" || (name.starts_with("ruby") && script(&["pod"])),
            Tool::Go => name == "go" || name == "gopls",
        }
    }
}

/// A developer cache under the home folder.
struct DevCache {
    label: &'static str,
    rel: &'static str,
    ticked: bool,
    note: Option<&'static str>,
    /// Skipped while any of these runs.
    tools: &'static [Tool],
}

const fn dev(label: &'static str, rel: &'static str, tools: &'static [Tool]) -> DevCache {
    DevCache {
        label,
        rel,
        ticked: true,
        note: None,
        tools,
    }
}

const CARGO_SOURCES_NOTE: &str = "Unpacked crate sources that builds and rust-analyzer read. Cargo unpacks them again, which is slow for big projects.";

const DEV_CACHES: &[DevCache] = &[
    dev(
        "Homebrew downloads",
        "Library/Caches/Homebrew",
        &[Tool::Brew],
    ),
    dev("npm cache", ".npm/_cacache", &[Tool::Node]),
    dev("Yarn cache", "Library/Caches/Yarn", &[Tool::Node]),
    dev("Yarn (Berry) cache", ".yarn/berry/cache", &[Tool::Node]),
    DevCache {
        ticked: false,
        note: Some(
            "Projects hard-link their packages from this store, so moving it frees little until they reinstall.",
        ),
        ..dev("pnpm store", "Library/pnpm/store", &[Tool::Node])
    },
    dev("pnpm metadata cache", "Library/Caches/pnpm", &[Tool::Node]),
    dev(
        "Cargo registry downloads",
        ".cargo/registry/cache",
        &[Tool::Cargo],
    ),
    DevCache {
        ticked: false,
        note: Some(CARGO_SOURCES_NOTE),
        ..dev(
            "Cargo registry sources",
            ".cargo/registry/src",
            &[Tool::Cargo, Tool::RustAnalyzer],
        )
    },
    DevCache {
        ticked: false,
        note: Some(CARGO_SOURCES_NOTE),
        ..dev(
            "Cargo git checkouts",
            ".cargo/git/checkouts",
            &[Tool::Cargo, Tool::RustAnalyzer],
        )
    },
    dev("pip cache", "Library/Caches/pip", &[Tool::Pip]),
    dev("Gradle caches", ".gradle/caches", &[Tool::Gradle]),
    dev(
        "CocoaPods cache",
        "Library/Caches/CocoaPods",
        &[Tool::CocoaPods],
    ),
    dev("Go build cache", "Library/Caches/go-build", &[Tool::Go]),
];

/// Single cache items over this size start unticked (the same rule as leftover reviews).
pub const BIG_ITEM: u64 = 1_000_000_000;

/// Folders in `~/Library/Caches` that hold more than a cache, by exact name or `prefix*`: never
/// offered. Poetry keeps its virtualenvs there; JetBrains IDEs keep Local History (your undo
/// history across edits) and indexes.
const KEEPS_DATA: &[&str] = &["pypoetry", "JetBrains"];

/// Kipimo's own cache folder.
const OWN_CACHE: &str = "top.piedol.kipimo";

/// Caches that are slow or costly to get back: offered, but unticked with a note (`prefix*`).
const SLOW_TO_REBUILD: &[(&str, &str)] = &[
    (
        "ms-playwright*",
        "Browsers Playwright downloaded for tests. They download again on the next test run, several hundred MB each.",
    ),
    (
        "Cypress",
        "Cypress's test runner app. It downloads again on the next install.",
    ),
    (
        "puppeteer",
        "Browsers Puppeteer downloaded. They download again when needed.",
    ),
    (
        "prisma*",
        "Prisma's database engines. They download again on the next install.",
    ),
    (
        "node",
        "Corepack's copies of Yarn and pnpm. They download again when a project needs them.",
    ),
];

/// Words that mark a folder of downloaded AI models (matched anywhere in the name).
const MODEL_WORDS: &[&str] = &[
    "model",
    "huggingface",
    "whisper",
    "llama",
    "ollama",
    "lm-studio",
    "lmstudio",
    "gpt4all",
    "torch",
    "mlx",
    "gguf",
    "diffusion",
];

const MODELS_NOTE: &str =
    "May hold downloaded AI models. Downloading them again is slow, so check before cleaning.";
const E5RT_NOTE: &str =
    "Holds models compiled for the Neural Engine. The app rebuilds them, slowly, on next use.";

/// Why a cache in `~/Library/Caches` starts unticked, if it does.
fn slow_to_rebuild(name: &str, path: &Path) -> Option<&'static str> {
    if let Some((_, note)) = SLOW_TO_REBUILD.iter().find(|(p, _)| wildcard(p, name)) {
        return Some(note);
    }
    let lower = name.to_ascii_lowercase();
    if MODEL_WORDS.iter().any(|w| lower.contains(w)) {
        return Some(MODELS_NOTE);
    }
    has_e5rt(path).then_some(E5RT_NOTE)
}

/// Contains a compiled Neural Engine bundle cache (one or two levels down).
fn has_e5rt(dir: &Path) -> bool {
    const E5RT: &str = "com.apple.e5rt.e5bundlecache";
    let Ok(rd) = fs::read_dir(dir) else {
        return false;
    };
    rd.flatten().take(256).any(|e| {
        e.file_name() == E5RT
            || (e.file_type().is_ok_and(|t| t.is_dir())
                && fs::symlink_metadata(e.path().join(E5RT)).is_ok())
    })
}

/// Live processes and apps, read once per scan or clean.
pub(super) struct Live {
    apps: Vec<RunningApp>,
    procs: Vec<Process>,
}

impl Live {
    pub fn read(env: &Env) -> Live {
        Live {
            apps: env.running.snapshot(),
            procs: env.running.processes(),
        }
    }

    /// Who uses the folder `path` (named `name`): a running app it belongs to, a process
    /// whose executable lives inside it, or a helper process named after it.
    pub fn user_of(&self, name: &str, path: &Path) -> Option<String> {
        if let Some(owner) = running_owner(name, &self.apps) {
            return Some(app_label(owner));
        }
        let real = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
        self.procs
            .iter()
            .find(|p| p.executable.starts_with(&real) || eq_ic(p.name(), name))
            .map(|p| p.name().to_owned())
    }
}

/// Apple-owned cache folders that aren't named `com.apple.*`.
const APPLE_CACHE_NAMES: &[&str] = &[
    "CloudKit",
    "FamilyCircle",
    "GameKit",
    "GeoServices",
    "TemporaryItems",
];

/// macOS caches that are never offered, by exact name or `prefix*`. Reasons, by group:
/// - sync and account state: deleting can force a full re-sync or sign-out (CloudKit, iCloud
///   Drive, Photos, Music library, Family Sharing, Calendar/Contacts/Reminders accounts, Home,
///   Wallet, Find My, Apple Account and AuthKit);
/// - work in flight: background downloads and App Store installs (nsurlsessiond, appstoreagent,
///   storekitagent, managed app distribution);
/// - expensive to rebuild: on-device analysis and compiled models (mediaanalysisd,
///   photoanalysisd, e5rt Neural Engine caches), Spotlight, Siri Suggestions learning
///   (duetexpertd, proactive), Launch Services;
/// - security and bookkeeping macOS manages itself (trustd, security, containermanagerd,
///   cache_delete, ad privacy, Screen Time);
/// - `TemporaryItems`, where apps stage files mid-save.
const ESSENTIAL_CACHES: &[&str] = &[
    "CloudKit",
    "FamilyCircle",
    "TemporaryItems",
    "com.apple.bird",
    "com.apple.cloudd",
    "com.apple.cloudphotod",
    "com.apple.CloudPhotosConfiguration",
    "com.apple.icloud*",
    "com.apple.iCloud*",
    "com.apple.findmy*",
    "com.apple.akd",
    "com.apple.appleaccountd",
    "com.apple.amsaccountsd",
    "com.apple.AuthenticationServices*",
    "com.apple.iTunesCloud",
    "com.apple.itunescloudd",
    "com.apple.dataaccess*",
    "com.apple.remindd",
    "com.apple.HomeKit",
    "com.apple.homed",
    "com.apple.passd",
    "com.apple.nsurlsessiond",
    "com.apple.appstore*",
    "com.apple.storekitagent",
    "com.apple.managedappdistribution*",
    "com.apple.commerce*",
    "com.apple.mediaanalysisd",
    "com.apple.photoanalysisd",
    "com.apple.Photos*",
    "com.apple.e5rt*",
    "com.apple.Spotlight",
    "com.apple.duetexpertd",
    "com.apple.proactive*",
    "com.apple.LaunchServices*",
    "com.apple.trustd",
    "com.apple.security*",
    "com.apple.containermanagerd",
    "com.apple.cache_delete",
    "com.apple.ap.adprivacyd",
    "com.apple.ScreenTimeAgent",
];

/// Known cache folder names of popular apps that don't follow the bundle-ID convention.
const APP_CACHE_ALIASES: &[(&str, &[&str])] = &[
    ("com.google.Chrome", &["Google"]),
    ("com.google.Chrome.canary", &["Google"]),
    ("org.mozilla.firefox", &["Firefox", "Mozilla"]),
    ("com.microsoft.edgemac", &["Microsoft Edge"]),
    ("com.brave.Browser", &["BraveSoftware"]),
    ("com.vivaldi.Vivaldi", &["Vivaldi"]),
];

fn wildcard(pattern: &str, name: &str) -> bool {
    match pattern.strip_suffix('*') {
        Some(prefix) => {
            name.len() >= prefix.len()
                && name.as_bytes()[..prefix.len()].eq_ignore_ascii_case(prefix.as_bytes())
        }
        None => eq_ic(pattern, name),
    }
}

fn is_apple_cache(name: &str) -> bool {
    wildcard("com.apple.*", name) || APPLE_CACHE_NAMES.iter().any(|n| eq_ic(n, name))
}

fn is_essential_cache(name: &str) -> bool {
    ESSENTIAL_CACHES.iter().any(|p| wildcard(p, name))
}

/// The running app that owns a folder named `name`, if any.
fn running_owner<'a>(name: &str, running: &'a [RunningApp]) -> Option<&'a RunningApp> {
    running.iter().find(|r| {
        r.bundle_id
            .as_deref()
            .is_some_and(|b| id_or_child(name, b).is_some())
            || r.name.as_deref().is_some_and(|n| eq_ic(n, name))
            || r.executable.as_deref().is_some_and(|n| eq_ic(n, name))
            || r.bundle_id.as_deref().is_some_and(|b| {
                APP_CACHE_ALIASES
                    .iter()
                    .any(|(id, dirs)| eq_ic(id, b) && dirs.iter().any(|d| eq_ic(d, name)))
            })
    })
}

fn app_label(r: &RunningApp) -> String {
    r.name
        .clone()
        .or_else(|| r.bundle_id.clone())
        .unwrap_or_else(|| "an app".into())
}

fn is_running_id(running: &[RunningApp], id: &str) -> Option<String> {
    running
        .iter()
        .find(|r| r.bundle_id.as_deref().is_some_and(|b| eq_ic(b, id)))
        .map(app_label)
}

fn to_unix(t: SystemTime) -> Option<i64> {
    t.duration_since(UNIX_EPOCH)
        .ok()
        .map(|d| d.as_secs() as i64)
}

pub(super) fn mtime(path: &Path) -> Option<i64> {
    fs::symlink_metadata(path)
        .ok()?
        .modified()
        .ok()
        .and_then(to_unix)
}

pub(super) fn now_unix(env: &Env) -> i64 {
    to_unix(env.now).unwrap_or(0)
}

pub(super) fn older_than(env: &Env, modified: Option<i64>, days: u64) -> bool {
    modified.is_some_and(|m| now_unix(env) - m > (days as i64) * 86_400)
}

pub(super) struct Child {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub is_link: bool,
}

/// The entries of a folder, sorted by name. `Err` if it can't be read for lack of permission.
pub(super) fn children(dir: &Path) -> Result<Vec<Child>, bool> {
    let rd = fs::read_dir(dir)
        .map_err(|e| matches!(e.raw_os_error(), Some(libc::EACCES) | Some(libc::EPERM)))?;
    let mut out: Vec<Child> = rd
        .flatten()
        .filter_map(|e| {
            let ft = e.file_type().ok()?;
            Some(Child {
                name: e.file_name().to_string_lossy().into_owned(),
                path: e.path(),
                is_dir: ft.is_dir(),
                is_link: ft.is_symlink(),
            })
        })
        .filter(|c| c.name != ".DS_Store" && c.name != ".localized")
        .collect();
    out.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(out)
}

/// A category root is usable if it's a real folder whose resolved path stays in the home.
pub(super) fn root_in_home(env: &Env, root: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(root) else {
        return false;
    };
    if !meta.is_dir() {
        return false;
    }
    match (fs::canonicalize(root), fs::canonicalize(&env.home)) {
        (Ok(r), Ok(h)) => r.starts_with(h),
        _ => false,
    }
}

/// Lists the children of `root` as items through `each`, handling unreadable roots and symlinks.
fn for_children(
    env: &Env,
    d: &mut Discovery,
    root: &Path,
    mut each: impl FnMut(&mut Discovery, Child),
) {
    if fs::symlink_metadata(root).is_ok_and(|m| m.file_type().is_symlink()) {
        let label = root
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        d.skip(root.to_path_buf(), label, SkipReason::Symlink, false);
        return;
    }
    if !root_in_home(env, root) {
        if fs::symlink_metadata(root).is_ok() {
            let label = root
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            d.skip(root.to_path_buf(), label, SkipReason::OutsideHome, false);
        }
        return;
    }
    match children(root) {
        Ok(list) => {
            for c in list {
                if c.is_link {
                    d.skip(c.path, c.name, SkipReason::Symlink, false);
                } else {
                    each(d, c);
                }
            }
        }
        Err(permission) => d.root_unreadable |= permission,
    }
}

/// Everything in a category, with what the user excluded set aside.
pub(super) fn discover(env: &Env, id: CategoryId, opts: &ScanOptions, live: &Live) -> Discovery {
    let mut d = find(env, id, opts, live);
    let excluded = |f: &Found| opts.excluded.iter().any(|e| f.path.starts_with(e));
    let (out, items) = d.items.into_iter().partition(excluded);
    d.items = items;
    d.skipped.retain(|s| !excluded(&s.found));
    let out: Vec<Found> = out;
    d.skipped.extend(out.into_iter().map(|found| Skip {
        found,
        reason: SkipReason::Excluded,
        measure: false,
    }));
    d
}

fn find(env: &Env, id: CategoryId, opts: &ScanOptions, live: &Live) -> Discovery {
    let mut d = Discovery::default();
    match id {
        CategoryId::AppCaches | CategoryId::SystemCaches => {
            let apple = id == CategoryId::SystemCaches;
            let claimed: HashSet<String> = DEV_CACHES
                .iter()
                .filter_map(|c| c.rel.strip_prefix("Library/Caches/"))
                .map(str::to_ascii_lowercase)
                .collect();
            for_children(env, &mut d, &env.library("Caches"), |d, c| {
                if claimed.contains(&c.name.to_ascii_lowercase())
                    || is_apple_cache(&c.name) != apple
                {
                    return;
                }
                if apple && is_essential_cache(&c.name) {
                    d.skip(c.path, c.name, SkipReason::Essential, false);
                } else if eq_ic(&c.name, OWN_CACHE)
                    || env
                        .own_bundle_id
                        .as_deref()
                        .is_some_and(|id| eq_ic(id, &c.name))
                {
                    d.skip(c.path, c.name, SkipReason::Own, false);
                } else if KEEPS_DATA.iter().any(|p| wildcard(p, &c.name)) {
                    d.skip(c.path, c.name, SkipReason::KeepsData, true);
                } else if let Some(app) = live.user_of(&c.name, &c.path) {
                    d.skip(c.path, c.name, SkipReason::InUse { app }, true);
                } else {
                    let slow = slow_to_rebuild(&c.name, &c.path);
                    d.item(c.path, c.name, !apple && slow.is_none()).note = slow.map(str::to_owned);
                }
            });
            // Links are listed by `for_children`; keep each in its own category only.
            d.skipped.retain(|k| {
                k.reason != SkipReason::Symlink || is_apple_cache(&k.found.label) == apple
            });
        }
        CategoryId::Logs => {
            for_children(env, &mut d, &env.library("Logs"), |d, c| {
                if c.name == "DiagnosticReports" && c.is_dir {
                    for_children(env, d, &c.path, |d, r| {
                        d.item(r.path, format!("Crash report: {}", r.name), true);
                    });
                } else if let Some(app) = live.user_of(&c.name, &c.path) {
                    d.skip(c.path, c.name, SkipReason::InUse { app }, true);
                } else {
                    d.item(c.path, c.name, true);
                }
            });
            // Reports about system processes: an administrator's account may clear them.
            let shared = system_reports(env);
            if native::writable(&shared) {
                for r in children(&shared).unwrap_or_default() {
                    if !r.is_dir && !r.is_link {
                        d.item(r.path, format!("Crash report: {}", r.name), true);
                    }
                }
            }
        }
        CategoryId::Installers => extra::installers(env, &mut d, opts),
        CategoryId::ProjectBuilds => extra::project_builds(env, &mut d, opts, live),
        CategoryId::GoneApps => extra::gone_apps(env, &mut d, opts),
        CategoryId::XcodeDerivedData => {
            let xcode = is_running_id(&live.apps, "com.apple.dt.Xcode");
            for_children(
                env,
                &mut d,
                &env.library("Developer/Xcode/DerivedData"),
                |d, c| match &xcode {
                    Some(app) => {
                        d.skip(c.path, c.name, SkipReason::InUse { app: app.clone() }, true)
                    }
                    None => {
                        d.item(c.path, c.name, true);
                    }
                },
            );
        }
        CategoryId::XcodeArchives => {
            for_children(
                env,
                &mut d,
                &env.library("Developer/Xcode/Archives"),
                |d, day| {
                    if !day.is_dir {
                        return;
                    }
                    for_children(env, d, &day.path, |d, a| {
                        if !a.name.ends_with(".xcarchive") {
                            return;
                        }
                        let created = plist::read(&a.path.join("Info.plist"))
                            .and_then(|p| p.get("CreationDate").and_then(|v| v.as_date()))
                            .map(|t| t as i64)
                            .or_else(|| mtime(&a.path));
                        let label = a.name.trim_end_matches(".xcarchive").to_owned();
                        if older_than(env, created, opts.archive_age_days) {
                            d.item(a.path, label, true).modified = created;
                        } else {
                            d.skip(a.path, label, SkipReason::Recent, false);
                        }
                    });
                },
            );
        }
        CategoryId::XcodeDeviceSupport => device_support(env, &mut d, opts),
        CategoryId::XcodeSimulators => simulators(env, &mut d),
        CategoryId::DeveloperCaches => {
            for c in DEV_CACHES {
                let path = env.home.join(c.rel);
                let Ok(meta) = fs::symlink_metadata(&path) else {
                    continue;
                };
                let tool = c.tools.iter().find_map(|t| t.running(&live.procs));
                if meta.file_type().is_symlink() {
                    d.skip(path, c.label, SkipReason::Symlink, false);
                } else if !meta.is_dir() || !root_in_home(env, &path) {
                    d.skip(path, c.label, SkipReason::OutsideHome, false);
                } else if let Some(app) =
                    tool.map(str::to_owned).or_else(|| live.user_of("", &path))
                {
                    d.skip(path, c.label, SkipReason::InUse { app }, true);
                } else {
                    d.item(path, c.label, c.ticked).note = c.note.map(str::to_owned);
                }
            }
        }
        CategoryId::MailDownloads => {
            for root in [
                env.library("Containers/com.apple.mail/Data/Library/Mail Downloads"),
                env.library("Mail Downloads"),
            ] {
                if fs::symlink_metadata(&root).is_ok() {
                    for_children(env, &mut d, &root, |d, c| {
                        d.item(c.path, c.name, true);
                    });
                }
            }
        }
        CategoryId::IosBackups => {
            for_children(
                env,
                &mut d,
                &env.library("Application Support/MobileSync/Backup"),
                |d, c| {
                    if !c.is_dir {
                        return;
                    }
                    let info = plist::read(&c.path.join("Info.plist"));
                    let label = info
                        .as_ref()
                        .and_then(|p| p.str("Device Name").or_else(|| p.str("Display Name")))
                        .map(|n| format!("{n} backup"))
                        .unwrap_or_else(|| "Device backup".to_owned());
                    let last = info
                        .as_ref()
                        .and_then(|p| p.get("Last Backup Date").and_then(|v| v.as_date()))
                        .map(|t| t as i64)
                        .or_else(|| mtime(&c.path));
                    if older_than(env, last, opts.backup_age_days) {
                        d.item(c.path, label, false).modified = last;
                    } else {
                        d.skip(c.path, label, SkipReason::Recent, true);
                    }
                },
            );
        }
        CategoryId::Trash => {
            for (i, root) in env.trash_folders.iter().enumerate() {
                match children(root) {
                    Ok(list) => {
                        let n = list.len();
                        d.item(
                            root.clone(),
                            format!("{n} item{} in the Trash", if n == 1 { "" } else { "s" }),
                            false,
                        );
                    }
                    Err(permission) => d.root_unreadable |= permission && i == 0,
                }
            }
        }
    }
    d
}

fn parse_version(name: &str) -> Vec<u32> {
    let head = name.split(" (").next().unwrap_or(name);
    head.split_whitespace()
        .rev()
        .find_map(|tok| {
            let parts: Option<Vec<u32>> = tok.split('.').map(|p| p.parse().ok()).collect();
            parts.filter(|p| !p.is_empty())
        })
        .unwrap_or_default()
}

fn device_support(env: &Env, d: &mut Discovery, opts: &ScanOptions) {
    let xcode = env.library("Developer/Xcode");
    let Ok(platforms) = children(&xcode) else {
        return;
    };
    for platform in platforms
        .into_iter()
        .filter(|p| p.is_dir && !p.is_link && p.name.ends_with(" DeviceSupport"))
    {
        let mut entries: Vec<(Child, Vec<u32>, Option<i64>)> = Vec::new();
        for_children(env, d, &platform.path, |_, c| {
            if c.is_dir {
                let touched = [
                    mtime(&c.path),
                    mtime(&c.path.join("Info.plist")),
                    mtime(&c.path.join(".finalized")),
                ]
                .into_iter()
                .flatten()
                .max();
                let v = parse_version(&c.name);
                entries.push((c, v, touched));
            }
        });
        let newest = entries.iter().map(|(_, v, _)| v.clone()).max();
        let os = platform.name.trim_end_matches(" DeviceSupport").to_owned();
        for (c, v, touched) in entries {
            let label = format!("{os} {}", c.name);
            if Some(&v) == newest.as_ref() {
                d.skip(c.path, label, SkipReason::Newest, false);
            } else if !older_than(env, touched, opts.device_support_keep_days) {
                d.skip(c.path, label, SkipReason::Recent, false);
            } else {
                d.item(c.path, label, true).modified = touched;
            }
        }
    }
}

/// Simulator runtimes installed on this Mac, from CoreSimulator's own metadata (no `xcrun`).
/// `None` if none could be found, in which case no device is called unavailable.
fn installed_runtimes(env: &Env) -> Option<HashSet<String>> {
    let mut ids = HashSet::new();
    let cs = env.system_library("Developer/CoreSimulator");
    // Xcode 15+: runtime disk images registered in images.plist.
    if let Some(p) = plist::read(&cs.join("Images/images.plist"))
        && let Some(images) = p.get("images").and_then(|i| i.as_array())
    {
        for image in images {
            if let Some(id) = image
                .get("runtimeInfo")
                .and_then(|r| r.str("bundleIdentifier"))
            {
                ids.insert(id.to_owned());
            }
        }
    }
    let mut runtime_dirs = vec![cs.join("Profiles/Runtimes")];
    if let Ok(vols) = fs::read_dir(cs.join("Volumes")) {
        runtime_dirs.extend(vols.flatten().map(|v| {
            v.path()
                .join("Library/Developer/CoreSimulator/Profiles/Runtimes")
        }));
    }
    // Older Xcodes bundled their runtimes.
    for app in apps::app_bundles(env) {
        if let Ok(platforms) = fs::read_dir(app.join("Contents/Developer/Platforms")) {
            runtime_dirs.extend(platforms.flatten().map(|p| {
                p.path()
                    .join("Library/Developer/CoreSimulator/Profiles/Runtimes")
            }));
        }
    }
    for dir in runtime_dirs {
        let Ok(rd) = fs::read_dir(&dir) else { continue };
        for rt in rd.flatten() {
            if let Some(id) = plist::read(&rt.path().join("Contents/Info.plist"))
                .and_then(|p| p.str("CFBundleIdentifier").map(str::to_owned))
            {
                ids.insert(id);
            }
        }
    }
    (!ids.is_empty()).then_some(ids)
}

fn short_runtime(id: &str) -> String {
    id.rsplit('.')
        .next()
        .unwrap_or(id)
        .replacen('-', " ", 1)
        .replace('-', ".")
}

fn simulators(env: &Env, d: &mut Discovery) {
    let runtimes = installed_runtimes(env);
    for root in [
        env.library("Developer/CoreSimulator/Devices"),
        env.library("Developer/XCTestDevices"),
    ] {
        if fs::symlink_metadata(&root).is_err() {
            continue;
        }
        for_children(env, d, &root, |d, c| {
            if !c.is_dir {
                return;
            }
            let Some(p) = plist::read(&c.path.join("device.plist")) else {
                return;
            };
            let name = p.str("name").unwrap_or("Simulator").to_owned();
            let runtime = p.str("runtime").unwrap_or_default().to_owned();
            let deleted = p
                .get("isDeleted")
                .and_then(|v| v.as_bool())
                .unwrap_or(false);
            let missing = runtimes
                .as_ref()
                .is_some_and(|r| !runtime.is_empty() && !r.contains(&runtime));
            if deleted || missing {
                let why = if deleted {
                    "deleted device"
                } else {
                    "runtime not installed"
                };
                let item = d.item(
                    c.path,
                    format!("{name} ({})", short_runtime(&runtime)),
                    true,
                );
                item.note = Some(why.to_owned());
            }
        });
    }
    // dyld caches: <macOS build>/<runtime id>.<runtime build>.
    let dyld = env.library("Developer/CoreSimulator/Caches/dyld");
    if fs::symlink_metadata(&dyld).is_ok() {
        for_children(env, d, &dyld, |d, host| {
            if !host.is_dir {
                return;
            }
            if env.os_build.as_deref().is_some_and(|b| b != host.name) {
                d.item(
                    host.path,
                    format!("Simulator caches for macOS {}", host.name),
                    true,
                )
                .note = Some("built for an older macOS".to_owned());
                return;
            }
            let Some(runtimes) = &runtimes else { return };
            for_children(env, d, &host.path, |d, rt| {
                let id = rt
                    .name
                    .rsplit_once('.')
                    .map(|(id, _)| id)
                    .unwrap_or(&rt.name);
                if id.starts_with("com.apple.CoreSimulator.SimRuntime.") && !runtimes.contains(id) {
                    d.item(
                        rt.path,
                        format!("Simulator caches for {}", short_runtime(id)),
                        true,
                    )
                    .note = Some("runtime not installed".to_owned());
                }
            });
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_parse() {
        assert_eq!(parse_version("17.0 (21A329)"), vec![17, 0]);
        assert_eq!(parse_version("iPhone15,2 17.4.1 (21E236)"), vec![17, 4, 1]);
        assert_eq!(parse_version("weird"), Vec::<u32>::new());
    }

    #[test]
    fn essential_list() {
        assert!(is_essential_cache("CloudKit"));
        assert!(is_essential_cache("com.apple.iCloudHelper"));
        assert!(is_essential_cache("com.apple.e5rt.e5bundlecache"));
        assert!(!is_essential_cache("com.apple.helpd"));
        assert!(
            is_apple_cache("GeoServices")
                && is_apple_cache("com.apple.Safari")
                && !is_apple_cache("com.google.Chrome")
        );
    }

    #[test]
    fn runtime_names() {
        assert_eq!(
            short_runtime("com.apple.CoreSimulator.SimRuntime.iOS-17-0"),
            "iOS 17.0"
        );
        assert_eq!(
            short_runtime("com.apple.CoreSimulator.SimRuntime.watchOS-10-2"),
            "watchOS 10.2"
        );
    }
}
