//! What Kipimo has learned from its tools: reclaimable junk, waiting updates,
//! suspicious startup items and apps that left files behind. The tools pages
//! report here as they finish; a daily check fills it in the background. It
//! feeds the panel's recommendations and the weekly summary.
//!
//! The background check runs in a child process (this executable with
//! [`WORKER_ARG`]) at background priority: a junk scan, the update check
//! (feeds cached for a day) and a startup-items scan. Whatever memory those
//! need goes away with the child, so the menu-bar process stays at its idle
//! footprint. The results are kept in the preferences, so a restart doesn't lose them.

use std::cell::RefCell;
use std::io::{BufRead, BufReader, Read};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use kipimo_clean::Env;
use kipimo_startup::{BtmSource, Flag, Inventory, StartupItem};
use kipimo_updates::{AppUpdate, Status};
use objc2_foundation::NSUserDefaults;
use serde::{Deserialize, Serialize};

use crate::recommend::Facts;
use crate::util::ns;
use crate::{page, util};

/// First argument that makes the executable run the background check and exit.
pub const WORKER_ARG: &str = "--kipimo-insights";
const LINE_PREFIX: &str = "KIPIMO-INSIGHTS ";
/// Where the results are kept, as JSON.
const STORE_KEY: &str = "insights";
/// How often the background check runs (seconds).
const DAILY: i64 = 24 * 3600;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    /// What a cleanup with the default ticks frees.
    pub junk_selected: Option<u64>,
    /// Apps with an update this Mac can install that they won't install by themselves.
    pub updates: Option<Vec<String>>,
    /// Startup items that are unsigned, invalidly signed or orphaned (not Apple's).
    pub suspicious: Option<Vec<Suspect>>,
    /// Every startup item that isn't Apple's.
    #[serde(default)]
    pub startup: Option<Vec<Entry>>,
    /// macOS let that scan read the login items (it needs Full Disk Access).
    #[serde(default)]
    pub logins_read: bool,
    /// The startup items were on screen, so none of them is news.
    #[serde(default)]
    pub startup_seen: bool,
    /// Time Machine's last backup (Unix seconds); only the background check reads it.
    #[serde(default)]
    pub backup: Option<i64>,
}

/// A startup item, by its stable id.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    pub name: String,
}

/// What outlives a restart.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
struct Known {
    summary: Summary,
    /// When the background check last finished (Unix seconds).
    checked_at: i64,
    /// Ids of the startup items seen so far.
    startup: Vec<String>,
    /// Whether launchd's items and the login items were ever read.
    scanned: [bool; 2],
    /// Those added since the user last looked.
    new_startup: Vec<Entry>,
}

impl Known {
    fn learn(&mut self, mut s: Summary) {
        if let Some(items) = s.startup.take() {
            self.note_startup(items, s.logins_read);
        }
        if std::mem::take(&mut s.startup_seen) {
            self.new_startup.clear();
        }
        self.summary.merge(s);
    }

    /// Finds the items that weren't there before. Login items (`btm:`) can only be read with
    /// Full Disk Access, so the first scan of either sort is the starting point, not news.
    fn note_startup(&mut self, items: Vec<Entry>, logins_read: bool) {
        let login = |id: &str| id.starts_with("btm:");
        let before = self.scanned;
        self.scanned = [true, before[1] || logins_read];
        self.new_startup
            .retain(|n| items.iter().any(|i| i.id == n.id));
        for item in items {
            if self.startup.contains(&item.id) {
                continue;
            }
            self.startup.push(item.id.clone());
            if before[login(&item.id) as usize] {
                self.new_startup.push(item);
            }
        }
    }

    fn load() -> Known {
        NSUserDefaults::standardUserDefaults()
            .stringForKey(&ns(STORE_KEY))
            .and_then(|j| serde_json::from_str(&j.to_string()).ok())
            .unwrap_or_default()
    }

