//! Clean up (tool A): junk categories with size, risk and default tick; expand
//! a category to its items; "Clean" moves the ticked items to the Trash and
//! lists what happened to each. "Empty Trash…" erases what is in the Trash,
//! after asking. A right-click on an item keeps it out of every later scan.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use kipimo_clean::{
    CategoryAction, CategoryId, CategoryInfo, CategoryReport, CleanProgress, CleanReport, JunkItem,
    JunkReport, Risk, ScanEvent, ScanOptions, SkipReason, SkippedEntry,
};
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSButton, NSView};
use objc2_foundation::NSRect;

use crate::engine_text;
use crate::i18n::{tr, trf, trn};
use crate::i18n_text::fill;
use crate::list::{Badge, Check, Icon, List, ListEvent, Row};
use crate::page::{self, Footer, Header, MARGIN, Priority, post};
use crate::tools_window::ToolPage;
use crate::ui::rect;
use crate::widgets::{Banner, Targets, Tint};
use crate::{busy, format, insights, settings};

pub struct Page;

impl ToolPage for Page {
    fn view(&mut self, mtm: MainThreadMarker, frame: NSRect) -> Retained<NSView> {
        build(mtm, frame)
    }

    fn shown(&mut self) {
        let start = STATE.with(|s| s.borrow().as_ref().is_some_and(|s| !s.started));
        if start {
            post(handle, Msg::Scan);
        }
    }

    fn closed(&mut self) {
        if let Some(st) = STATE.with(|s| s.borrow_mut().take()) {
            st.cancel.store(true, Ordering::Relaxed);
        }
    }
}

enum Msg {
    Scan,
    Event(u64, ScanEvent),
    Scanned(u64, Result<(JunkReport, HashMap<String, PathBuf>), String>),
    List(ListEvent),
    Clean,
    Cleaning(u64, CleanProgress),
    Cleaned(u64, Result<CleanReport, String>),
    EmptyTrash,
    TrashEmptied,
    /// Quit every app whose files are in use, then scan again.
    QuitApps,
    FullDiskAccess,
}

#[derive(PartialEq)]
enum Phase {
    Idle,
    Scanning,
    Cleaning,
    Quitting,
    Results,
}

struct State {
    ticket: u64,
    started: bool,
    phase: Phase,
    cancel: Arc<AtomicBool>,
    header: Header,
    footer: Footer,
    list: List,
    banner: Banner,
    scan_button: Retained<NSButton>,
    clean_button: Retained<NSButton>,
    trash_button: Retained<NSButton>,
    quit_button: Retained<NSButton>,
    _targets: Targets,
    body: NSRect,
    infos: Vec<CategoryInfo>,
    reports: HashMap<CategoryId, CategoryReport>,
    expanded: HashSet<CategoryId>,
    ticked: HashSet<PathBuf>,
    /// Not scanned: reading them would make macOS ask for access to another app's data.
    excluded: Vec<CategoryId>,
    results: Option<CleanReport>,
    /// The bundles of running apps, by the name a skipped item gives them.
    open_apps: HashMap<String, PathBuf>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

const ITEM: usize = 1;
const SKIP: usize = 1 << 19;

fn cat_key(ci: usize) -> usize {
    ci << 20
}

fn build(mtm: MainThreadMarker, frame: NSRect) -> Retained<NSView> {
    let (w, h) = (frame.size.width, frame.size.height);
    let root = page::root(mtm, frame);
    let mut targets = Targets::default();
    let mut header = Header::new(
        mtm,
        &root,
        w,
        &tr("Clean up"),
        &tr("Caches, logs and developer leftovers. Everything you clean goes to the Trash."),
    );
    let scan_button = header.button(mtm, &root, &tr("Scan Again"), &mut targets, || {
        post(handle, Msg::Scan)
    });
    let fda = tr("Open Full Disk Access…");
    let banner = Banner::new(
        mtm,
        rect(MARGIN, page::HEADER_H, w - 2.0 * MARGIN, 44.0),
        "lock.shield",
        Tint::Orange,
        "",
        &mut targets,
        vec![(&fda, Box::new(|| post(handle, Msg::FullDiskAccess)))],
    );
    crate::widgets::stretch_width(&banner.view);
    banner.view.setHidden(true);
    root.addSubview(&banner.view);
    let body = page::body(w, h, 0.0);
    let list = List::new(mtm, body, 40.0, |e| post(handle, Msg::List(e)));
    list.set_empty_text(&tr("Scanning…"));
    list.set_commands(commands);
    list.add_to(&root);
    let mut footer = Footer::new(mtm, &root, w, h);
    let clean_button = footer.button(mtm, &root, &tr("Clean"), &mut targets, || {
        post(handle, Msg::Clean)
    });
    let trash_button = footer.button(mtm, &root, &tr("Empty Trash…"), &mut targets, || {
        post(handle, Msg::EmptyTrash)
    });
    trash_button.setEnabled(false);
    let quit_button = footer.button(mtm, &root, &tr("Quit Open Apps…"), &mut targets, || {
        post(handle, Msg::QuitApps)
    });
    quit_button.setHidden(true);
    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            ticket: super::next_generation(),
            started: false,
            phase: Phase::Idle,
            cancel: Arc::new(AtomicBool::new(false)),
            header,
            footer,
            list,
            banner,
            scan_button,
            clean_button,
            trash_button,
            quit_button,
            _targets: targets,
            body,
            infos: Vec::new(),
            reports: HashMap::new(),
            expanded: HashSet::new(),
            ticked: HashSet::new(),
            excluded: Vec::new(),
            results: None,
            open_apps: HashMap::new(),
        })
    });
    refresh();
    root
}

