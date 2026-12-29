//! Tool A: the cleanup scanner. Finds known junk, sizes it, and moves what the user ticks to the
//! Trash.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::apps;
use crate::env::Env;
use crate::leftovers::{eq_ic, id_or_child};
use crate::native::{Process, RunningApp};
use crate::plist;
use crate::trash::{self, Zone};
use crate::types::{ItemResult, Risk, SkipReason};
use kipimo_core::size::{self, SizeTotals, WalkEvent};

mod discover;
mod extra;

use discover::{Discovery, Live, discover};

pub use discover::BIG_ITEM;

/// A junk category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CategoryId {
    AppCaches,
    SystemCaches,
    Logs,
    XcodeDerivedData,
    XcodeArchives,
    XcodeDeviceSupport,
    XcodeSimulators,
    DeveloperCaches,
    ProjectBuilds,
    Installers,
    GoneApps,
    MailDownloads,
    IosBackups,
    Trash,
}

/// What the UI does with a category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CategoryAction {
    /// Ticked items go to the Trash through [`clean`].
    MoveToTrash,
    /// Report only: the Trash is emptied on its own, after asking (`kipimo_core::empty`).
    EmptyTrash,
}

/// Static facts about a category.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct CategoryInfo {
    pub id: CategoryId,
    pub title: &'static str,
    pub description: &'static str,
    pub risk: Risk,
    /// Whether the category starts ticked.
    pub default_selected: bool,
    pub action: CategoryAction,
}

impl CategoryId {
    /// Every category, in display order.
    pub const ALL: [CategoryId; 14] = [
        CategoryId::AppCaches,
        CategoryId::SystemCaches,
        CategoryId::Logs,
        CategoryId::XcodeDerivedData,
        CategoryId::XcodeArchives,
        CategoryId::XcodeDeviceSupport,
        CategoryId::XcodeSimulators,
        CategoryId::DeveloperCaches,
        CategoryId::ProjectBuilds,
        CategoryId::Installers,
        CategoryId::GoneApps,
        CategoryId::MailDownloads,
        CategoryId::IosBackups,
        CategoryId::Trash,
    ];

