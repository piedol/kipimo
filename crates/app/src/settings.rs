//! Preferences, stored in NSUserDefaults (`top.piedol.kipimo`), loaded once and
//! cached on the main thread. Changed through the Settings window, except the ignore
//! list, which Startup items changes (see [`set_ignored`]).

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use objc2_foundation::NSUserDefaults;

use crate::recommend::Hidden;
use crate::util::ns;

pub const GB: u64 = 1_000_000_000;

/// Choices offered in Settings.
pub const DISK_GB_CHOICES: [u32; 7] = [5, 10, 15, 20, 30, 50, 100];
pub const TRASH_GB_CHOICES: [u32; 6] = [1, 2, 5, 10, 20, 50];
pub const BLUETOOTH_PCT_CHOICES: [u8; 5] = [10, 15, 20, 25, 30];
pub const REFRESH_CHOICES: [f64; 2] = [1.0, 2.0];

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Panel refresh interval in seconds while it is open.
    pub refresh_secs: f64,
    /// Colour the menu-bar icon when something needs attention.
    pub tint_icon: bool,

    pub alert_disk: bool,
    pub disk_gb: u32,
    pub alert_trash: bool,
    pub trash_gb: u32,
    pub alert_bluetooth: bool,
    pub bluetooth_pct: u8,
    pub alert_drives: bool,
    pub alert_leftovers: bool,

    pub weekly: bool,
    /// 1 = Sunday … 7 = Saturday (NSCalendar's weekday numbering).
    pub weekly_weekday: u8,
    /// Minutes after midnight.
    pub weekly_minute: u16,
    /// When the last weekly summary went out (Unix seconds).
    pub weekly_last: Option<i64>,

    /// The drive whose tab the disk card shows (its mount point); the startup disk when unset.
    pub shown_drive: Option<String>,

    /// Recommendations the user has hidden.
    pub hidden: Vec<Hidden>,

    /// Problems the user chose to ignore in Startup items (keys from [`crate::ignore`]).
    pub ignored: Vec<String>,

    /// Ask GitHub once a day whether there's a newer Kipimo.
    pub check_updates: bool,
    /// When an update check last got an answer (Unix seconds); 0 = never.
    pub last_update_check: u64,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            refresh_secs: 2.0,
            tint_icon: true,
            alert_disk: true,
            disk_gb: 20,
            alert_trash: true,
            trash_gb: 2,
            alert_bluetooth: true,
            bluetooth_pct: 20,
            alert_drives: true,
            alert_leftovers: true,
            weekly: true,
            weekly_weekday: 1,
            weekly_minute: 10 * 60,
            weekly_last: None,
            shown_drive: None,
            hidden: Vec::new(),
            ignored: Vec::new(),
            check_updates: true,
            last_update_check: 0,
        }
    }
}

impl Settings {
    pub fn disk_bytes(&self) -> u64 {
        self.disk_gb as u64 * GB
    }
    pub fn trash_bytes(&self) -> u64 {
        self.trash_gb as u64 * GB
    }

    /// Clamp values read from disk to what Settings offers.
    pub fn sanitized(mut self) -> Settings {
        let d = Settings::default();
        if !REFRESH_CHOICES.contains(&self.refresh_secs) {
            self.refresh_secs = d.refresh_secs;
        }
        if !DISK_GB_CHOICES.contains(&self.disk_gb) {
            self.disk_gb = d.disk_gb;
        }
        if !TRASH_GB_CHOICES.contains(&self.trash_gb) {
            self.trash_gb = d.trash_gb;
        }
        if !BLUETOOTH_PCT_CHOICES.contains(&self.bluetooth_pct) {
            self.bluetooth_pct = d.bluetooth_pct;
        }
        if !(1..=7).contains(&self.weekly_weekday) {
            self.weekly_weekday = d.weekly_weekday;
        }
        if self.weekly_minute >= 24 * 60 {
            self.weekly_minute = d.weekly_minute;
        }
        self
    }

