//! Updates (tool F): each app's installed and latest version from its own update feed or the
//! App Store. Kipimo installs the updates it can check against the installed copy (a zip or
//! disk image from the app's own feed, see [`crate::install`]), one, several or all at a time;
//! for the rest it opens the App Store, the download page or the app's own updater. Feeds are
//! cached for a day; "Check Now" reads them again.

use std::cell::RefCell;
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use kipimo_startup::{ReplaceError, Replaced};

use kipimo_updates::{AppUpdate, CheckOptions, DiscoverOptions, Status, UpdateReport};
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSButton, NSView};
use objc2_foundation::NSRect;

use crate::engine_text;
use crate::i18n::{tr, trf, trn};
use crate::insights;
use crate::install::{self, IfOpen};
use crate::list::{Badge, Icon, List, ListEvent, Row};
use crate::page::{self, Footer, Header, Priority, post};
use crate::settings;
use crate::tools_window::ToolPage;
use crate::widgets::{self, Targets, Tint};

pub struct Page;

impl ToolPage for Page {
    fn view(&mut self, mtm: MainThreadMarker, frame: NSRect) -> Retained<NSView> {
        build(mtm, frame)
    }

    fn shown(&mut self) {
        let start = STATE.with(|s| s.borrow().as_ref().is_some_and(|s| !s.started));
        if start {
            post(handle, Msg::Check(false));
        }
    }

    fn closed(&mut self) {
        if let Some(st) = STATE.with(|s| s.borrow_mut().take()) {
            st.cancel.store(true, Ordering::Relaxed);
            st.stop.store(true, Ordering::Relaxed);
        }
    }
}

enum Msg {
    Check(bool),
    Progress(u64, usize, usize, Box<AppUpdate>),
    Checked(u64, Result<Checked, String>),
    List(ListEvent),
    /// Do what the footer's button says, for the selected apps.
    Next,
    Notes,
    /// Update All, or stop updating.
    All,
    Installing(String),
    Installed(PathBuf, Result<Replaced, ReplaceError>),
}

struct Checked {
    report: UpdateReport,
    /// Why Kipimo can't replace an app that has an update, for those it can't.
    refused: Vec<(PathBuf, String)>,
}

/// The way to get an app's update.
#[derive(Clone, Debug, PartialEq)]
enum Step {
    /// Download, check and swap it in.
    Install(String),
    AppStore(String),
    Download(String),
    Updater(String),
    /// The app updates itself once it is open.
    OpenApp,
}

impl Step {
    fn title(&self) -> String {
        match self {
            Step::Install(_) => tr("Update"),
            Step::AppStore(_) => tr("Open in App Store"),
            Step::Download(_) => tr("Download Page"),
            Step::Updater(_) => tr("Open Updater"),
            Step::OpenApp => tr("Open App"),
        }
    }
}