    fn save(&self) {
        let json = serde_json::to_string(self).unwrap_or_default();
        // SAFETY: a string is a property-list value.
        unsafe {
            NSUserDefaults::standardUserDefaults()
                .setObject_forKey(Some(&ns(&json)), &ns(STORE_KEY))
        };
    }
}

/// A suspicious startup item, with the keys that ignore it (see [`crate::ignore`]). The keys
/// travel with the name so ignoring takes effect at once, without another scan.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Suspect {
    pub name: String,
    pub keys: Vec<String>,
    /// Altered since it was signed, or signed with a certificate macOS rejects.
    #[serde(default)]
    pub serious: bool,
}

impl Summary {
    /// The suspicious items the user hasn't ignored.
    fn suspects(&self, ignored: &[String]) -> Vec<Suspect> {
        self.suspicious
            .iter()
            .flatten()
            .filter(|s| !crate::ignore::covered(&s.keys, ignored))
            .cloned()
            .collect()
    }

    /// Keep what `other` doesn't know.
    pub fn merge(&mut self, other: Summary) {
        if other.junk_selected.is_some() {
            self.junk_selected = other.junk_selected;
        }
        if other.updates.is_some() {
            self.updates = other.updates;
        }
        if other.suspicious.is_some() {
            self.suspicious = other.suspicious;
        }
        if other.backup.is_some() {
            self.backup = other.backup;
        }
    }
}

/// An app moved to the Trash left files behind.
#[derive(Clone, Debug)]
pub struct Leftovers {
    pub bundle_id: String,
    pub name: String,
    pub count: usize,
    pub bytes: u64,
    /// Where the app went in the Trash (it may be gone since: emptied, or put back).
    pub bundle_path: std::path::PathBuf,
}

thread_local! {
    static KNOWN: RefCell<Known> = RefCell::new(Known::load());
    static LEFTOVERS: RefCell<Vec<Leftovers>> = const { RefCell::new(Vec::new()) };
}

static RUNNING: AtomicBool = AtomicBool::new(false);

pub fn summary() -> Summary {
    KNOWN.with(|k| k.borrow().summary.clone())
}

/// Something was learned. Pages run in the tools process, which passes it to the menu-bar app.
pub fn learn(s: Summary) {
    if crate::tools_process::is_child() {
        crate::tools_process::report_insights(&s);
        return;
    }
    change(|k| k.learn(s));
    crate::app::refresh_attention();
}

fn change(f: impl FnOnce(&mut Known)) {
    KNOWN.with(|k| {
        let mut k = k.borrow_mut();
        f(&mut k);
        k.save();
    });
}

pub fn junk_scanned(selected: u64) {
    learn(Summary {
        junk_selected: Some(selected),
        ..Summary::default()
    });
}

pub fn updates_checked(apps: &[AppUpdate]) {
    learn(Summary {
        updates: Some(waiting(apps)),
        ..Summary::default()
    });
}

/// The names of the apps whose update waits for the user.
fn waiting(apps: &[AppUpdate]) -> Vec<String> {
    let hidden = crate::settings::hidden_updates();
    apps.iter()
        .filter(|u| u.status == Status::UpdateAvailable)
        .filter(|u| !u.app.updates_itself && !hidden.contains(&u.app.path))
        .map(|u| u.app.name.clone())
        .collect()
}

/// Not Apple's, and unsigned, invalidly signed, untrusted or orphaned.
fn suspicious(items: &[StartupItem]) -> Vec<Suspect> {
    items
        .iter()
        .filter(|i| !i.is_apple())
        .filter(|i| {
            i.is_orphaned()
                || i.flags.iter().any(|f| {
                    matches!(
                        f,
                        Flag::Unsigned | Flag::InvalidSignature | Flag::UntrustedCertificate
                    )
                })
        })
        .map(|i| Suspect {
            name: i.name.clone(),
            keys: crate::ignore::item_keys(i),
            serious: i
                .flags
                .iter()
                .any(|f| matches!(f, Flag::InvalidSignature | Flag::UntrustedCertificate)),
        })
        .collect()
}

