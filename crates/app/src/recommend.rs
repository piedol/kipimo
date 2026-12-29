//! The panel's "Today's recommendation": the one suggestion most worth acting on now.
//!
//! [`candidates`] turns what Kipimo knows ([`Facts`]) into suggestions and [`pick`] takes the
//! best that isn't hidden. The bar for making one is that acting on it changes something the
//! user would notice, so space is only worth freeing when there is little of it or the gain is
//! large (see [`worth_freeing`]), and apps that update themselves are left to it.

use std::path::PathBuf;

use crate::actions::Action;
use crate::format;
use crate::i18n::{tr, trf, trn};
use crate::i18n_text::fill;
use crate::insights::{Leftovers, Suspect};
use crate::tools_window::Tab;

const GB: u64 = 1_000_000_000;

/// What the suggestions are made from.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    pub boot_free: Option<u64>,
    /// The startup disk is below the alert threshold (with hysteresis).
    pub disk_low: bool,
    /// The Trash on the startup disk: emptying another drive's frees nothing here.
    pub trash_bytes: Option<u64>,
    /// macOS won't let Kipimo read the Trash (no Full Disk Access yet).
    pub trash_unreadable: bool,
    /// What a cleanup with the default ticks frees.
    pub junk: Option<u64>,
    /// Apps with an update that they won't install by themselves.
    pub updates: Vec<String>,
    /// Startup items with something wrong that the user hasn't ignored.
    pub suspects: Vec<Suspect>,
    /// Startup items added since the user last looked.
    pub new_startup: Vec<String>,
    pub leftovers: Option<Leftovers>,
    /// Drives other than the startup disk.
    pub drives: Vec<Drive>,
    /// An app that has kept a core busy for long, out of sight.
    pub busy: Option<Busy>,
    /// Days since Time Machine last finished a backup, when it backs up by itself.
    pub backup_days: Option<u64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Drive {
    pub name: String,
    pub path: PathBuf,
    pub available: u64,
    pub total: u64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Busy {
    pub name: String,
    pub minutes: u32,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Recommendation {
    /// Stable per kind of suggestion ("trash", "disk", "leftovers:com.zoom.us"), so it can be
    /// hidden.
    pub id: String,
    pub title: String,
    pub detail: String,
    /// Button label and what it does.
    pub button: (String, Action),
    /// How urgent it is, then how much it frees. The highest wins.
    pub rank: (u8, u64),
    /// A problem rather than a suggestion: colours the menu-bar icon while pending.
    pub nag: bool,
    /// Looking at it is enough: once acted on, it rests for a week. Others go away by
    /// themselves when their cause does.
    pub rests: bool,
}

impl Recommendation {
    fn new(
        id: impl Into<String>,
        urgency: u8,
        title: String,
        detail: String,
        button: (String, Action),
    ) -> Recommendation {
        Recommendation {
            id: id.into(),
            title,
            detail,
            button,
            rank: (urgency, 0),
            nag: false,
            rests: false,
        }
    }
}

/// Whether freeing `bytes` would make a difference: anything sizeable when the disk is nearly
/// full, otherwise a tenth of the free space or 25 GB.
pub fn worth_freeing(bytes: u64, free: Option<u64>, disk_low: bool) -> bool {
    if disk_low {
        return bytes >= GB / 2;
    }
    bytes >= 25 * GB || (bytes >= GB && free.is_some_and(|f| bytes >= f / 10))
}

/// A drive other than the startup disk with little room left: under 5% and under 50 GB.
pub fn nearly_full(available: u64, total: u64) -> bool {
    available < (total / 20).min(50 * GB)
}

/// Every suggestion the facts support.
fn candidates(f: &Facts) -> Vec<Recommendation> {
    let mut v = Vec::new();
    let worth = |bytes: &u64| worth_freeing(*bytes, f.boot_free, f.disk_low);
    let first_three = |names: &[String]| names[..names.len().min(3)].join(", ");
    let clean = || (tr("Clean up"), Action::OpenTools(Tab::Clean));
    let empty_trash = || (tr("Empty Trash…"), Action::EmptyTrash);
    let review = |tab| (tr("Review"), Action::OpenTools(tab));

    if let Some(free) = f.boot_free.filter(|_| f.disk_low) {
        let title = trf(
            "Only {size} left on your startup disk",
            &[("size", &format::bytes(free))],
        );
        let junk = f.junk.filter(worth);
        let trash = f.trash_bytes.filter(worth);
        let (detail, button) = match (junk, trash) {
            (junk, Some(trash)) if Some(trash) > junk => (
                trf(
                    "Empty the Trash to get {size} back.",
                    &[("size", &format::bytes(trash))],
                ),
                empty_trash(),
            ),
            (Some(junk), _) => (
                trf(
                    "Kipimo found {size} of junk to clean up.",
                    &[("size", &format::bytes(junk))],
                ),
                clean(),
            ),
            _ => (
                tr("Clean up caches, logs and other junk to make room."),
                clean(),
            ),
        };
        v.push(Recommendation {
            nag: true,
            ..Recommendation::new("disk", 100, title, detail, button)
        });
    }

    if let Some(first) = f.suspects.first() {
        let (title, detail) = if f.suspects.len() == 1 {
            (
                trf("{item} needs a look", &[("item", &first.name)]),
                tr("It starts on its own, and something is wrong with it."),
            )
        } else {
            let names: Vec<String> = f.suspects.iter().map(|s| s.name.clone()).collect();
            let n = names.len() as u64;
            (
                trn(
                    n,
                    "{n} startup item needs a look",
                    "{n} startup items need a look",
                ),
                first_three(&names),
            )
        };
        let serious = f.suspects.iter().any(|s| s.serious);
        // Hiding the mild one must not silence the other.
        let (id, urgency) = if serious {
            ("startup-serious", 90)
        } else {
            ("startup", 45)
        };
        v.push(Recommendation {
            nag: serious,
            rests: !serious,
            ..Recommendation::new(id, urgency, title, detail, review(Tab::Startup))
        });
    }

    if let Some(l) = &f.leftovers {
        let title = trf("Leftovers from {app} found", &[("app", &l.name)]);
        // Administrator-owned files can't be measured; don't claim "0 bytes".
        let detail = if l.bytes == 0 {
            trn(l.count as u64, "{n} file", "{n} files")
        } else {
            fill(
                &trn(l.count as u64, "{n} file, {size}", "{n} files, {size}"),
                &[("size", &format::bytes(l.bytes))],
            )
        };
        let id = format!("leftovers:{}", l.bundle_id);
        let button = (tr("Review"), Action::ReviewLeftovers(l.bundle_id.clone()));
        v.push(Recommendation::new(id, 80, title, detail, button));
    }

    if let Some(b) = &f.busy {
        let title = trf(
            "{app} has been busy for {time}",
            &[("app", &b.name), ("time", &format::minutes(b.minutes))],
        );
        let detail = tr("It keeps a processor core working in the background.");
        let button = (tr("Quit…"), Action::QuitBusyApp);
        let id = format!("busy:{}", b.name);
        v.push(Recommendation::new(id, 75, title, detail, button));
    }

    if let Some(bytes) = f.trash_bytes.filter(worth) {
        let title = trf("Trash is {size}", &[("size", &format::bytes(bytes))]);
        let detail = tr("Empty it to get that space back.");
        v.push(Recommendation {
            rank: (60, bytes),
            ..Recommendation::new("trash", 60, title, detail, empty_trash())
        });
    }

    if let Some(bytes) = f.junk.filter(worth) {
        let title = trf(
            "Clean up {size} of junk",
            &[("size", &format::bytes(bytes))],
        );
        let detail = tr("Caches and logs; they rebuild.");
        v.push(Recommendation {
            rank: (60, bytes),
            ..Recommendation::new("junk", 60, title, detail, clean())
        });
    }

    if let Some(first) = f.new_startup.first() {
        let (title, detail) = if f.new_startup.len() == 1 {
            (
                trf("{item} now starts on its own", &[("item", first)]),
                tr("Added since you last looked at your startup items."),
            )
        } else {
            (
                trn(
                    f.new_startup.len() as u64,
                    "{n} item now starts on its own",
                    "{n} items now start on their own",
                ),
                first_three(&f.new_startup),
            )
        };
        let button = review(Tab::Startup);
        v.push(Recommendation::new(NEW_STARTUP, 55, title, detail, button));
    }

    if let Some(days) = f.backup_days.filter(|d| *d > 10) {
        let title = trn(
            days,
            "Your last backup was {n} day ago",
            "Your last backup was {n} days ago",
        );
        let detail = tr("Connect your Time Machine drive to back up again.");
        let button = (tr("Open"), Action::OpenUrl(TIME_MACHINE_URL.into()));
        v.push(Recommendation::new("backup", 50, title, detail, button));
    }

    let full = |d: &&Drive| nearly_full(d.available, d.total);
    for d in f.drives.iter().filter(full) {
        let title = trf(
            "Only {size} left on {drive}",
            &[("size", &format::bytes(d.available)), ("drive", &d.name)],
        );
        let detail = tr("See which folders fill it up.");
        let button = (tr("Scan"), Action::ScanFolder(d.path.clone()));
        let id = format!("drive:{}", d.name);
        v.push(Recommendation {
            rests: true,
            ..Recommendation::new(id, 40, title, detail, button)
        });
    }

    if let Some(first) = f.updates.first() {
        let title = if f.updates.len() == 1 {
            trf("{app} has an update", &[("app", first)])
        } else {
            trn(
                f.updates.len() as u64,
                "{n} app update is waiting",
                "{n} app updates are waiting",
            )
        };
        let detail = first_three(&f.updates);
        v.push(Recommendation {
            rests: true,
            ..Recommendation::new("updates", 30, title, detail, review(Tab::Updates))
        });
    }

    if f.trash_unreadable {
        let title = tr("Let Kipimo see the Trash");
        let detail = tr("It needs Full Disk Access for that.");
        let button = (tr("Allow…"), Action::OpenUrl(FULL_DISK_ACCESS_URL.into()));
        v.push(Recommendation::new(
            "trash-access",
            5,
            title,
            detail,
            button,
        ));
    }
    v
}

/// The id of the "new startup item" suggestion, which goes away once seen.
const NEW_STARTUP: &str = "new-startup";

/// System Settings › Privacy & Security › Full Disk Access.
pub const FULL_DISK_ACCESS_URL: &str =
    "x-apple.systempreferences:com.apple.settings.PrivacySecurity.extension?Privacy_AllFiles";
/// System Settings › General › Time Machine.
const TIME_MACHINE_URL: &str =
    "x-apple.systempreferences:com.apple.Time-Machine-Settings.extension";

/// A hidden suggestion: its id and the local day number it may come back on.
pub type Hidden = (String, i64);

/// The best suggestion that isn't hidden on `today`.
fn pick(facts: &Facts, hidden: &[Hidden], today: i64) -> Option<Recommendation> {
    candidates(facts)
        .into_iter()
        .filter(|r| {
            !hidden
                .iter()
                .any(|(id, until)| *id == r.id && today < *until)
        })
        .max_by_key(|r| r.rank)
}

/// The current recommendation.
pub fn current(facts: &Facts) -> Option<Recommendation> {
    pick(facts, &crate::settings::get().hidden, today())
}

/// How long to hide a suggestion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rest {
    Day,
    Week,
    Forever,
}

impl Rest {
    pub const ALL: [Rest; 3] = [Rest::Day, Rest::Week, Rest::Forever];

    pub fn title(self) -> String {
        match self {
            Rest::Day => tr("Until Tomorrow"),
            Rest::Week => tr("For a Week"),
            Rest::Forever => tr("Don't Suggest This Again"),
        }
    }

    fn until(self, today: i64) -> i64 {
        match self {
            Rest::Day => today + 1,
            Rest::Week => today + 7,
            Rest::Forever => i64::MAX,
        }
    }
}

pub fn hide(id: &str, rest: Rest) {
    let today = today();
    crate::settings::update(|s| add_hidden(&mut s.hidden, id, rest.until(today), today));
}

/// Whether any suggestion is hidden now.
pub fn any_hidden() -> bool {
    let today = today();
    let hidden = crate::settings::get().hidden;
    hidden.iter().any(|(_, until)| *until > today)
}

/// The user clicked the suggestion's button.
pub fn acted_on(r: &Recommendation) {
    if r.id == NEW_STARTUP {
        crate::insights::startup_seen();
    } else if r.rests {
        hide(&r.id, Rest::Week);
    }
}

/// Adds or replaces an entry, and drops those that have run out.
fn add_hidden(list: &mut Vec<Hidden>, id: &str, until: i64, today: i64) {
    list.retain(|(other, until)| *until > today && other != id);
    list.push((id.to_string(), until));
}

/// Local day number (days since 1970-01-01 in local time).
fn today() -> i64 {
    let now = crate::util::unix_now();
    (now + crate::weekly::local_offset(now)).div_euclid(86_400)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn best(f: &Facts) -> Option<String> {
        pick(f, &[], 0).map(|r| r.id)
    }

    /// A healthy Mac: half of a 2 TB disk is free.
    fn healthy() -> Facts {
        Facts {
            boot_free: Some(1000 * GB),
            ..Facts::default()
        }
    }

    /// A nearly full startup disk.
    fn full() -> Facts {
        Facts {
            boot_free: Some(14 * GB),
            disk_low: true,
            ..Facts::default()
        }
    }

    #[test]
    fn plenty_of_space_makes_junk_and_trash_unimportant() {
        let f = Facts {
            junk: Some(3 * GB),
            trash_bytes: Some(4 * GB),
            ..healthy()
        };
        assert_eq!(best(&f), None);
        // The same amounts matter when 30 GB are free.
        let f = Facts {
            boot_free: Some(30 * GB),
            ..f
        };
        assert_eq!(best(&f).as_deref(), Some("trash"));
    }

    #[test]
    fn a_large_gain_is_worth_it_on_any_disk() {
        let f = Facts {
            junk: Some(40 * GB),
            trash_bytes: Some(30 * GB),
            ..healthy()
        };
        assert_eq!(best(&f).as_deref(), Some("junk"), "the one that frees more");
    }

    #[test]
    fn worth_freeing_depends_on_what_is_free() {
        assert!(!worth_freeing(3 * GB, Some(1000 * GB), false));
        assert!(worth_freeing(3 * GB, Some(30 * GB), false));
        assert!(!worth_freeing(GB / 2, Some(3 * GB), false));
        assert!(worth_freeing(GB / 2, Some(3 * GB), true));
        assert!(!worth_freeing(3 * GB, None, false));
    }

    #[test]
    fn a_full_disk_comes_first_and_says_what_can_go() {
        let f = Facts {
            junk: Some(6 * GB),
            trash_bytes: Some(4 * GB),
            ..full()
        };
        let r = pick(&f, &[], 0).unwrap();
        assert_eq!((r.id.as_str(), r.nag), ("disk", true));
        assert_eq!(r.title, "Only 14 GB left on your startup disk");
        assert_eq!(
            r.detail,
            format!(
                "Kipimo found 6{}0 GB of junk to clean up.",
                format::decimal_separator()
            )
        );
        let f = Facts {
            trash_bytes: Some(9 * GB),
            ..f
        };
        assert_eq!(pick(&f, &[], 0).unwrap().button.1, Action::EmptyTrash);
        assert_eq!(
            pick(&full(), &[], 0).unwrap().detail,
            "Clean up caches, logs and other junk to make room."
        );
    }

    #[test]
    fn only_problems_colour_the_icon() {
        let suspect = |serious| Suspect {
            name: "helper".into(),
            keys: vec![],
            serious,
        };
        let f = Facts {
            suspects: vec![suspect(false)],
            new_startup: vec!["Zoom".into()],
            leftovers: Some(Leftovers {
                bundle_id: "us.zoom.xos".into(),
                name: "Zoom".into(),
                count: 3,
                bytes: 0,
                bundle_path: PathBuf::new(),
            }),
            drives: vec![Drive {
                name: "Backup".into(),
                path: "/Volumes/Backup".into(),
                available: GB,
                total: 1000 * GB,
            }],
            updates: vec!["iTerm".into()],
            backup_days: Some(30),
            busy: Some(Busy {
                name: "node".into(),
                minutes: 45,
            }),
            trash_unreadable: true,
            ..healthy()
        };
        let all = candidates(&f);
        assert_eq!(all.len(), 8);
        assert!(all.iter().all(|r| !r.nag));
        let f = Facts {
            suspects: vec![suspect(false), suspect(true)],
            ..f
        };
        // Even when the mild ones were hidden for good.
        let hidden = [("startup".to_string(), i64::MAX)];
        let r = pick(&f, &hidden, 0).unwrap();
        assert_eq!((r.id.as_str(), r.nag), ("startup-serious", true));
    }

    #[test]
    fn a_recent_backup_needs_nothing() {
        let days = |d| Facts {
            backup_days: Some(d),
            ..healthy()
        };
        assert_eq!(best(&days(10)), None);
        assert_eq!(best(&days(11)).as_deref(), Some("backup"));
    }

    #[test]
    fn drives_fill_up_in_proportion() {
        assert!(nearly_full(10 * GB, 500 * GB));
        assert!(!nearly_full(30 * GB, 500 * GB));
        // 5% of a big drive is still a lot of room.
        assert!(!nearly_full(120 * GB, 4000 * GB));
        assert!(nearly_full(40 * GB, 4000 * GB));
        assert!(!nearly_full(0, 0));
    }

    #[test]
    fn hidden_suggestions_stay_away_until_their_day() {
        let f = Facts {
            trash_bytes: Some(9 * GB),
            ..full()
        };
        let mut hidden = Vec::new();
        add_hidden(&mut hidden, "junk", Rest::Day.until(0), 0);
        add_hidden(&mut hidden, "disk", Rest::Week.until(1), 1);
        add_hidden(&mut hidden, "trash", Rest::Day.until(1), 1);
        add_hidden(&mut hidden, "trash", Rest::Forever.until(1), 1);
        // Yesterday's has run out, and none is listed twice.
        assert_eq!(
            hidden,
            [("disk".to_string(), 8), ("trash".to_string(), i64::MAX)]
        );
        assert_eq!(pick(&f, &hidden, 7), None);
        assert_eq!(pick(&f, &hidden, 8).unwrap().id, "disk");
        assert_eq!(pick(&f, &hidden[1..], 7).unwrap().id, "disk");
    }
}