struct State {
    ticket: u64,
    started: bool,
    checking: bool,
    cancel: Arc<AtomicBool>,
    header: Header,
    footer: Footer,
    list: List,
    check_button: Retained<NSButton>,
    all: Retained<NSButton>,
    next: Retained<NSButton>,
    notes: Retained<NSButton>,
    _targets: Targets,
    apps: Vec<AppUpdate>,
    keys: Vec<Option<usize>>,
    refused: Vec<(PathBuf, String)>,
    hidden: Vec<PathBuf>,
    /// The app being updated, and the ones after it.
    installing: Option<PathBuf>,
    queue: VecDeque<(PathBuf, String)>,
    stop: Arc<AtomicBool>,
    /// How the updates installed since the last check went.
    done: HashMap<PathBuf, Result<(), String>>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

fn build(mtm: MainThreadMarker, frame: NSRect) -> Retained<NSView> {
    let (w, h) = (frame.size.width, frame.size.height);
    let root = page::root(mtm, frame);
    let mut targets = Targets::default();
    let mut header = Header::new(
        mtm,
        &root,
        w,
        &tr("Updates"),
        &tr("Newer versions from the apps' own feeds and the App Store."),
    );
    let check_button = header.button(mtm, &root, &tr("Check Now"), &mut targets, || {
        post(handle, Msg::Check(true))
    });
    let titles = [tr("Update All"), tr("Stop")];
    let all =
        header.button_for_titles(mtm, &root, &titles, &mut targets, || post(handle, Msg::All));
    let list = List::new(mtm, page::body(w, h, 0.0), 42.0, |e| {
        post(handle, Msg::List(e))
    });
    list.allow_multiple();
    list.set_commands(commands);
    list.set_empty_text(&tr("Checking for updates…"));
    list.add_to(&root);
    let mut footer = Footer::new(mtm, &root, w, h);
    let titles = [
        Step::Install(String::new()),
        Step::AppStore(String::new()),
        Step::Download(String::new()),
        Step::Updater(String::new()),
        Step::OpenApp,
    ]
    .map(|s| s.title());
    let next = footer.button_for_titles(mtm, &root, &titles, &mut targets, || {
        post(handle, Msg::Next)
    });
    let notes = footer.button(mtm, &root, &tr("Release Notes"), &mut targets, || {
        post(handle, Msg::Notes)
    });
    for b in [&all, &next, &notes] {
        b.setEnabled(false);
    }
    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            ticket: super::next_generation(),
            started: false,
            checking: false,
            cancel: Arc::new(AtomicBool::new(false)),
            header,
            footer,
            list,
            check_button,
            all,
            next,
            notes,
            _targets: targets,
            apps: Vec::new(),
            keys: Vec::new(),
            refused: Vec::new(),
            hidden: settings::hidden_updates(),
            installing: None,
            queue: VecDeque::new(),
            stop: Arc::new(AtomicBool::new(false)),
            done: HashMap::new(),
        })
    });
    root
}

/// `kipimo://demo/updates/<row>` selects a row, as a click would (`<row>+<row>` several).
/// `install=<app>` updates it without asking.
#[cfg(dev)]
pub fn demo(arg: &str) {
    if let Some(name) = arg.strip_prefix("install=") {
        let found = with(|st| {
            let u = st.apps.iter().find(|u| u.app.name == name)?;
            Some((
                u.app.path.clone(),
                kipimo_updates::installable(u)?.to_string(),
            ))
        });
        match found.flatten() {
            Some(update) => start(vec![update]),
            None => crate::util::log(format!("no update to install for {name}")),
        }
        return;
    }
    let rows: Vec<usize> = arg.split('+').filter_map(|k| k.parse().ok()).collect();
    with(|st| st.list.select_keys(&rows));
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.borrow_mut().as_mut().map(f))
}

/// Check options shared with the background check: cached for a day unless forced.
pub fn options(force: bool) -> CheckOptions {
    CheckOptions {
        force,
        cache_path: kipimo_updates::default_cache_path(),
        ..CheckOptions::default()
    }
}

/// Discover options. Without Full Disk Access, skip reading other apps' preferences
/// inside their containers (macOS would ask about "data from other apps").
pub fn discover_options() -> DiscoverOptions {
    let mut d = DiscoverOptions::default();
    if page::full_disk_access() == Some(false) {
        d.home = None;
    }
    d
}