fn entries(items: &[StartupItem]) -> Vec<Entry> {
    items
        .iter()
        .filter(|i| !i.is_apple())
        .map(|i| Entry {
            id: i.id.clone(),
            name: i.name.clone(),
        })
        .collect()
}

/// What a finished scan says about the startup items.
fn startup_summary(inv: &Inventory) -> Summary {
    Summary {
        suspicious: Some(suspicious(&inv.items)),
        startup: Some(entries(&inv.items)),
        logins_read: matches!(inv.btm_source, BtmSource::Database(_) | BtmSource::SflTool),
        ..Summary::default()
    }
}

/// Startup items finished a scan and shows it.
pub fn startup_scanned(inv: &Inventory) {
    learn(Summary {
        startup_seen: true,
        ..startup_summary(inv)
    });
}

pub fn leftovers_found(l: Leftovers) {
    LEFTOVERS.with(|v| {
        let mut v = v.borrow_mut();
        v.retain(|x| x.bundle_id != l.bundle_id);
        v.push(l);
    });
    crate::app::refresh_attention();
}

/// The pending leftovers of an app (they stay listed until reviewed).
pub fn leftovers(bundle_id: &str) -> Option<Leftovers> {
    LEFTOVERS.with(|v| {
        v.borrow()
            .iter()
            .find(|x| x.bundle_id == bundle_id)
            .cloned()
    })
}

/// Re-check pending leftovers whose app is still in the Trash, at most every few minutes,
/// and drop any that are gone: files can disappear without a review (removed by hand, or
/// with the Terminal commands for an app's administrator-owned files).
pub fn revalidate_leftovers() {
    const EVERY: Duration = Duration::from_secs(300);
    thread_local! {
        static LAST: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
    }
    if LAST.with(|l| l.get()).is_some_and(|t| t.elapsed() < EVERY) {
        return;
    }
    let pending: Vec<(String, std::path::PathBuf)> = LEFTOVERS.with(|v| {
        v.borrow()
            .iter()
            .filter(|l| l.bundle_path.exists())
            .map(|l| (l.bundle_id.clone(), l.bundle_path.clone()))
            .collect()
    });
    if pending.is_empty() {
        return;
    }
    LAST.with(|l| l.set(Some(Instant::now())));
    for (id, path) in pending {
        page::spawn(
            page::Priority::Background,
            move || crate::leftover_check::check(&path),
            move |r| {
                let Ok(Some(found)) = r else { return };
                if found.count == 0 || found.other_copy {
                    util::log(format!("leftovers of {id} are gone"));
                    leftovers_reviewed(&id);
                    return;
                }
                LEFTOVERS.with(|v| {
                    if let Some(l) = v.borrow_mut().iter_mut().find(|l| l.bundle_id == id) {
                        l.count = found.count;
                        l.bytes = found.bytes;
                    }
                });
                crate::app::refresh_attention();
            },
        );
    }
}

pub fn leftovers_reviewed(bundle_id: &str) {
    if crate::tools_process::is_child() {
        crate::tools_process::report_reviewed(bundle_id);
        return;
    }
    LEFTOVERS.with(|v| v.borrow_mut().retain(|x| x.bundle_id != bundle_id));
    crate::app::refresh_attention();
}

/// What the recommendations need from here.
pub fn facts() -> Facts {
    let ignored = crate::settings::get().ignored;
    KNOWN.with(|s| {
        let s = s.borrow();
        let summary = &s.summary;
        Facts {
            junk: summary.junk_selected,
            updates: summary.updates.clone().unwrap_or_default(),
            suspects: summary.suspects(&ignored),
            new_startup: s.new_startup.iter().map(|e| e.name.clone()).collect(),
            leftovers: LEFTOVERS.with(|v| v.borrow().last().cloned()),
            backup_days: summary
                .backup
                .map(|t| (util::unix_now() - t).max(0) as u64 / 86_400),
            ..Facts::default()
        }
    })
}

