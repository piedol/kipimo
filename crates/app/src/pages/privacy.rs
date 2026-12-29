//! Privacy: the caches, cookies and history each browser keeps, by profile. Only caches start
//! ticked; what goes, goes to the Trash. A browser has to be closed first.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use kipimo_clean::{Browser, Choice, DataKind, ItemResult, Profile};
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSButton, NSView};
use objc2_foundation::NSRect;

use crate::i18n::{tr, trf, trn};
use crate::list::{Check, Icon, List, ListEvent, Row};
use crate::page::{self, Footer, Header, MARGIN, Priority, post};
use crate::tools_window::ToolPage;
use crate::ui::rect;
use crate::widgets::{self, Banner, Targets, Tint};
use crate::{busy, format};

pub struct Page;

impl ToolPage for Page {
    fn view(&mut self, mtm: MainThreadMarker, frame: NSRect) -> Retained<NSView> {
        build(mtm, frame)
    }

    fn shown(&mut self) {
        if with(|st| st.found.is_none()) == Some(true) {
            scan();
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
    Scanned(u64, Result<Vec<Browser>, String>),
    List(ListEvent),
    Clear,
    Cleared(u64, Result<Vec<ItemResult>, String>),
    Quit,
}

struct State {
    ticket: u64,
    cancel: Arc<AtomicBool>,
    header: Header,
    footer: Footer,
    list: List,
    banner: Banner,
    scan_button: Retained<NSButton>,
    clear_button: Retained<NSButton>,
    quit_button: Retained<NSButton>,
    _targets: Targets,
    body: NSRect,
    /// Scanning, clearing or waiting for browsers to quit.
    working: bool,
    found: Option<Vec<Browser>>,
    ticked: HashSet<Choice>,
    /// What each row stands for.
    rows: Vec<Option<Choice>>,
    results: Option<Vec<ItemResult>>,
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
        &tr("Privacy"),
        &tr("What your browsers remember. A browser that syncs gets its history back."),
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
        &tr("Safari's data needs Full Disk Access. Allow it in System Settings and scan again."),
        &mut targets,
        vec![(&fda, Box::new(page::open_full_disk_access))],
    );
    widgets::stretch_width(&banner.view);
    banner.view.setHidden(true);
    root.addSubview(&banner.view);
    let body = page::body(w, h, 0.0);
    let list = List::new(mtm, body, 40.0, |e| post(handle, Msg::List(e)));
    list.set_commands(|_| vec![(tr("Show in Finder"), 0)]);
    list.add_to(&root);
    let mut footer = Footer::new(mtm, &root, w, h);
    let clear_button = footer.button(mtm, &root, &tr("Move to Trash…"), &mut targets, || {
        post(handle, Msg::Clear)
    });
    let quit_button = footer.button(
        mtm,
        &root,
        &tr("Quit Open Browsers…"),
        &mut targets,
        || post(handle, Msg::Quit),
    );
    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            ticket: super::next_generation(),
            cancel: Arc::new(AtomicBool::new(false)),
            header,
            footer,
            list,
            banner,
            scan_button,
            clear_button,
            quit_button,
            _targets: targets,
            body,
            working: false,
            found: None,
            ticked: HashSet::new(),
            rows: Vec::new(),
            results: None,
        })
    });
    refresh();
    root
}

/// `privacy/tick=<row>+<row>`.
#[cfg(dev)]
pub fn demo(arg: &str) {
    let rows = arg.strip_prefix("tick=").unwrap_or_default().split('+');
    for k in rows.filter_map(|k| k.parse().ok()) {
        post(handle, Msg::List(ListEvent::Toggle(k)));
    }
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.borrow_mut().as_mut().map(f))
}