fn handle(msg: Msg) {
    match msg {
        Msg::Check(force) => check(force),
        Msg::Progress(ticket, done, total, update) => {
            let changed = with(|st| {
                if st.ticket != ticket {
                    return false;
                }
                st.header.busy(
                    true,
                    &trf(
                        "Checked {done} of {total}",
                        &[
                            ("done", &crate::format::count(done as u64)),
                            ("total", &crate::format::count(total as u64)),
                        ],
                    ),
                );
                st.apps.retain(|a| a.app.path != update.app.path);
                st.apps.push(*update);
                // Refresh the list every few results while checking.
                done % 5 == 0 || done == total
            })
            .unwrap_or(false);
            if changed {
                refresh();
            }
        }
        Msg::Checked(ticket, r) => {
            with(|st| {
                if st.ticket != ticket {
                    return;
                }
                st.checking = false;
                st.check_button.setEnabled(true);
                match r {
                    Ok(Checked {
                        report: rep,
                        refused,
                    }) => {
                        let waiting = rep
                            .apps
                            .iter()
                            .filter(|u| group(u, &st.hidden) == 0)
                            .count();
                        // Nothing was fetched: say where the answers came from, not "0.0 s".
                        let when = if rep.requests == 0 {
                            tr("from cache")
                        } else {
                            trf(
                                "{seconds} s",
                                &[(
                                    "seconds",
                                    &crate::format::decimal(rep.duration_ms as f64 / 1000.0, 1),
                                )],
                            )
                        };
                        st.header.busy(
                            false,
                            &[
                                trn(rep.apps.len() as u64, "{n} app", "{n} apps"),
                                trn(waiting as u64, "{n} update", "{n} updates"),
                                when,
                            ]
                            .join(" · "),
                        );
                        insights::updates_checked(&rep.apps);
                        st.apps = rep.apps;
                        st.refused = refused;
                        st.done.clear();
                    }
                    Err(e) => st.header.busy(false, &e),
                }
            });
            refresh();
        }
        Msg::List(ListEvent::Select(_)) => selection_changed(),
        Msg::List(ListEvent::DoubleClick(_)) | Msg::Next => next(),
        Msg::List(ListEvent::Menu(k, tag)) => command(k, tag),
        Msg::List(_) => {}
        Msg::Notes => {
            open(with(|st| notes(one(&selected(st))?)).flatten());
        }
        Msg::All => {
            let updates = with(|st| {
                if st.installing.is_some() {
                    st.stop.store(true, Ordering::Relaxed);
                    st.queue.clear();
                    st.all.setEnabled(false);
                    return Vec::new();
                }
                installable(st, st.apps.iter().filter(|u| group(u, &st.hidden) == 0))
            });
            ask_and_start(updates.unwrap_or_default());
        }
        Msg::Installing(text) => {
            with(|st| st.header.busy(true, &text));
        }
        Msg::Installed(path, r) => installed(path, r),
    }
}

fn check(force: bool) {
    let Some((ticket, cancel)) = with(|st| {
        if st.checking || st.installing.is_some() {
            return None;
        }
        st.cancel.store(true, Ordering::Relaxed);
        st.cancel = Arc::new(AtomicBool::new(false));
        st.ticket = super::next_generation();
        st.started = true;
        st.checking = true;
        st.check_button.setEnabled(false);
        st.header.busy(true, &tr("Finding apps…"));
        Some((st.ticket, st.cancel.clone()))
    })
    .flatten() else {
        return;
    };
    page::spawn(
        Priority::User,
        move || {
            let report = kipimo_updates::scan(
                &discover_options(),
                &options(force),
                |p| {
                    post(
                        handle,
                        Msg::Progress(ticket, p.done, p.total, Box::new(p.update.clone())),
                    )
                },
                &cancel,
            );
            let updates = report.apps.iter();
            let updates = updates.filter(|u| kipimo_updates::installable(u).is_some());
            let refused = updates
                .filter_map(|u| {
                    let why = kipimo_startup::replaceable(&u.app.path).err()?;
                    Some((u.app.path.clone(), engine_text::replace_error(&why)))
                })
                .collect();
            Checked { report, refused }
        },
        move |r| post(handle, Msg::Checked(ticket, r)),
    );
}