/// `kipimo://demo/clean/<category index>`: expand a category, as a click would.
#[cfg(dev)]
pub fn demo(arg: &str) {
    // `run`: clean what's ticked without the dialog, to check Put Back end to end. Only on a
    // synthetic Mac (a fake home on a disk image), never on the real one.
    if arg == "run" {
        if kipimo_core::fake_home().is_some() {
            clean_with(false);
        } else {
            crate::util::log("demo/clean/run needs KIPIMO_FAKE_HOME");
        }
    } else if let Ok(i) = arg.parse::<usize>() {
        post(handle, Msg::List(ListEvent::Disclose(cat_key(i))));
    }
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.borrow_mut().as_mut().map(f))
}

fn handle(msg: Msg) {
    match msg {
        Msg::Scan => scan(),
        Msg::Event(ticket, e) => {
            // Progress only updates the status line; categories rebuild the list.
            let rows_changed = with(|st| {
                if st.ticket != ticket {
                    return false;
                }
                match e {
                    ScanEvent::Started { categories } => {
                        st.infos = categories;
                        true
                    }
                    ScanEvent::Progress { bytes, files } => {
                        st.header.busy(
                            true,
                            &fill(
                                &trn(
                                    files,
                                    "Scanning… {size} in {n} file",
                                    "Scanning… {size} in {n} files",
                                ),
                                &[("size", &format::bytes(bytes))],
                            ),
                        );
                        false
                    }
                    ScanEvent::Category { report } => {
                        for item in report.items.iter().filter(|i| i.default_selected) {
                            st.ticked.insert(item.path.clone());
                        }
                        st.reports.insert(report.info.id, report);
                        true
                    }
                }
            })
            .unwrap_or(false);
            if rows_changed {
                refresh();
            }
        }
        Msg::Scanned(ticket, r) => {
            with(|st| {
                if st.ticket != ticket {
                    return;
                }
                st.phase = Phase::Idle;
                match r {
                    Ok((report, open_apps)) => {
                        st.open_apps = open_apps;
                        st.header.busy(
                            false,
                            &trf(
                                "Found {size} in {seconds} s",
                                &[
                                    ("size", &format::bytes(report.total_bytes)),
                                    (
                                        "seconds",
                                        &format::decimal(report.elapsed_ms as f64 / 1000.0, 1),
                                    ),
                                ],
                            ),
                        );
                        insights::junk_scanned(report.selected_bytes);
                    }
                    Err(e) => st.header.busy(false, &e),
                }
            });
            refresh();
        }
        Msg::List(e) => list_event(e),
        Msg::Clean => clean(),
        Msg::Cleaning(ticket, p) => {
            with(|st| {
                if st.ticket == ticket {
                    st.header.busy(
                        true,
                        &trf(
                            "Moving {done} of {total} to the Trash…",
                            &[
                                ("done", &format::count(p.done as u64 + 1)),
                                ("total", &format::count(p.total as u64)),
                            ],
                        ),
                    );
                }
            });
        }
        Msg::Cleaned(ticket, r) => {
            with(|st| {
                if st.ticket != ticket {
                    return;
                }
                match r {
                    Ok(report) => {
                        st.header.busy(
                            false,
                            &trf(
                                "Moved {size} to the Trash",
                                &[("size", &format::bytes(report.moved_bytes))],
                            ),
                        );
                        // What's left, so the recommendation stops offering what just went.
                        let moved: HashSet<&PathBuf> = report
                            .results
                            .iter()
                            .filter(|r| r.moved())
                            .map(|r| &r.path)
                            .collect();
                        report_left(st, &moved);
                        st.results = Some(report);
                        st.phase = Phase::Results;
                    }
                    Err(e) => {
                        st.header.busy(false, &e);
                        st.phase = Phase::Idle;
                    }
                }
            });
            refresh();
        }
        Msg::EmptyTrash => crate::empty_trash::ask(|| post(handle, Msg::TrashEmptied)),
        Msg::TrashEmptied => {
            with(|st| {
                if let Some(t) = st.reports.get_mut(&CategoryId::Trash) {
                    t.total_bytes = crate::background::trash_bytes().unwrap_or(0);
                }
            });
            refresh();
        }
        Msg::QuitApps => {
            if let Some(apps) = with(|st| quittable(st)) {
                quit(apps);
            }
        }
        Msg::FullDiskAccess => page::open_full_disk_access(),
    }
}

