//! The environment every tool runs against: which home folder, which system root, and the
//! providers for anything that touches the live system (running apps, the Trash, code signatures,
//! Spotlight). Tests build an [`Env`] on a temp folder with fakes; only
//! [`Env::current_user`] points at the real Mac.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::SystemTime;

use kipimo_core::trash::{NoTrash, SystemTrash, Trasher};

use crate::native::{self, Process, RunningApp, SigningInfo};

/// Lists running apps (and processes). Mock it in tests.
pub trait RunningApps: Send + Sync {
    fn snapshot(&self) -> Vec<RunningApp>;

    /// Every running process, to tell whether a cache or a tool's folder is in use.
    fn processes(&self) -> Vec<Process> {
        Vec::new()
    }
}

/// Reads a bundle's code signature.
pub trait SigningReader: Send + Sync {
    fn read(&self, bundle: &Path) -> Option<SigningInfo>;
}

/// Reads when an app was last used (Unix seconds).
pub trait LastUsedReader: Send + Sync {
    fn last_used(&self, bundle: &Path) -> Option<i64>;
}

/// The live process list (libproc).
pub struct SystemRunningApps;
impl RunningApps for SystemRunningApps {
    fn snapshot(&self) -> Vec<RunningApp> {
        native::running_apps()
    }

    fn processes(&self) -> Vec<Process> {
        native::processes()
    }
}

/// A fixed list of running apps (for tests, or "nothing is running").
#[derive(Default, Clone)]
pub struct StaticRunningApps(pub Vec<RunningApp>);
impl RunningApps for StaticRunningApps {
    fn snapshot(&self) -> Vec<RunningApp> {
        self.0.clone()
    }
}

/// Fixed apps and processes (for tests).
#[derive(Default, Clone)]
pub struct StaticProcesses {
    pub apps: Vec<RunningApp>,
    pub processes: Vec<Process>,
}
impl RunningApps for StaticProcesses {
    fn snapshot(&self) -> Vec<RunningApp> {
        self.apps.clone()
    }

    fn processes(&self) -> Vec<Process> {
        self.processes.clone()
    }
}

/// Code signatures read from each bundle's main executable (see the `codesig` module for why
/// this doesn't go through the Security framework).
pub struct SystemSigning;
impl SigningReader for SystemSigning {
    fn read(&self, bundle: &Path) -> Option<SigningInfo> {
        crate::codesig::read_bundle(bundle)
    }
}

/// No signing information (unsigned everything).
pub struct NoSigning;
impl SigningReader for NoSigning {
    fn read(&self, _bundle: &Path) -> Option<SigningInfo> {
        None
    }
}

/// Spotlight's `kMDItemLastUsedDate`.
pub struct SpotlightLastUsed;
impl LastUsedReader for SpotlightLastUsed {
    fn last_used(&self, bundle: &Path) -> Option<i64> {
        kipimo_core::spotlight::last_used(bundle)
    }
}

/// No last-used dates.
pub struct NoLastUsed;
impl LastUsedReader for NoLastUsed {
    fn last_used(&self, _bundle: &Path) -> Option<i64> {
        None
    }
}

/// Whether macOS knows an app by its bundle ID, wherever it is (other drives included).
pub trait InstalledApps: Send + Sync {
    fn knows(&self, bundle_id: &str) -> bool;
}

/// Launch Services' database.
pub struct LaunchServices;
impl InstalledApps for LaunchServices {
    fn knows(&self, bundle_id: &str) -> bool {
        native::app_known(bundle_id)
    }
}

/// Knows no app.
pub struct NoneInstalled;
impl InstalledApps for NoneInstalled {
    fn knows(&self, _bundle_id: &str) -> bool {
        false
    }
}

/// Where and how the tools run.
#[derive(Clone)]
pub struct Env {
    /// The user's home folder. Every cleanup and leftover path lives under it.
    pub home: PathBuf,
    /// `/` on a real Mac. Used for `/Library` (reported, never touched), `/System` and CoreSimulator
    /// runtime metadata.
    pub system_root: PathBuf,
    /// Folders that hold installed apps (scanned one level deep).
    pub app_dirs: Vec<PathBuf>,
    /// The user's Trash folders, the one at home first.
    pub trash_folders: Vec<PathBuf>,
    /// The macOS build (`kern.osversion`), used to spot stale simulator caches.
    pub os_build: Option<String>,
    /// "Now" for age rules.
    pub now: SystemTime,
    /// Worker threads for size walks.
    pub threads: usize,
    /// Kipimo's own bundle ID: never offered for uninstall.
    pub own_bundle_id: Option<String>,
    pub running: Arc<dyn RunningApps>,
    pub trash: Arc<dyn Trasher>,
    pub signing: Arc<dyn SigningReader>,
    pub last_used: Arc<dyn LastUsedReader>,
    pub installed: Arc<dyn InstalledApps>,
}

impl Env {
    /// An environment rooted at `home` and `system_root` with inert providers: nothing running,
    /// no Trash (every move is refused), no signatures, no Spotlight. Swap providers as needed.
    pub fn new(home: impl Into<PathBuf>, system_root: impl Into<PathBuf>) -> Env {
        let home = home.into();
        let system_root = system_root.into();
        Env {
            trash_folders: vec![home.join(".Trash")],
            app_dirs: vec![system_root.join("Applications"), home.join("Applications")],
            home,
            system_root,
            os_build: None,
            now: SystemTime::now(),
            threads: default_threads(),
            own_bundle_id: None,
            running: Arc::new(StaticRunningApps::default()),
            trash: Arc::new(NoTrash),
            signing: Arc::new(NoSigning),
            last_used: Arc::new(NoLastUsed),
            installed: Arc::new(NoneInstalled),
        }
    }

    /// The real Mac for the current user: home from the password database, `/` as system root,
    /// live process list, the real Trash, embedded code signatures and Spotlight.
    pub fn current_user() -> std::io::Result<Env> {
        let home = kipimo_core::home_dir()
            .ok_or_else(|| std::io::Error::other("couldn't find the user's home folder"))?;
        let root = kipimo_core::fake_root().unwrap_or_else(|| PathBuf::from("/"));
        let mut env = Env::new(home, root);
        env.trash_folders = kipimo_core::empty::folders();
        env.os_build = native::os_build();
        env.own_bundle_id = own_bundle_id();
        env.running = Arc::new(SystemRunningApps);
        env.trash = Arc::new(SystemTrash);
        env.signing = Arc::new(SystemSigning);
        env.last_used = Arc::new(SpotlightLastUsed);
        env.installed = Arc::new(LaunchServices);
        Ok(env)
    }

    /// `~/Library/<rel>`.
    pub fn library(&self, rel: &str) -> PathBuf {
        self.home.join("Library").join(rel)
    }

    /// `/Library/<rel>` under the system root.
    pub fn system_library(&self, rel: &str) -> PathBuf {
        self.system_root.join("Library").join(rel)
    }
}

fn default_threads() -> usize {
    std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4)
        .clamp(2, 8)
}

fn own_bundle_id() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let bundle = kipimo_core::enclosing_app(&exe)?;
    crate::apps::BundleInfo::read(&bundle)?.bundle_id
}