/// "2026-10-22" from ISO 8601 ("2026-10-22T09:00:00Z") or RFC 2822 ("Thu, 22 Oct 2026 09:00:00 +0000").
pub fn short_date(s: &str) -> String {
    let b = s.as_bytes();
    if b.len() >= 10 && b[4] == b'-' && b[7] == b'-' {
        return s[..10].to_string();
    }
    const MONTHS: [&str; 12] = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let words: Vec<&str> = s.split([' ', ',']).filter(|w| !w.is_empty()).collect();
    for w in words.windows(3) {
        let (d, m, y) = (w[0], w[1].to_lowercase(), w[2]);
        if let (Ok(d), Some(mi), Ok(y)) = (
            d.parse::<u32>(),
            MONTHS.iter().position(|x| m.starts_with(x)),
            y.parse::<u32>(),
        ) {
            return format!("{y:04}-{:02}-{d:02}", mi + 1);
        }
    }
    s.chars().take(10).collect()
}

/// The group an app is listed in: its order, and its header's title.
fn group(u: &AppUpdate, hidden: &[PathBuf]) -> usize {
    match &u.status {
        Status::UpdateAvailable | Status::RequiresNewerMacos { .. }
            if hidden.contains(&u.app.path) =>
        {
            5
        }
        Status::UpdateAvailable => 0,
        Status::RequiresNewerMacos { .. } => 1,
        Status::UpToDate => 2,
        Status::CheckFailed { .. } => 3,
        Status::UnknownSource => 4,
    }
}

fn group_title(g: usize) -> String {
    match g {
        0 => tr("Updates available"),
        1 => tr("Needs a newer macOS"),
        2 => tr("Up to date"),
        3 => tr("Couldn't check"),
        5 => tr("Updates you've hidden"),
        _ => tr("No update feed Kipimo can read"),
    }
}

fn refresh() {
    with(|st| {
        let mut order: Vec<usize> = (0..st.apps.len()).collect();
        order.sort_by_key(|&i| {
            (
                group(&st.apps[i], &st.hidden),
                st.apps[i].app.name.to_lowercase(),
            )
        });
        let mut rows = Vec::new();
        let mut keys = Vec::new();
        let mut last = usize::MAX;
        for i in order {
            let u = &st.apps[i];
            let g = group(u, &st.hidden);
            if g != last {
                let n = st.apps.iter().filter(|a| group(a, &st.hidden) == g).count();
                let mut h = Row::header(keys.len(), group_title(g));
                h.value = crate::format::count(n as u64);
                rows.push(h);
                keys.push(None);
                last = g;
            }
            let mut r = Row::new(keys.len(), &u.app.name);
            r.icon = Some(Icon::File(u.app.path.clone()));
            let installed = u.app.display_version().unwrap_or("?").to_string();
            let source = engine_text::source_label(u.app.source.label());
            r.subtitle = match (&u.status, u.latest_version()) {
                (Status::UpdateAvailable, Some(l)) => format!("{installed} → {l} · {source}"),
                (Status::RequiresNewerMacos { minimum }, Some(l)) => trf(
                    "{installed} → {latest} needs macOS {minimum}",
                    &[
                        ("installed", &installed),
                        ("latest", l),
                        ("minimum", minimum),
                    ],
                ),
                (Status::CheckFailed { reason }, _) => {
                    format!("{installed} · {}", engine_text::text(reason))
                }
                (Status::UnknownSource, _) => match &u.hint {
                    Some(h) => format!("{installed} · {}", engine_text::text(&h.text)),
                    None => installed.clone(),
                },
                _ => format!("{installed} · {source}"),
            };
            match st.done.get(&u.app.path) {
                Some(Ok(())) => r.badges.push(Badge::new(tr("Updated"), Tint::Green)),
                Some(Err(why)) => {
                    r.badges.push(Badge::new(tr("Not updated"), Tint::Orange));
                    r.subtitle = why.clone();
                }
                None => {}
            }
            match &u.status {
                Status::UpdateAvailable if st.done.contains_key(&u.app.path) => {}
                Status::UpdateAvailable => {
                    r.badges.push(Badge::new(tr("Update"), Tint::Blue));
                    if u.critical {
                        r.badges.push(Badge::new(tr("Critical"), Tint::Red));
                    }
                }
                Status::RequiresNewerMacos { .. } => r
                    .badges
                    .push(Badge::new(tr("Newer macOS"), Tint::Secondary)),
                Status::CheckFailed { .. } => r.dim = true,
                Status::UnknownSource => r.dim = true,
                Status::UpToDate => {}
            }
            r.value = u
                .latest
                .as_ref()
                .and_then(|l| l.published.as_deref())
                .map(short_date)
                .unwrap_or_default();
            r.value_tint = Tint::Secondary;
            rows.push(r);
            keys.push(Some(i));
        }
        // The same apps stay selected as they move between groups.
        let selected: Vec<PathBuf> = selected(st).iter().map(|u| u.app.path.clone()).collect();
        st.keys = keys;
        st.list.set_rows(rows);
        let is_selected =
            |i: &Option<usize>| i.is_some_and(|i| selected.contains(&st.apps[i].app.path));
        let keys = st.keys.iter().enumerate().filter(|(_, i)| is_selected(i));
        st.list
            .select_keys(&keys.map(|(k, _)| k).collect::<Vec<_>>());
    });
    selection_changed();
}