/// What's still there besides `gone`, for the suggestion.
fn report_left(st: &State, gone: &HashSet<&PathBuf>) {
    let mut selected = 0;
    for c in st.reports.values() {
        for i in c.items.iter().filter(|i| !gone.contains(&i.path)) {
            if i.default_selected && c.info.action == CategoryAction::MoveToTrash {
                selected += i.bytes;
            }
        }
    }
    insights::junk_scanned(selected);
}

/// These read the Desktop, Documents, Downloads or other apps' containers: without Full Disk
/// Access, macOS would ask about each.
const NEED_FULL_DISK_ACCESS: [CategoryId; 4] = [
    CategoryId::ProjectBuilds,
    CategoryId::Installers,
    CategoryId::GoneApps,
    CategoryId::MailDownloads,
];

/// What every scan looks for, here and in the daily check.
pub fn scan_options(full_disk_access: bool) -> ScanOptions {
    let mut opts = ScanOptions {
        excluded: settings::excluded_paths(),
        ..ScanOptions::default()
    };
    if !full_disk_access {
        opts.categories
            .retain(|c| !NEED_FULL_DISK_ACCESS.contains(c));
    }
    opts
}

// ── A row's shortcut menu ──────────────────────────────────────────────────

const SHOW: isize = 1;
const EXCLUDE: isize = 2;
const INCLUDE: isize = 3;
const QUIT: isize = 4;