    pub fn info(self) -> CategoryInfo {
        use CategoryAction::*;
        let (title, description, risk, default_selected, action) = match self {
            CategoryId::AppCaches => (
                "App caches",
                "Files apps keep in ~/Library/Caches to start faster. Apps rebuild them as needed. Caches of apps that are running are left alone.",
                Risk::Low,
                true,
                MoveToTrash,
            ),
            CategoryId::SystemCaches => (
                "macOS caches",
                "Caches of macOS's own services (com.apple.*). macOS rebuilds them, sometimes slowly. Caches that hold sync, sign-in or download state (CloudKit, iCloud, App Store, Photos analysis and similar) are never offered.",
                Risk::Medium,
                false,
                MoveToTrash,
            ),
            CategoryId::Logs => (
                "Logs and crash reports",
                "App logs in ~/Library/Logs and crash reports in DiagnosticReports. Only useful when troubleshooting.",
                Risk::Low,
                true,
                MoveToTrash,
            ),
            CategoryId::XcodeDerivedData => (
                "Xcode build data",
                "DerivedData: intermediate build products and indexes. Xcode rebuilds them on the next build. Skipped while Xcode is running.",
                Risk::Low,
                true,
                MoveToTrash,
            ),
            CategoryId::XcodeArchives => (
                "Old Xcode archives",
                "Archives older than the age limit. They hold the dSYMs needed to read crash reports from builds you shipped, so they start unticked.",
                Risk::Medium,
                false,
                MoveToTrash,
            ),
            CategoryId::XcodeDeviceSupport => (
                "Old device symbols",
                "iOS, watchOS, tvOS and visionOS DeviceSupport for versions no device has used recently. The newest version per platform is kept; Xcode copies symbols again when a device connects.",
                Risk::Low,
                true,
                MoveToTrash,
            ),
            CategoryId::XcodeSimulators => (
                "Unavailable simulators",
                "Simulators that can't boot any more. Devices whose runtime is no longer installed, deleted devices, and simulator caches for runtimes or macOS versions that are gone.",
                Risk::Low,
                true,
                MoveToTrash,
            ),
            CategoryId::DeveloperCaches => (
                "Developer caches",
                "Package downloads kept by Homebrew, npm, Yarn, pnpm, Cargo, pip, Gradle, CocoaPods and Go. Tools download them again when needed. Finish running builds first.",
                Risk::Low,
                true,
                MoveToTrash,
            ),
            CategoryId::ProjectBuilds => (
                "Project build folders",
                "node_modules, target and the like, in projects untouched for a month. The next build makes them again, which can take a while.",
                Risk::Medium,
                false,
                MoveToTrash,
            ),
            CategoryId::Installers => (
                "Old installers",
                "Disk images and packages in Downloads and on the Desktop, over a month old. Check that you can download them again.",
                Risk::Medium,
                false,
                MoveToTrash,
            ),
            CategoryId::GoneApps => (
                "Leftovers of removed apps",
                "Settings and data of apps no longer on this Mac, unused for two months. You'd miss them if you install the app again.",
                Risk::High,
                false,
                MoveToTrash,
            ),
            CategoryId::MailDownloads => (
                "Mail downloads",
                "Copies of attachments Mail saved when you opened them. The originals stay in your mailboxes.",
                Risk::Low,
                true,
                MoveToTrash,
            ),
            CategoryId::IosBackups => (
                "Old iPhone and iPad backups",
                "Local device backups older than the age limit. Never ticked: a backup can be the only copy of a device's messages, photos and health data. Tick one only if that device is backed up elsewhere, for example in iCloud.",
                Risk::High,
                false,
                MoveToTrash,
            ),
            CategoryId::Trash => (
                "Trash",
                "What's already in the Trash. Emptying it can't be undone.",
                Risk::Low,
                false,
                EmptyTrash,
            ),
        };
        CategoryInfo {
            id: self,
            title,
            description,
            risk,
            default_selected,
            action,
        }
    }
}

/// One cleanable item (a folder or file moved as a whole).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct JunkItem {
    pub category: CategoryId,
    pub path: PathBuf,
    /// A short display name.
    pub label: String,
    /// Allocated bytes.
    pub bytes: u64,
    /// Bytes in files that have other hard links: moving the item doesn't free them.
    pub linked_bytes: u64,
    pub files: u64,
    pub default_selected: bool,
    pub note: Option<String>,
    pub modified_unix: Option<i64>,
    /// Folders inside it that couldn't be read (its size is a lower bound).
    pub unreadable: u64,
}

/// Something the scan saw but doesn't offer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SkippedEntry {
    pub path: PathBuf,
    pub label: String,
    pub reason: SkipReason,
    /// Measured only where it helps (an app's cache that's in use, a recent backup).
    pub bytes: Option<u64>,
}

/// One category's result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CategoryReport {
    #[serde(flatten)]
    pub info: CategoryInfo,
    /// Largest first.
    pub items: Vec<JunkItem>,
    pub skipped: Vec<SkippedEntry>,
    pub total_bytes: u64,
    /// The total of the items ticked by default.
    pub selected_bytes: u64,
    /// Folders that couldn't be read, across all items.
    pub unreadable: u64,
    /// The category's folder itself couldn't be read: Kipimo likely needs Full Disk Access.
    pub root_unreadable: bool,
    /// False if the scan was cancelled before this category finished.
    pub complete: bool,
}

/// The result of [`scan_junk`].
#[derive(Debug, Clone, Serialize)]
pub struct JunkReport {
    /// In display order.
    pub categories: Vec<CategoryReport>,
    /// The total of every cleanable item (the Trash excluded).
    pub total_bytes: u64,
    /// The total of the items ticked by default (what the weekly summary reports).
    pub selected_bytes: u64,
    pub cancelled: bool,
    pub elapsed_ms: u64,
    /// More hard-linked files than the dedupe table holds; sizes may count some twice.
    pub hardlink_cap_hit: bool,
}