fn selected(st: &State) -> Vec<&AppUpdate> {
    let keys = st.list.selection().into_iter();
    keys.filter_map(|k| st.apps.get((*st.keys.get(k)?)?))
        .collect()
}

fn one<'a>(apps: &[&'a AppUpdate]) -> Option<&'a AppUpdate> {
    match apps {
        [app] => Some(app),
        _ => None,
    }
}

fn notes(u: &AppUpdate) -> Option<String> {
    u.latest.as_ref()?.release_notes_url.clone()
}

fn step(u: &AppUpdate, refused: &[(PathBuf, String)]) -> Option<Step> {
    let waiting = u.status == Status::UpdateAvailable;
    let can_replace = !refused.iter().any(|(p, _)| *p == u.app.path);
    if let Some(url) = kipimo_updates::installable(u).filter(|_| can_replace) {
        return Some(Step::Install(url.to_string()));
    }
    let download = u.latest.as_ref().filter(|_| waiting);
    let updater = u.hint.as_ref().and_then(|h| h.open_url.clone());
    match download.and_then(|l| l.download_url.clone()) {
        Some(url) if url.starts_with("macappstore:") => Some(Step::AppStore(url)),
        Some(url) => Some(Step::Download(url)),
        None => match updater {
            Some(url) if url.starts_with("macappstore:") => Some(Step::AppStore(url)),
            Some(url) => Some(Step::Updater(url)),
            None => u.hint.as_ref().map(|_| Step::OpenApp),
        },
    }
}

/// The updates among `apps` that Kipimo can install itself.
fn installable<'a>(
    st: &State,
    apps: impl Iterator<Item = &'a AppUpdate>,
) -> Vec<(PathBuf, String)> {
    if st.checking || st.installing.is_some() {
        return Vec::new();
    }
    apps.filter_map(|u| match step(u, &st.refused) {
        Some(Step::Install(url)) => Some((u.app.path.clone(), url)),
        _ => None,
    })
    .collect()
}