    fn load() -> Settings {
        let d = NSUserDefaults::standardUserDefaults();
        let has = |k: &str| d.objectForKey(&ns(k)).is_some();
        let b = |k: &str, def: bool| if has(k) { d.boolForKey(&ns(k)) } else { def };
        let i = |k: &str, def: i64| {
            if has(k) {
                d.integerForKey(&ns(k)) as i64
            } else {
                def
            }
        };
        let def = Settings::default();
        Settings {
            refresh_secs: if i("refreshSeconds", 2) == 1 {
                1.0
            } else {
                2.0
            },
            tint_icon: b("tintIcon", def.tint_icon),
            alert_disk: b("alertDisk", def.alert_disk),
            disk_gb: i("diskGB", def.disk_gb as i64) as u32,
            alert_trash: b("alertTrash", def.alert_trash),
            trash_gb: i("trashGB", def.trash_gb as i64) as u32,
            alert_bluetooth: b("alertBluetooth", def.alert_bluetooth),
            bluetooth_pct: i("bluetoothPercent", def.bluetooth_pct as i64).clamp(0, 100) as u8,
            alert_drives: b("alertDrives", def.alert_drives),
            alert_leftovers: b("alertLeftovers", def.alert_leftovers),
            weekly: b("weeklySummary", def.weekly),
            weekly_weekday: i("weeklyWeekday", def.weekly_weekday as i64).clamp(0, 9) as u8,
            weekly_minute: i("weeklyMinute", def.weekly_minute as i64).clamp(0, 9999) as u16,
            weekly_last: has("weeklyLast").then(|| i("weeklyLast", 0)),
            shown_drive: d.stringForKey(&ns(SHOWN_DRIVE_KEY)).map(|s| s.to_string()),
            hidden: strings(HIDDEN_KEY)
                .iter()
                .filter_map(|s| parse_hidden(s))
                .collect(),
            ignored: strings(IGNORED_KEY),
            check_updates: b("checkUpdates", def.check_updates),
            last_update_check: i("lastUpdateCheck", 0).max(0) as u64,
        }
        .sanitized()
    }

    /// Writes the ignore list alone. [`Settings::save`] leaves it out: the tools window runs
    /// in another process with its own copy of the settings, and a save from either process
    /// must not put back an older list.
    fn save_ignored(&self) {
        save_strings(IGNORED_KEY, &self.ignored);
    }

    fn save(&self) {
        let d = NSUserDefaults::standardUserDefaults();
        let int = |k: &str, v: i64| d.setInteger_forKey(v as isize, &ns(k));
        let boolean = |k: &str, v: bool| d.setBool_forKey(v, &ns(k));
        int("refreshSeconds", self.refresh_secs as i64);
        boolean("tintIcon", self.tint_icon);
        boolean("alertDisk", self.alert_disk);
        int("diskGB", self.disk_gb as i64);
        boolean("alertTrash", self.alert_trash);
        int("trashGB", self.trash_gb as i64);
        boolean("alertBluetooth", self.alert_bluetooth);
        int("bluetoothPercent", self.bluetooth_pct as i64);
        boolean("alertDrives", self.alert_drives);
        boolean("alertLeftovers", self.alert_leftovers);
        boolean("weeklySummary", self.weekly);
        int("weeklyWeekday", self.weekly_weekday as i64);
        int("weeklyMinute", self.weekly_minute as i64);
        match self.weekly_last {
            Some(t) => int("weeklyLast", t),
            None => d.removeObjectForKey(&ns("weeklyLast")),
        }
        match &self.shown_drive {
            // SAFETY: an NSString is a valid property-list value.
            Some(p) => unsafe { d.setObject_forKey(Some(&ns(p)), &ns(SHOWN_DRIVE_KEY)) },
            None => d.removeObjectForKey(&ns(SHOWN_DRIVE_KEY)),
        }
        let hidden: Vec<String> = self.hidden.iter().map(hidden_entry).collect();
        save_strings(HIDDEN_KEY, &hidden);
        boolean("checkUpdates", self.check_updates);
        int("lastUpdateCheck", self.last_update_check as i64);
    }
}

/// How a hidden recommendation is stored: "<day> <id>".
fn hidden_entry((id, day): &Hidden) -> String {
    format!("{day} {id}")
}

fn parse_hidden(s: &str) -> Option<Hidden> {
    let (day, id) = s.split_once(' ')?;
    Some((id.to_string(), day.parse().ok()?))
}

const IGNORED_KEY: &str = "ignoredIssues";
const EXCLUDED_KEY: &str = "excludedPaths";
const HIDDEN_UPDATES_KEY: &str = "hiddenUpdates";
const SHOWN_DRIVE_KEY: &str = "shownDrive";
const HIDDEN_KEY: &str = "hiddenRecommendations";

fn strings(key: &str) -> Vec<String> {
    NSUserDefaults::standardUserDefaults()
        .stringArrayForKey(&ns(key))
        .map(|a| a.iter().map(|s| s.to_string()).collect())
        .unwrap_or_default()
}