/// Scan settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ScanOptions {
    /// Categories to scan (all by default).
    pub categories: Vec<CategoryId>,
    /// Xcode archives older than this are offered.
    pub archive_age_days: u64,
    /// Device symbols touched within this many days are kept.
    pub device_support_keep_days: u64,
    /// Device backups older than this are offered.
    pub backup_age_days: u64,
    /// A single cache (app, macOS or developer) or log item bigger than this starts unticked.
    pub big_item: u64,
    /// Installers saved longer ago than this are offered.
    pub installer_age_days: u64,
    /// Build folders of projects untouched for this long are offered.
    pub project_idle_days: u64,
    /// What a removed app left is offered once it has been still for this long.
    pub gone_app_days: u64,
    /// Never offered, nor anything inside them.
    pub excluded: Vec<PathBuf>,
}

impl Default for ScanOptions {
    fn default() -> Self {
        ScanOptions {
            categories: CategoryId::ALL.to_vec(),
            archive_age_days: 180,
            device_support_keep_days: 90,
            backup_age_days: 90,
            big_item: BIG_ITEM,
            installer_age_days: 30,
            project_idle_days: 30,
            gone_app_days: 60,
            excluded: Vec::new(),
        }
    }
}

/// Streamed by [`scan_junk`].
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum ScanEvent {
    /// The categories about to be scanned.
    Started { categories: Vec<CategoryInfo> },
    /// Running totals, about every 100 ms.
    Progress { bytes: u64, files: u64 },
    /// A category is fully measured (they finish in any order).
    Category { report: CategoryReport },
}

/// Streamed by [`clean`].
#[derive(Debug, Clone, Serialize)]
pub struct CleanProgress {
    pub done: usize,
    pub total: usize,
    pub current: Option<PathBuf>,
}

/// The result of [`clean`].
#[derive(Debug, Clone, Serialize)]
pub struct CleanReport {
    pub results: Vec<ItemResult>,
    pub moved_bytes: u64,
    pub moved_count: usize,
    pub cancelled: bool,
}

// ---------------------------------------------------------------------------------------------
// Scan and clean

fn categories_in_order(opts: &ScanOptions) -> Vec<CategoryId> {
    CategoryId::ALL
        .iter()
        .copied()
        .filter(|c| opts.categories.contains(c))
        .collect()
}

enum Slot {
    Item(usize, usize),
    Skipped(usize, usize),
}

fn build_report(
    id: CategoryId,
    opts: &ScanOptions,
    d: &Discovery,
    item_sizes: &[Option<SizeTotals>],
    skip_sizes: &[Option<SizeTotals>],
    complete: bool,
) -> CategoryReport {
    let info = id.info();
    let mut items: Vec<JunkItem> = d
        .items
        .iter()
        .zip(item_sizes)
        .filter_map(|(f, t)| {
            let t = t.unwrap_or_default();
            if complete
                && t.bytes == 0
                && t.files == 0
                && t.unreadable == 0
                && id != CategoryId::Trash
            {
                return None;
            }
            let big = t.bytes > opts.big_item
                && matches!(
                    id,
                    CategoryId::AppCaches
                        | CategoryId::SystemCaches
                        | CategoryId::Logs
                        | CategoryId::DeveloperCaches
                );
            let note = match (&f.note, big) {
                (None, true) => {
                    Some("Over 1 GB, so it starts unticked. Check what it is first.".to_owned())
                }
                (n, _) => n.clone(),
            };
            Some(JunkItem {
                category: id,
                path: f.path.clone(),
                label: f.label.clone(),
                bytes: t.bytes,
                linked_bytes: t.linked,
                files: t.files,
                default_selected: info.default_selected && f.default_selected && !big,
                note,
                modified_unix: f.modified,
                unreadable: t.unreadable,
            })
        })
        .collect();
    items.sort_by(|a, b| b.bytes.cmp(&a.bytes).then_with(|| a.label.cmp(&b.label)));
    let skipped = d
        .skipped
        .iter()
        .zip(skip_sizes)
        .map(|(s, t)| SkippedEntry {
            path: s.found.path.clone(),
            label: s.found.label.clone(),
            reason: s.reason.clone(),
            bytes: t.map(|t| t.bytes),
        })
        .collect();
    let cleanable = info.action == CategoryAction::MoveToTrash;
    CategoryReport {
        total_bytes: items.iter().map(|i| i.bytes).sum(),
        selected_bytes: if cleanable {
            items
                .iter()
                .filter(|i| i.default_selected)
                .map(|i| i.bytes)
                .sum()
        } else {
            0
        },
        unreadable: items.iter().map(|i| i.unreadable).sum(),
        root_unreadable: d.root_unreadable,
        complete,
        info,
        items,
        skipped,
    }
}