enum Entry<'a> {
    Item(&'a JunkItem),
    Skipped(&'a SkippedEntry),
}

/// The item a row stands for (none for a category).
fn entry(st: &State, key: usize) -> Option<(CategoryId, Entry<'_>)> {
    let sub = key & ((1 << 20) - 1);
    let id = st.infos.get(key >> 20)?.id;
    let report = st.reports.get(&id)?;
    let entry = if sub >= SKIP {
        Entry::Skipped(report.skipped.get(sub - SKIP)?)
    } else {
        Entry::Item(report.items.get(sub.checked_sub(ITEM)?)?)
    };
    Some((id, entry))
}

fn commands(key: usize) -> Vec<(String, isize)> {
    with(|st| {
        if st.phase != Phase::Idle {
            return Vec::new();
        }
        let mut out = match entry(st, key) {
            None => return Vec::new(),
            Some((_, Entry::Item(_))) => vec![(tr("Never Clean This"), EXCLUDE)],
            Some((_, Entry::Skipped(s))) => match &s.reason {
                SkipReason::Excluded => vec![(tr("Allow Cleaning This"), INCLUDE)],
                SkipReason::InUse { app } if st.open_apps.contains_key(app) => {
                    vec![(trf("Quit {app}…", &[("app", app)]), QUIT)]
                }
                _ => Vec::new(),
            },
        };
        out.push((tr("Show in Finder"), SHOW));
        out
    })
    .unwrap_or_default()
}

fn command(key: usize, tag: isize) {
    let Some((id, path, app)) = with(|st| {
        let (id, entry) = entry(st, key)?;
        Some(match entry {
            Entry::Item(i) => (id, i.path.clone(), None),
            Entry::Skipped(s) => {
                let app = match &s.reason {
                    SkipReason::InUse { app } => {
                        st.open_apps.get(app).map(|b| (app.clone(), b.clone()))
                    }
                    _ => None,
                };
                (id, s.path.clone(), app)
            }
        })
    })
    .flatten() else {
        return;
    };
    match tag {
        SHOW => page::reveal(&[path]),
        EXCLUDE => exclude(id, &path),
        INCLUDE => {
            settings::set_excluded(&path, false);
            scan();
        }
        QUIT => quit(app.into_iter().collect()),
        _ => {}
    }
}

/// Keep an item out of this scan and every later one.
fn exclude(id: CategoryId, path: &Path) {
    settings::set_excluded(path, true);
    with(|st| {
        st.ticked.remove(path);
        if let Some(r) = st.reports.get_mut(&id)
            && let Some(i) = r.items.iter().position(|i| i.path == path)
        {
            let item = r.items.remove(i);
            r.total_bytes = r.total_bytes.saturating_sub(item.bytes);
            r.skipped.push(SkippedEntry {
                path: item.path,
                label: item.label,
                reason: SkipReason::Excluded,
                bytes: None,
            });
        }
        report_left(st, &HashSet::new());
    });
    refresh();
}

// ── Quitting apps to clean their caches ────────────────────────────────────

/// Open apps whose files were skipped: names and bundles.
fn quittable(st: &State) -> Vec<(String, PathBuf)> {
    let mut apps: Vec<_> = st
        .reports
        .values()
        .flat_map(|r| &r.skipped)
        .filter_map(|s| match &s.reason {
            SkipReason::InUse { app } => Some((app.clone(), st.open_apps.get(app)?.clone())),
            _ => None,
        })
        .collect();
    apps.sort();
    apps.dedup();
    apps
}

fn quit(apps: Vec<(String, PathBuf)>) {
    if !super::confirm_quit(&apps) {
        return;
    }
    let started = with(|st| {
        if st.phase != Phase::Idle {
            return false;
        }
        st.phase = Phase::Quitting;
        st.header.busy(true, &tr("Waiting for apps to quit…"));
        true
    });
    if started != Some(true) {
        return;
    }
    refresh();
    let bundles: Vec<PathBuf> = apps.into_iter().map(|(_, bundle)| bundle).collect();
    busy::quit_all(&bundles, Duration::from_secs(20), || {
        with(|st| st.phase = Phase::Idle);
        post(handle, Msg::Scan);
    });
}

fn scan() {
    let fda = page::full_disk_access();
    let Some((ticket, cancel, opts)) = with(|st| {
        if matches!(
            st.phase,
            Phase::Scanning | Phase::Cleaning | Phase::Quitting
        ) {
            return None;
        }
        st.cancel.store(true, Ordering::Relaxed);
        st.cancel = Arc::new(AtomicBool::new(false));
        st.ticket = super::next_generation();
        st.started = true;
        st.phase = Phase::Scanning;
        st.infos.clear();
        st.reports.clear();
        st.ticked.clear();
        st.results = None;
        st.open_apps.clear();
        let opts = scan_options(fda != Some(false));
        st.excluded = CategoryId::ALL
            .into_iter()
            .filter(|c| !opts.categories.contains(c))
            .collect();
        st.header.busy(true, &tr("Scanning…"));
        Some((st.ticket, st.cancel.clone(), opts))
    })
    .flatten() else {
        return;
    };
    refresh();
    page::spawn(
        Priority::User,
        move || {
            let env = super::env()?;
            let on_event = &mut |e| post(handle, Msg::Event(ticket, e));
            let report = kipimo_clean::scan_junk(&env, &opts, on_event, &cancel);
            let open = env.running.snapshot().into_iter();
            let open = open.filter(|a| busy::can_quit(&a.bundle_path));
            let open = open.filter_map(|a| Some((a.name?, a.bundle_path)));
            Ok::<_, String>((report, open.collect()))
        },
        move |r| post(handle, Msg::Scanned(ticket, r.and_then(|r| r))),
    );
}

fn selected_items(st: &State) -> Vec<JunkItem> {
    st.reports
        .values()
        .filter(|r| r.info.action == CategoryAction::MoveToTrash)
        .flat_map(|r| r.items.iter())
        .filter(|i| st.ticked.contains(&i.path))
        .cloned()
        .collect()
}

fn clean() {
    clean_with(true);
}

/// `confirm` is false only for the development demo on a synthetic Mac (see `demo`).
fn clean_with(confirm: bool) {
    let Some((items, total)) = with(|st| {
        if st.phase != Phase::Idle {
            return None;
        }
        let items = selected_items(st);
        let total: u64 = items.iter().map(|i| i.bytes).sum();
        (!items.is_empty()).then_some((items, total))
    })
    .flatten() else {
        return;
    };
    let ok = !confirm
        || page::confirm(
            &trn(
                items.len() as u64,
                "Move {n} item to the Trash?",
                "Move {n} items to the Trash?",
            ),
            &trf(
                "They take {size}. You can put any of them back from the Trash in Finder.",
                &[("size", &format::bytes(total))],
            ),
            &tr("Move to Trash"),
        );
    if !ok {
        return;
    }
    let Some((ticket, cancel)) = with(|st| {
        st.phase = Phase::Cleaning;
        st.header.busy(true, &tr("Moving to the Trash…"));
        (st.ticket, st.cancel.clone())
    }) else {
        return;
    };
    refresh();
    page::spawn(
        Priority::User,
        move || {
            let _moving = crate::trash_guard::moving();
            let env = super::env()?;
            let opts = scan_options(true);
            Ok::<_, String>(kipimo_clean::clean(
                &env,
                &items,
                &opts,
                &mut |p| post(handle, Msg::Cleaning(ticket, p)),
                &cancel,
            ))
        },
        move |r| post(handle, Msg::Cleaned(ticket, r.and_then(|r| r))),
    );
}

fn list_event(e: ListEvent) {
    if let ListEvent::Menu(key, tag) = e {
        return command(key, tag);
    }
    with(|st| {
        if st.phase != Phase::Idle {
            return;
        }
        let (k, toggle) = match e {
            ListEvent::Toggle(k) => (k, true),
            ListEvent::Disclose(k) | ListEvent::DoubleClick(k) => (k, false),
            ListEvent::Select(_) | ListEvent::Menu(..) => return,
        };
        let ci = k >> 20;
        let sub = k & ((1 << 20) - 1);
        let Some(id) = st.infos.get(ci).map(|i| i.id) else {
            return;
        };
        let Some(report) = st.reports.get(&id) else {
            return;
        };
        if toggle {
            if sub == 0 {
                let all = report.items.iter().all(|i| st.ticked.contains(&i.path));
                for i in &report.items {
                    if all {
                        st.ticked.remove(&i.path);
                    } else {
                        st.ticked.insert(i.path.clone());
                    }
                }
            } else if let Some(item) = (sub < SKIP).then(|| report.items.get(sub - ITEM)).flatten()
                && !st.ticked.remove(&item.path)
            {
                st.ticked.insert(item.path.clone());
            }
        } else if sub == 0 && !st.expanded.remove(&id) {
            st.expanded.insert(id);
        }
    });
    refresh();
}

fn symbol(id: CategoryId) -> &'static str {
    match id {
        CategoryId::AppCaches => "shippingbox",
        CategoryId::SystemCaches => "gearshape.2",
        CategoryId::Logs => "doc.text",
        CategoryId::XcodeDerivedData => "hammer",
        CategoryId::XcodeArchives => "archivebox",
        CategoryId::XcodeDeviceSupport => "iphone",
        CategoryId::XcodeSimulators => "ipad.and.iphone",
        CategoryId::DeveloperCaches => "terminal",
        CategoryId::ProjectBuilds => "folder.badge.gearshape",
        CategoryId::Installers => "opticaldisc",
        CategoryId::GoneApps => "questionmark.app.dashed",
        CategoryId::MailDownloads => "envelope",
        CategoryId::IosBackups => "externaldrive",
        CategoryId::Trash => "trash",
    }
}