fn selection_changed() {
    with(|st| {
        let apps = selected(st);
        let app = one(&apps);
        let to_install = installable(st, apps.iter().copied());
        let next = match app {
            Some(u) => step(u, &st.refused),
            None => to_install
                .first()
                .map(|(_, url)| Step::Install(url.clone())),
        };
        let text = match app {
            Some(u) => {
                let refused = st.refused.iter().find(|(p, _)| *p == u.app.path);
                let hint = u.hint.as_ref().map(|h| engine_text::text(&h.text));
                match refused {
                    Some((_, why)) => trf(
                        "Kipimo can't replace this copy itself: {reason}.",
                        &[("reason", why)],
                    ),
                    None => hint.filter(|_| to_install.is_empty()).unwrap_or_default(),
                }
            }
            None if apps.is_empty() => String::new(),
            None => trn(apps.len() as u64, "{n} item selected", "{n} items selected"),
        };
        let busy = matches!(next, Some(Step::Install(_))) && to_install.is_empty();
        st.next.setEnabled(next.is_some() && !busy);
        if let Some(next) = &next {
            st.next.setTitle(&crate::util::ns(&next.title()));
        }
        st.notes.setEnabled(app.and_then(notes).is_some());
        widgets::set_text(&st.footer.text, &text);
        let updating = st.installing.is_some();
        let title = if updating {
            tr("Stop")
        } else {
            tr("Update All")
        };
        st.all.setTitle(&crate::util::ns(&title));
        let waiting = st.apps.iter().filter(|u| group(u, &st.hidden) == 0);
        let any = !installable(st, waiting).is_empty();
        let stopping = st.stop.load(Ordering::Relaxed);
        st.all.setEnabled(if updating { !stopping } else { any });
        st.check_button.setEnabled(!st.checking && !updating);
    });
}

fn open(url: Option<String>) {
    if let Some(url) = url {
        crate::actions::run(crate::actions::Action::OpenUrl(url));
    }
}

/// The footer's button.
fn next() {
    let Some((updates, app)) = with(|st| {
        let apps = selected(st);
        let app = one(&apps).and_then(|u| Some((u.app.path.clone(), step(u, &st.refused)?)));
        (installable(st, apps.into_iter()), app)
    }) else {
        return;
    };
    match app {
        Some((_, Step::AppStore(url) | Step::Download(url) | Step::Updater(url))) => {
            open(Some(url))
        }
        Some((path, Step::OpenApp)) => install::open_app(&path, true),
        Some((_, Step::Install(_))) | None => ask_and_start(updates),
    }
}

// ── The shortcut menu ──────────────────────────────────────────────────────

const NEXT: isize = 1;
const NOTES: isize = 2;
const HIDE: isize = 3;
const UNHIDE: isize = 4;
const SHOW: isize = 5;

fn commands(row: usize) -> Vec<(String, isize)> {
    with(|st| {
        let mut out = Vec::new();
        let app = st.keys.get(row).copied().flatten();
        let Some(u) = app.and_then(|i| st.apps.get(i)) else {
            return out;
        };
        match step(u, &st.refused) {
            Some(Step::Install(_)) if st.checking || st.installing.is_some() => {}
            Some(next) => out.push((next.title(), NEXT)),
            None => {}
        }
        if notes(u).is_some() {
            out.push((tr("Release Notes"), NOTES));
        }
        out.push(if st.hidden.contains(&u.app.path) {
            (tr("Show This App's Updates"), UNHIDE)
        } else {
            (tr("Hide This App's Updates"), HIDE)
        });
        out.push((tr("Show in Finder"), SHOW));
        out
    })
    .unwrap_or_default()
}

fn command(row: usize, tag: isize) {
    let paths = with(|st| {
        // These two are about the clicked app; its menu says so.
        match tag {
            NEXT | NOTES => st.list.select_key(row),
            _ => st.list.click(row),
        }
        selected(st).iter().map(|u| u.app.path.clone()).collect()
    });
    let paths: Vec<PathBuf> = paths.unwrap_or_default();
    match tag {
        NEXT => next(),
        NOTES => handle(Msg::Notes),
        HIDE | UNHIDE => {
            for path in &paths {
                settings::set_updates_hidden(path, tag == HIDE);
            }
            with(|st| {
                st.hidden = settings::hidden_updates();
                insights::updates_checked(&st.apps);
            });
            refresh();
        }
        SHOW => page::reveal(&paths),
        _ => {}
    }
}