/// Scans the junk categories and measures every item in one parallel pass. Streams
/// [`ScanEvent`]s on the calling thread; returns every category in display order.
pub fn scan_junk(
    env: &Env,
    opts: &ScanOptions,
    on_event: &mut dyn FnMut(ScanEvent),
    cancel: &AtomicBool,
) -> JunkReport {
    let start = Instant::now();
    let live = Live::read(env);
    let ids = categories_in_order(opts);
    on_event(ScanEvent::Started {
        categories: ids.iter().map(|c| c.info()).collect(),
    });

    let discoveries: Vec<Discovery> = ids
        .iter()
        .map(|id| discover(env, *id, opts, &live))
        .collect();
    let mut roots = Vec::new();
    let mut slots = Vec::new();
    let mut pending = vec![0usize; ids.len()];
    for (ci, d) in discoveries.iter().enumerate() {
        for (i, f) in d.items.iter().enumerate() {
            roots.push(f.path.clone());
            slots.push(Slot::Item(ci, i));
            pending[ci] += 1;
        }
        for (i, s) in d.skipped.iter().enumerate() {
            if s.measure {
                roots.push(s.found.path.clone());
                slots.push(Slot::Skipped(ci, i));
                pending[ci] += 1;
            }
        }
    }
    let mut item_sizes: Vec<Vec<Option<SizeTotals>>> = discoveries
        .iter()
        .map(|d| vec![None; d.items.len()])
        .collect();
    let mut skip_sizes: Vec<Vec<Option<SizeTotals>>> = discoveries
        .iter()
        .map(|d| vec![None; d.skipped.len()])
        .collect();
    let mut reports: Vec<Option<CategoryReport>> = vec![None; ids.len()];

    for (ci, id) in ids.iter().enumerate() {
        if pending[ci] == 0 {
            let r = build_report(
                *id,
                opts,
                &discoveries[ci],
                &item_sizes[ci],
                &skip_sizes[ci],
                true,
            );
            on_event(ScanEvent::Category { report: r.clone() });
            reports[ci] = Some(r);
        }
    }

    let outcome = size::measure(&roots, env.threads, cancel, &mut |e| match e {
        WalkEvent::Tick { bytes, files } => on_event(ScanEvent::Progress { bytes, files }),
        WalkEvent::Done { index, totals } => {
            let ci = match slots[index] {
                Slot::Item(ci, i) => {
                    item_sizes[ci][i] = Some(totals);
                    ci
                }
                Slot::Skipped(ci, i) => {
                    skip_sizes[ci][i] = Some(totals);
                    ci
                }
            };
            pending[ci] -= 1;
            if pending[ci] == 0 && !cancel.load(Ordering::Relaxed) {
                let r = build_report(
                    ids[ci],
                    opts,
                    &discoveries[ci],
                    &item_sizes[ci],
                    &skip_sizes[ci],
                    true,
                );
                on_event(ScanEvent::Category { report: r.clone() });
                reports[ci] = Some(r);
            }
        }
    });

    // Categories cut short by a cancel keep whatever was measured.
    let categories: Vec<CategoryReport> = reports
        .into_iter()
        .enumerate()
        .map(|(ci, r)| {
            r.unwrap_or_else(|| {
                build_report(
                    ids[ci],
                    opts,
                    &discoveries[ci],
                    &item_sizes[ci],
                    &skip_sizes[ci],
                    false,
                )
            })
        })
        .collect();
    let cleanable = |c: &&CategoryReport| c.info.action == CategoryAction::MoveToTrash;
    JunkReport {
        total_bytes: categories
            .iter()
            .filter(cleanable)
            .map(|c| c.total_bytes)
            .sum(),
        selected_bytes: categories
            .iter()
            .filter(cleanable)
            .map(|c| c.selected_bytes)
            .sum(),
        categories,
        cancelled: outcome.cancelled,
        elapsed_ms: start.elapsed().as_millis() as u64,
        hardlink_cap_hit: outcome.hardlink_cap_hit,
    }
}