fn risk_badge(r: Risk) -> Badge {
    match r {
        Risk::Low => Badge::new(tr("Low risk"), Tint::Secondary),
        Risk::Medium => Badge::new(tr("Medium risk"), Tint::Orange),
        Risk::High => Badge::new(tr("High risk"), Tint::Red),
    }
}

fn rows(st: &State) -> Vec<Row> {
    let mut out = Vec::new();
    let infos: Vec<CategoryInfo> = if st.infos.is_empty() {
        CategoryId::ALL.iter().map(|c| c.info()).collect()
    } else {
        st.infos.clone()
    };
    for (ci, info) in infos.iter().enumerate() {
        let report = st.reports.get(&info.id);
        let mut row = Row::new(cat_key(ci), engine_text::category_title(info.id));
        row.icon = Some(Icon::Symbol(symbol(info.id), Tint::Secondary));
        row.disclosure_space = true;
        let trash = info.action == CategoryAction::EmptyTrash;
        if !trash {
            // Room for the tick it gets once it has been scanned.
            row.check = Some(Check::Off);
            row.check_enabled = false;
            row.badges.push(risk_badge(info.risk));
        }
        if st.excluded.contains(&info.id) {
            row.subtitle = tr("Needs Full Disk Access");
            row.dim = true;
            row.value = "–".into();
            out.push(row);
            continue;
        }
        let Some(report) = report else {
            row.subtitle = if st.phase == Phase::Scanning {
                tr("Scanning…")
            } else {
                engine_text::category_summary(info.id)
            };
            row.value = "–".into();
            row.dim = st.phase != Phase::Scanning;
            out.push(row);
            continue;
        };
        row.value = format::bytes(report.total_bytes);
        if report.root_unreadable {
            row.subtitle = tr("Kipimo can't read this without Full Disk Access");
            row.dim = true;
            row.value = "–".into();
        } else if trash {
            row.subtitle = if report.total_bytes > 0 {
                tr("Erased for good when you empty it")
            } else {
                tr("Empty")
            };
        } else {
            let mut sub = engine_text::category_summary(info.id);
            if !report.skipped.is_empty() {
                sub = trf(
                    "{n} kept · {summary}",
                    &[
                        ("n", &format::count(report.skipped.len() as u64)),
                        ("summary", &sub),
                    ],
                );
            }
            row.subtitle = sub;
            if report.total_bytes == 0 && report.items.is_empty() {
                row.value = tr("Nothing");
                row.value_tint = Tint::Tertiary;
            }
        }
        let has_children = !report.items.is_empty() || !report.skipped.is_empty();
        let open = st.expanded.contains(&info.id);
        if has_children && !trash {
            row.disclosure = Some(open);
        }
        if !trash {
            let n = report
                .items
                .iter()
                .filter(|i| st.ticked.contains(&i.path))
                .count();
            row.check = Some(if n == 0 {
                Check::Off
            } else if n == report.items.len() {
                Check::On
            } else {
                Check::Mixed
            });
            row.check_enabled = !report.items.is_empty() && st.phase == Phase::Idle;
        }
        out.push(row);
        if !open || trash {
            continue;
        }
        for (ii, item) in report.items.iter().enumerate().take(SKIP - 2) {
            let mut r = Row::new(
                cat_key(ci) | (ii + ITEM),
                engine_text::junk_label(info.id, &item.label),
            );
            r.indent = 1;
            r.disclosure_space = true;
            r.check = Some(Check::from(st.ticked.contains(&item.path)));
            r.check_enabled = st.phase == Phase::Idle;
            r.subtitle = match &item.note {
                Some(n) => format!("{} · {}", page::tilde(&item.path), engine_text::text(n)),
                None => page::tilde(&item.path),
            };
            r.value = format::bytes(item.bytes);
            out.push(r);
        }
        for (si, s) in report.skipped.iter().enumerate() {
            let mut r = Row::new(
                cat_key(ci) | (SKIP + si),
                engine_text::junk_label(info.id, &s.label),
            );
            r.indent = 1;
            r.disclosure_space = true;
            r.dim = true;
            r.subtitle = format!("{} · {}", super::skip_text(&s.reason), page::tilde(&s.path));
            r.value = s.bytes.map(format::bytes).unwrap_or_default();
            out.push(r);
        }
    }
    out
}