/// The user has looked at the new startup items.
pub fn startup_seen() {
    change(|k| k.new_startup.clear());
}

// ── The background check (child process) ───────────────────────────────────

/// Child side: run the checks at background priority and print the summary.
pub fn worker_main() -> i32 {
    // SAFETY: lowers this process's own CPU and I/O priority.
    unsafe { libc::setpriority(libc::PRIO_DARWIN_PROCESS, 0, libc::PRIO_DARWIN_BG) };
    // If Kipimo quits, its end of the pipe closes: stop at once.
    std::thread::spawn(|| {
        let mut buf = [0u8; 64];
        while matches!(std::io::stdin().read(&mut buf), Ok(n) if n > 0) {}
        std::process::exit(0);
    });
    let cancel = AtomicBool::new(false);
    let fda = page::full_disk_access();
    let inv = kipimo_startup::scan(&kipimo_startup::ScanOptions::default(), &cancel, |_, _| {});
    let mut s = startup_summary(&inv);
    if let Ok(env) = Env::current_user() {
        let mut opts = crate::pages::clean::scan_options(fda != Some(false));
        // Only what starts ticked counts here, and the rest takes the longest to find.
        opts.categories.retain(|c| c.info().default_selected);
        let r = kipimo_clean::scan_junk(&env, &opts, &mut |_| {}, &cancel);
        s.junk_selected = Some(r.selected_bytes);
    }
    let report = kipimo_updates::scan(
        &crate::pages::updates::discover_options(),
        &crate::pages::updates::options(false),
        |_| {},
        &cancel,
    );
    s.updates = Some(waiting(&report.apps));
    s.backup = kipimo_sys::backup::last_backup();
    println!(
        "{LINE_PREFIX}{}",
        serde_json::to_string(&s).unwrap_or_default()
    );
    0
}

/// Parent side: run the check in a child and hand the summary to `done` on the main thread.
pub fn refresh(done: impl FnOnce(Summary) + Send + 'static) {
    if RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    page::spawn(
        page::Priority::Background,
        || -> Result<Summary, String> {
            let exe = std::env::current_exe().map_err(|e| e.to_string())?;
            let started = Instant::now();
            let mut child = Command::new(exe)
                .arg(WORKER_ARG)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::null())
                .spawn()
                .map_err(|e| e.to_string())?;
            let out = child.stdout.take().ok_or("no output")?;
            let mut summary = None;
            for line in BufReader::new(out).lines().map_while(Result::ok) {
                if let Some(json) = line.strip_prefix(LINE_PREFIX) {
                    summary = serde_json::from_str::<Summary>(json).ok();
                }
            }
            let _ = child.wait();
            util::log(format!(
                "background check took {:.1} s",
                started.elapsed().as_secs_f64()
            ));
            summary.ok_or_else(|| "the background check stopped early".into())
        },
        move |r| {
            RUNNING.store(false, Ordering::Release);
            match r {
                Ok(Ok(s)) => {
                    change(|k| {
                        k.checked_at = util::unix_now();
                        // It may have been switched off since.
                        k.summary.backup = None;
                    });
                    learn(s.clone());
                    done(s);
                }
                Ok(Err(e)) | Err(e) => {
                    util::log(format!("background check: {e}"));
                    done(summary());
                }
            }
        },
    );
}

thread_local! {
    /// When this process last started a check (Unix seconds).
    static LAST: std::cell::Cell<i64> = const { std::cell::Cell::new(0) };
    static LAUNCHED: Instant = Instant::now();
}