/// Crash reports about system processes, which administrators may clear.
fn system_reports(env: &Env) -> PathBuf {
    env.system_library("Logs/DiagnosticReports")
}

/// Moves the selected items to the Trash. Each item is checked against a fresh discovery of its
/// category (same `opts` as the scan): only paths the scan would offer right now are moved, so an
/// app that started since the scan, or a path that isn't a scan result, is skipped with the
/// reason. Nothing outside `selected` is touched.
pub fn clean(
    env: &Env,
    selected: &[JunkItem],
    opts: &ScanOptions,
    progress: &mut dyn FnMut(CleanProgress),
    cancel: &AtomicBool,
) -> CleanReport {
    let live = Live::read(env);
    let mut fresh: HashMap<CategoryId, Discovery> = HashMap::new();
    let mut results = Vec::with_capacity(selected.len());
    let mut cancelled = false;
    for (i, item) in selected.iter().enumerate() {
        progress(CleanProgress {
            done: i,
            total: selected.len(),
            current: Some(item.path.clone()),
        });
        let path = item.path.clone();
        if cancel.load(Ordering::Relaxed) {
            cancelled = true;
            results.push(ItemResult::skipped(path, item.bytes, SkipReason::Cancelled));
            continue;
        }
        if item.category.info().action != CategoryAction::MoveToTrash {
            results.push(ItemResult::skipped(
                path,
                item.bytes,
                SkipReason::ReportOnly,
            ));
            continue;
        }
        let d = fresh
            .entry(item.category)
            .or_insert_with(|| discover(env, item.category, opts, &live));
        let result = if d.items.iter().any(|f| f.path == path) {
            let shared = system_reports(env);
            let zone = if path.parent() == Some(&shared) {
                Zone::FilesIn(&shared)
            } else {
                Zone::Home
            };
            trash::move_to_trash(env, &path, item.bytes, zone)
        } else if let Some(s) = d.skipped.iter().find(|s| s.found.path == path) {
            ItemResult::skipped(path, item.bytes, s.reason.clone())
        } else if trash::is_plain_absolute(&path) && fs::symlink_metadata(&path).is_err() {
            ItemResult::skipped(path, item.bytes, SkipReason::Missing)
        } else {
            ItemResult::skipped(path, item.bytes, SkipReason::NotACandidate)
        };
        results.push(result);
    }
    progress(CleanProgress {
        done: selected.len(),
        total: selected.len(),
        current: None,
    });
    // Hard-linked files stay on disk through their other links: they free nothing.
    let freed = results
        .iter()
        .zip(selected)
        .filter(|(r, _)| r.moved())
        .map(|(r, item)| r.bytes.saturating_sub(item.linked_bytes))
        .sum();
    CleanReport {
        moved_bytes: freed,
        moved_count: results.iter().filter(|r| r.moved()).count(),
        results,
        cancelled,
    }
}