/// Stores a list of strings; an empty one is removed.
fn save_strings(key: &str, items: &[String]) {
    let d = NSUserDefaults::standardUserDefaults();
    if items.is_empty() {
        d.removeObjectForKey(&ns(key));
        return;
    }
    let items: Vec<_> = items.iter().map(|k| ns(k)).collect();
    let array = objc2_foundation::NSArray::from_retained_slice(&items);
    // SAFETY: an NSArray of NSStrings is a valid property-list value.
    unsafe { d.setObject_forKey(Some(&array), &ns(key)) };
}

thread_local! {
    static CURRENT: RefCell<Option<Settings>> = const { RefCell::new(None) };
}

/// A snapshot of the current settings.
pub fn get() -> Settings {
    CURRENT.with(|c| c.borrow_mut().get_or_insert_with(Settings::load).clone())
}

/// Change settings and persist them.
pub fn update(f: impl FnOnce(&mut Settings)) -> Settings {
    CURRENT.with(|c| {
        let mut c = c.borrow_mut();
        let s = c.get_or_insert_with(Settings::load);
        f(s);
        s.save();
        s.clone()
    })
}

/// What the user chose never to clean. Read from the defaults each time: the tools window
/// changes it, and the daily check (another process) follows it.
pub fn excluded_paths() -> Vec<PathBuf> {
    strings(EXCLUDED_KEY)
        .into_iter()
        .map(PathBuf::from)
        .collect()
}

/// Add or remove one of them.
pub fn set_excluded(path: &Path, excluded: bool) {
    set_listed(EXCLUDED_KEY, &path.to_string_lossy(), excluded);
}

/// The apps whose updates the user doesn't want to hear about, by path. Read each time too.
pub fn hidden_updates() -> Vec<PathBuf> {
    let paths = strings(HIDDEN_UPDATES_KEY).into_iter();
    paths.map(PathBuf::from).collect()
}

pub fn set_updates_hidden(app: &Path, hidden: bool) {
    set_listed(HIDDEN_UPDATES_KEY, &app.to_string_lossy(), hidden);
}

fn set_listed(key: &str, item: &str, listed: bool) {
    let mut list = strings(key);
    list.retain(|i| i != item);
    if listed {
        list.push(item.to_string());
    }
    save_strings(key, &list);
}

/// Replace the ignore list and persist it (only that key).
pub fn set_ignored(list: Vec<String>) {
    CURRENT.with(|c| {
        let mut c = c.borrow_mut();
        let s = c.get_or_insert_with(Settings::load);
        s.ignored = list;
        s.save_ignored();
    });
}

/// Take the ignore list the tools process just saved, without writing it again.
pub fn adopt_ignored(list: Vec<String>) {
    CURRENT.with(|c| {
        c.borrow_mut().get_or_insert_with(Settings::load).ignored = list;
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_match_the_scope() {
        let s = Settings::default();
        assert_eq!(s.disk_bytes(), 20 * GB);
        assert_eq!(s.trash_bytes(), 2 * GB);
        assert_eq!(s.bluetooth_pct, 20);
        assert!(
            s.alert_disk
                && s.alert_trash
                && s.alert_bluetooth
                && s.alert_drives
                && s.alert_leftovers
        );
        // Weekly summary: Sunday 10:00.
        assert!(s.weekly);
        // Updates: checked daily, never yet.
        assert!(s.check_updates);
        assert_eq!(s.last_update_check, 0);
        assert_eq!((s.weekly_weekday, s.weekly_minute), (1, 600));
        assert!(DISK_GB_CHOICES.contains(&s.disk_gb));
        assert!(TRASH_GB_CHOICES.contains(&s.trash_gb));
        assert!(BLUETOOTH_PCT_CHOICES.contains(&s.bluetooth_pct));
    }

    #[test]
    fn hidden_recommendations_survive_storage() {
        let s = ("leftovers:com.example.My App".to_string(), 20_816);
        assert_eq!(parse_hidden(&hidden_entry(&s)), Some(s));
        assert_eq!(parse_hidden("nonsense"), None);
    }

    #[test]
    fn sanitize_resets_out_of_range_values() {
        let s = Settings {
            disk_gb: 7,
            trash_gb: 0,
            bluetooth_pct: 99,
            weekly_weekday: 9,
            weekly_minute: 5000,
            refresh_secs: 0.1,
            ..Settings::default()
        }
        .sanitized();
        assert_eq!(s, Settings::default());
    }
}