fn handle(msg: Msg) {
    match msg {
        Msg::Scan => scan(),
        Msg::Scanned(ticket, r) => {
            with(|st| {
                if st.ticket != ticket {
                    return;
                }
                st.working = false;
                let found = match r {
                    Ok(found) => found,
                    Err(e) => return st.header.busy(false, &e),
                };
                st.header.busy(false, "");
                let closed = found.iter().filter(|b| b.running.is_none());
                let all = closed.flat_map(|b| &b.profiles).flat_map(choices);
                st.ticked = all.filter(|c| c.kind == DataKind::Caches).collect();
                st.found = Some(found);
            });
            refresh();
        }
        Msg::List(ListEvent::Toggle(k)) => {
            with(|st| {
                if let Some(Some(choice)) = st.rows.get(k).cloned()
                    && !st.ticked.remove(&choice)
                {
                    st.ticked.insert(choice);
                }
            });
            refresh();
        }
        Msg::List(ListEvent::Menu(k, _) | ListEvent::DoubleClick(k)) => {
            let paths = with(|st| {
                let choice = st.rows.get(k)?.as_ref()?;
                let mut profiles = st.found.iter().flatten().flat_map(|b| &b.profiles);
                let profile = profiles.find(|p| p.folder == choice.folder)?;
                let data = profile.data.iter().find(|d| d.kind == choice.kind)?;
                Some(data.paths.clone())
            });
            page::reveal(&paths.flatten().unwrap_or_default());
        }
        Msg::List(ListEvent::Select(_) | ListEvent::Disclose(_)) => {}
        Msg::Clear => clear(),
        Msg::Cleared(ticket, r) => {
            with(|st| {
                if st.ticket != ticket {
                    return;
                }
                st.working = false;
                match r {
                    Ok(results) => {
                        st.header.busy(false, "");
                        st.results = Some(results);
                    }
                    Err(e) => st.header.busy(false, &e),
                }
            });
            refresh();
        }
        Msg::Quit => quit(),
    }
}

fn choices(profile: &Profile) -> impl Iterator<Item = Choice> {
    profile.data.iter().map(|d| Choice {
        folder: profile.folder.clone(),
        kind: d.kind,
    })
}

/// Marks the page as working on something new, unless it is already.
fn start(what: &str) -> Option<(u64, Arc<AtomicBool>)> {
    let started = with(|st| {
        if st.working {
            return None;
        }
        st.working = true;
        st.cancel = Arc::new(AtomicBool::new(false));
        st.ticket = super::next_generation();
        st.header.busy(true, what);
        Some((st.ticket, st.cancel.clone()))
    });
    refresh();
    started.flatten()
}

fn scan() {
    let safari = page::full_disk_access() != Some(false);
    let Some((ticket, cancel)) = start(&tr("Scanning…")) else {
        return;
    };
    with(|st| {
        st.found = None;
        st.results = None;
        st.ticked.clear();
    });
    refresh();
    page::spawn(
        Priority::User,
        move || Ok::<_, String>(kipimo_clean::browsers(&super::env()?, safari, &cancel)),
        move |r| post(handle, Msg::Scanned(ticket, r.and_then(|r| r))),
    );
}

/// What is ticked: the choices and their size.
fn chosen(st: &State) -> (Vec<Choice>, u64) {
    let profiles = st.found.iter().flatten().flat_map(|b| &b.profiles);
    let all = profiles.flat_map(|p| choices(p).zip(p.data.iter().map(|d| d.bytes)));
    let (choices, sizes): (Vec<_>, Vec<_>) = all.filter(|(c, _)| st.ticked.contains(c)).unzip();
    (choices, sizes.iter().sum())
}

fn clear() {
    let Some((choices, bytes)) = with(|st| chosen(st)) else {
        return;
    };
    let mut detail = trf(
        "They take {size}. You can put any of them back from the Trash in Finder.",
        &[("size", &format::bytes(bytes))],
    );
    if choices.iter().any(|c| c.kind == DataKind::Cookies) {
        detail = format!(
            "{detail} {}",
            tr("Without its cookies, a browser is signed out of websites.")
        );
    }
    let title = trn(
        choices.len() as u64,
        "Move {n} item to the Trash?",
        "Move {n} items to the Trash?",
    );
    if choices.is_empty() || !page::confirm(&title, &detail, &tr("Move to Trash")) {
        return;
    }
    let Some((ticket, cancel)) = start(&tr("Moving to the Trash…")) else {
        return;
    };
    page::spawn(
        Priority::User,
        move || {
            let _moving = crate::trash_guard::moving();
            Ok::<_, String>(kipimo_clean::clear(&super::env()?, &choices, &cancel))
        },
        move |r| post(handle, Msg::Cleared(ticket, r.and_then(|r| r))),
    );
}

/// Open browsers with something to clear: names and bundles.
fn open(st: &State) -> Vec<(String, PathBuf)> {
    let found = st.found.iter().flatten();
    let found = found.filter(|b| !b.profiles.is_empty());
    let running = found.filter_map(|b| Some((b.name.to_owned(), b.running.clone()?)));
    running.filter(|(_, app)| busy::can_quit(app)).collect()
}