// ── Installing ─────────────────────────────────────────────────────────────

fn ask_and_start(updates: Vec<(PathBuf, String)>) {
    let title = match &updates[..] {
        [] => return,
        [(path, _)] => trf("Update {app}?", &[("app", &page::app_name(path))]),
        many => trn(many.len() as u64, "Update {n} app?", "Update {n} apps?"),
    };
    let detail = tr(
        "Kipimo downloads each update from the app's own feed, checks that it is intact and signed by the same developer as the copy you have, then puts it in place. The old version goes to the Trash.\n\nAn app that is open quits first and opens again afterwards.",
    );
    if page::confirm(&title, &detail, &tr("Update")) {
        start(updates);
    }
}

fn start(updates: Vec<(PathBuf, String)>) {
    with(|st| {
        st.stop = Arc::new(AtomicBool::new(false));
        for (path, _) in &updates {
            st.done.remove(path);
        }
        st.queue = updates.into();
    });
    install_next();
}

fn install_next() {
    let next = with(|st| {
        let (path, url) = st.queue.pop_front()?;
        st.installing = Some(path.clone());
        let name = page::app_name(&path);
        st.header
            .busy(true, &trf("Downloading {app}…", &[("app", &name)]));
        Some((path, url, st.stop.clone()))
    });
    if let Some((path, url, stop)) = next.flatten() {
        let app = path.clone();
        page::spawn(
            Priority::User,
            move || {
                install::install(&app, &url, IfOpen::QuitAndReopen, &stop, |text, _| {
                    post(handle, Msg::Installing(text))
                })
            },
            move |r| {
                let r = r.unwrap_or_else(|error| {
                    Err(ReplaceError::Failed {
                        error,
                        old_in_trash: None,
                    })
                });
                post(handle, Msg::Installed(path, r))
            },
        );
    }
    refresh();
}

fn installed(path: PathBuf, r: Result<Replaced, ReplaceError>) {
    let blocked = matches!(r, Err(ReplaceError::Blocked(_)));
    let finished = with(|st| {
        st.installing = None;
        let stopped = st.stop.load(Ordering::Relaxed);
        if r.is_ok()
            && let Some(u) = st.apps.iter_mut().find(|u| u.app.path == path)
        {
            now_current(u, &path);
        }
        if r.is_ok() || !stopped {
            let r = r.map(|_| ()).map_err(|e| engine_text::replace_error(&e));
            st.done.insert(path.clone(), r);
        }
        // Without the permission, the next one would fail the same way.
        if blocked {
            st.queue.clear();
        }
        if st.queue.is_empty() {
            let updated = st.done.values().filter(|r| r.is_ok()).count() as u64;
            let text = trn(updated, "{n} app updated", "{n} apps updated");
            st.header.busy(false, &text);
            insights::updates_checked(&st.apps);
        }
        st.queue.is_empty()
    });
    match finished {
        Some(false) => install_next(),
        Some(true) => refresh(),
        // The window closed meanwhile.
        None => return,
    }
    if blocked {
        install::offer_app_management(&path);
    }
}

/// An app whose update is in place, until the next check.
fn now_current(u: &mut AppUpdate, path: &Path) {
    if let Some(app) = kipimo_updates::read_app(path, None) {
        u.app.version = app.version;
        u.app.build = app.build;
    }
    u.status = Status::UpToDate;
    u.hint = None;
}

#[cfg(test)]
mod tests {
    use super::short_date;

    #[test]
    fn dates() {
        assert_eq!(short_date("2026-10-22T09:00:00Z"), "2026-10-22");
        assert_eq!(short_date("Thu, 22 Oct 2026 09:41:00 +0000"), "2026-10-22");
        assert_eq!(short_date("Mon, 5 Jan 2026 1:00:00 GMT"), "2026-01-05");
        assert_eq!(short_date("someday"), "someday");
    }
}