fn refresh() {
    with(|st| {
        let unreadable: Vec<String> = st
            .reports
            .values()
            .filter(|r| r.root_unreadable)
            .map(|r| engine_text::category_title(r.info.id))
            .chain(st.excluded.iter().map(|c| engine_text::category_title(*c)))
            .collect();
        if unreadable.is_empty() {
            st.banner.view.setHidden(true);
            crate::widgets::set_top(&st.list.scroll, st.body.origin.y);
        } else {
            st.banner.set_message(&if unreadable.len() > 2 {
                tr("Some categories need Full Disk Access. Allow it in System Settings and scan again.")
            } else {
                trf(
                    "{categories} need Full Disk Access. Allow it in System Settings and scan again.",
                    &[("categories", &unreadable.join(", "))],
                )
            });
            st.banner.view.setHidden(false);
            crate::widgets::set_top(&st.list.scroll, st.body.origin.y + 52.0);
        }
        if st.phase == Phase::Results {
            let r = st
                .results
                .as_ref()
                .map(|r| r.results.clone())
                .unwrap_or_default();
            st.list.set_rows(super::result_rows(&r, 1));
            let moved = st.results.as_ref().map(|r| r.moved_bytes).unwrap_or(0);
            crate::widgets::set_text(
                &st.footer.text,
                &trf(
                    "{size} moved to the Trash. Empty it to get the space back.",
                    &[("size", &format::bytes(moved))],
                ),
            );
            st.clean_button.setEnabled(false);
        } else {
            st.list.set_rows(rows(st));
            let items = selected_items(st);
            let total: u64 = items.iter().map(|i| i.bytes).sum();
            crate::widgets::set_text(
                &st.footer.text,
                &if items.is_empty() {
                    tr("Nothing selected")
                } else {
                    format!(
                        "{} · {}",
                        trn(
                            items.len() as u64,
                            "{n} item selected",
                            "{n} items selected"
                        ),
                        format::bytes(total)
                    )
                },
            );
            st.clean_button
                .setEnabled(!items.is_empty() && st.phase == Phase::Idle);
        }
        let trash = st
            .reports
            .get(&CategoryId::Trash)
            .map(|r| r.total_bytes)
            .unwrap_or(0);
        st.trash_button
            .setEnabled(trash > 0 && st.phase == Phase::Idle);
        st.scan_button
            .setEnabled(matches!(st.phase, Phase::Idle | Phase::Results));
        st.quit_button
            .setHidden(st.phase != Phase::Idle || quittable(st).is_empty());
    });
}