fn quit() {
    let apps = with(|st| open(st)).unwrap_or_default();
    if !super::confirm_quit(&apps) || start(&tr("Waiting for apps to quit…")).is_none() {
        return;
    }
    let bundles: Vec<PathBuf> = apps.into_iter().map(|(_, bundle)| bundle).collect();
    busy::quit_all(&bundles, Duration::from_secs(20), || {
        with(|st| st.working = false);
        post(handle, Msg::Scan);
    });
}

fn title(kind: DataKind) -> String {
    match kind {
        DataKind::Caches => tr("Caches"),
        DataKind::Cookies => tr("Cookies"),
        DataKind::History => tr("History"),
    }
}

fn summary(kind: DataKind) -> String {
    match kind {
        DataKind::Caches => tr("Copies of pages and pictures, loaded again when needed."),
        DataKind::Cookies => tr("Without them you are signed out of websites."),
        DataKind::History => {
            tr("Pages you visited and the list of downloads. Bookmarks and open tabs stay.")
        }
    }
}

fn symbol(kind: DataKind) -> &'static str {
    match kind {
        DataKind::Caches => "shippingbox",
        DataKind::Cookies => "person.badge.key",
        DataKind::History => "clock.arrow.circlepath",
    }
}

fn rows(st: &State) -> (Vec<Row>, Vec<Option<Choice>>) {
    let (mut rows, mut stands_for) = (Vec::new(), Vec::new());
    for browser in st.found.iter().flatten() {
        for profile in &browser.profiles {
            let name = match &profile.name {
                Some(name) if browser.profiles.len() > 1 => format!("{} · {name}", browser.name),
                _ => browser.name.to_owned(),
            };
            rows.push(Row::header(rows.len(), name));
            stands_for.push(None);
            for (data, choice) in profile.data.iter().zip(choices(profile)) {
                let mut r = Row::new(rows.len(), title(data.kind));
                r.icon = Some(Icon::Symbol(symbol(data.kind), Tint::Secondary));
                r.subtitle = summary(data.kind);
                r.value = format::bytes(data.bytes);
                r.check = Some(Check::from(st.ticked.contains(&choice)));
                r.check_enabled = !st.working && browser.running.is_none();
                r.dim = browser.running.is_some();
                if r.dim {
                    r.subtitle = trf("Quit {app} to clear this.", &[("app", browser.name)]);
                }
                rows.push(r);
                stands_for.push(Some(choice));
            }
            if browser.history_with_bookmarks {
                let mut r = Row::new(rows.len(), title(DataKind::History));
                r.icon = Some(Icon::Symbol(symbol(DataKind::History), Tint::Secondary));
                r.subtitle = trf(
                    "In one file with your bookmarks: clear it in {app}.",
                    &[("app", browser.name)],
                );
                r.value = "–".into();
                r.dim = true;
                rows.push(r);
                stands_for.push(None);
            }
        }
    }
    (rows, stands_for)
}

fn refresh() {
    with(|st| {
        let no_access = st.found.iter().flatten().any(|b| b.needs_access);
        st.banner.view.setHidden(!no_access);
        let shift = if no_access { 52.0 } else { 0.0 };
        widgets::set_top(&st.list.scroll, st.body.origin.y + shift);
        st.list.set_empty_text(&match st.found {
            None => tr("Scanning…"),
            Some(_) => tr("No browser data found."),
        });
        st.scan_button.setEnabled(!st.working);
        if let Some(results) = &st.results {
            st.list.set_rows(super::result_rows(results, 1));
            st.rows.clear();
            let moved = results.iter().filter(|r| r.moved()).map(|r| r.bytes).sum();
            widgets::set_text(
                &st.footer.text,
                &trf(
                    "{size} moved to the Trash. Empty it to get the space back.",
                    &[("size", &format::bytes(moved))],
                ),
            );
            st.clear_button.setEnabled(false);
            st.quit_button.setHidden(true);
            return;
        }
        let (rows, stands_for) = rows(st);
        st.list.set_rows(rows);
        st.rows = stands_for;
        let (choices, bytes) = chosen(st);
        let text = if choices.is_empty() {
            tr("Nothing selected")
        } else {
            let n = choices.len() as u64;
            let n = trn(n, "{n} item selected", "{n} items selected");
            format!("{n} · {}", format::bytes(bytes))
        };
        widgets::set_text(&st.footer.text, &text);
        st.clear_button
            .setEnabled(!choices.is_empty() && !st.working);
        st.quit_button.setHidden(st.working || open(st).is_empty());
    });
}