/// Called from the minute check: once a day, starting ten minutes after launch.
pub fn maybe_refresh() {
    let up = LAUNCHED.with(|l| l.elapsed());
    let now = util::unix_now();
    // A check that failed also waits a day.
    let last = KNOWN.with(|k| k.borrow().checked_at).max(LAST.get());
    if up > Duration::from_secs(600) && !(0..DAILY).contains(&(now - last)) {
        LAST.set(now);
        refresh(|_| {});
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn suspect(name: &str, keys: &[&str]) -> Suspect {
        Suspect {
            name: name.into(),
            keys: keys.iter().map(|k| k.to_string()).collect(),
            serious: false,
        }
    }

    #[test]
    fn learning_keeps_what_the_news_leaves_out() {
        let mut k = Known::default();
        k.learn(Summary {
            junk_selected: Some(5),
            updates: Some(vec!["Zoom".into()]),
            backup: Some(7),
            ..Summary::default()
        });
        k.learn(Summary {
            suspicious: Some(vec![suspect("helper", &["k"])]),
            ..Summary::default()
        });
        assert_eq!(k.summary.junk_selected, Some(5));
        assert_eq!(k.summary.updates, Some(vec!["Zoom".to_string()]));
        assert_eq!(k.summary.backup, Some(7));
        assert_eq!(k.summary.suspects(&[]), [suspect("helper", &["k"])]);
    }

    #[test]
    fn ignored_items_drop_out_of_the_recommendation() {
        let s = Summary {
            suspicious: Some(vec![
                suspect("helper", &["a", "b"]),
                suspect("agent", &["c"]),
            ]),
            ..Summary::default()
        };
        let left = |ignored: &[&str]| -> Vec<String> {
            let ignored: Vec<String> = ignored.iter().map(|k| k.to_string()).collect();
            s.suspects(&ignored).into_iter().map(|s| s.name).collect()
        };
        assert_eq!(left(&["c"]), ["helper"]);
        // Every problem of an item has to be ignored.
        assert_eq!(left(&["a", "c"]), ["helper"]);
        assert!(left(&["a", "b", "c"]).is_empty());
    }

    #[test]
    fn only_startup_items_added_later_are_news() {
        let items = |ids: &[&str]| Summary {
            logins_read: ids.iter().any(|id| id.starts_with("btm:")),
            startup: Some(
                ids.iter()
                    .map(|id| Entry {
                        id: id.to_string(),
                        name: id.to_string(),
                    })
                    .collect(),
            ),
            ..Summary::default()
        };
        let mut k = Known::default();
        let mut news = |s: Summary| -> Vec<String> {
            k.learn(s);
            k.new_startup.iter().map(|e| e.id.clone()).collect()
        };
        assert!(news(items(&[])).is_empty(), "the first scan");
        assert_eq!(news(items(&["launchd:a"])), ["launchd:a"]);
        k.new_startup.clear();
        let mut news = |s: Summary| -> Vec<String> {
            k.learn(s);
            k.new_startup.iter().map(|e| e.id.clone()).collect()
        };
        assert_eq!(news(items(&["launchd:a", "launchd:b"])), ["launchd:b"]);
        // Full Disk Access arrives: the login items were there all along.
        let all = ["launchd:a", "launchd:b", "btm:c"];
        assert_eq!(news(items(&all)), ["launchd:b"]);
        assert_eq!(news(items(&["launchd:a", "btm:c", "btm:d"])), ["btm:d"]);
        // Shown in Startup items, or coming back: not news.
        let seen = Summary {
            startup_seen: true,
            ..items(&["launchd:a", "btm:c", "btm:d"])
        };
        assert!(news(seen).is_empty());
        assert!(news(items(&all)).is_empty());
    }

    #[test]
    fn what_is_known_round_trips_as_json() {
        let k = Known {
            summary: Summary {
                junk_selected: Some(12_000_000_000),
                updates: Some(vec![]),
                suspicious: Some(vec![suspect("x", &["[\"item\",\"id\"]"])]),
                ..Summary::default()
            },
            checked_at: 1_792_922_400,
            startup: vec!["launchd:a".into()],
            scanned: [true, false],
            new_startup: vec![],
        };
        let json = serde_json::to_string(&k).unwrap();
        assert_eq!(serde_json::from_str::<Known>(&json).unwrap(), k);
    }
}
