//! Startup items (tool D): everything set to start automatically, grouped,
//! with who signed it and what looks wrong (unsigned, ad-hoc, invalid,
//! missing program, orphaned). Your own launch agents can be disabled (the
//! plist goes to the Trash); system ones show the administrator commands to
//! copy; login and background items open their System Settings pane. "Check
//! Apps for Broken Signatures" runs the repair check. Both scans run in a
//! child process (the Security framework keeps tens of MB dirty otherwise).
//!
//! Flagged items and apps from the check can be ignored (see [`crate::ignore`]).
//! An app with a broken signature can be reinstalled: Reinstall… opens its App
//! Store page, its developer's download or site; Download and Replace… swaps
//! it for a verified copy from its update feed (see
//! [`kipimo_startup::replace_from_zip`]). Kipimo never re-signs an app.
//!
//! Login and background items come from the Background Task Management database, which
//! macOS lets Kipimo read only with Full Disk Access. Without it a banner says so; its Use
//! Password… scans once more with `sfltool dumpbtm`, which asks for an administrator password.
//! A scan never runs sfltool on its own.
//!
//! Every problem it shows has a fix here. Entries left by apps that are gone: Remove
//! Leftover Entries stops their jobs and opens Login Items in System Settings, which makes
//! macOS drop them, then scans again. Launch agents and daemons turn off and on, one or many
//! at a time (daemons after one password prompt), or go to the Trash. What needs a password
//! shows its commands; Copy Commands gives them for Terminal instead.

mod detail;
mod replace;
mod rows;

use detail::*;
use replace::*;
use rows::*;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use kipimo_startup::{
    ActionOutcome, ActionResult, AdminError, AppCheck, BtmSource, Flag, InstalledCopy, Inventory,
    ItemKind, RepairEvent, RepairOptions, RepairReport, ReplaceError, Replaced, ScanOptions, Scope,
    Severity, StartupItem, Switch,
};
use kipimo_updates::{Route, UpdateSource};
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{
    NSButton, NSPasteboard, NSPasteboardTypeString, NSProgressIndicator, NSTextField, NSView,
};
use objc2_foundation::NSRect;

use crate::engine_text;
use crate::i18n::{tr, trf, trn};
use crate::i18n_text::fill;
use crate::ignore;
use crate::insights;
use crate::list::{Badge, Icon, List, ListEvent, Row};
use crate::page::{self, Header, MARGIN, Priority, post};
use crate::review::Helper;
use crate::tools_window::ToolPage;
use crate::ui::{Weight, rect};
use crate::widgets::{self, Banner, Targets, Tint};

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
        // Cancelling kills the child process at once.
        if let Some(st) = STATE.with(|s| s.borrow_mut().take()) {
            st.cancel.store(true, Ordering::Relaxed);
            st.repair_cancel.store(true, Ordering::Relaxed);
            st.replace_cancel.store(true, Ordering::Relaxed);
        }
    }
}

enum Msg {
    Scan,
    /// Scan with `sfltool dumpbtm` for the login and background items (asks for a password).
    ScanWithPassword,
    FullDiskAccess,
    /// Have macOS drop the entries of apps that are gone, then scan again.
    RemoveLeftovers,
    /// Login Items opened (or couldn't); scan again to see what macOS removed.
    LeftoversOpened(Result<usize, String>),
    /// Turn the selected agents and daemons on or off.
    Switch(bool),
    /// Their ids, on or off, the ones that failed, and how the password part went.
    Switched(Vec<String>, bool, SwitchResult),
    /// The item removed with a password (id and name), and how it went.
    Removed(String, String, Result<(), AdminError>),
    Item(u64, usize, usize),
    Scanned(u64, Result<Inventory, String>),
    List(ListEvent),
    Repair,
    RepairProgress(u64, usize, usize, Option<String>),
    Repaired(u64, Result<RepairReport, String>),
    Primary,
    Disabled(Vec<ActionResult>),
    Copy,
    Reveal,
    Ignore,
    Reinstall,
    /// Where to get a good copy of an app; `act` opens it.
    Routed(Box<RouteInfo>, bool),
    Replace,
    ReplaceProgress(PathBuf, String, Option<f64>),
    Replaced(PathBuf, Result<Replaced, ReplaceError>),
}

type SwitchResult = (Vec<(String, String)>, Result<(), AdminError>);

/// How to reinstall one app, as far as Kipimo could tell.
struct RouteInfo {
    path: PathBuf,
    route: Route,
    /// The installed copy, when Download and Replace could swap it; else why not.
    copy: Result<InstalledCopy, String>,
    /// The update feed was read (or the cache had its answer). False when only an offline
    /// look found nothing yet: Reinstall… then asks the feed first.
    checked: bool,
}

#[derive(Clone, Copy, PartialEq)]
enum Last {
    Scan,
    Repair,
}

struct State {
    ticket: u64,
    started: bool,
    cancel: Arc<AtomicBool>,
    repair_cancel: Arc<AtomicBool>,
    replace_cancel: Arc<AtomicBool>,
    header: Header,
    list: List,
    repair_button: Retained<NSButton>,
    repair_bar: Retained<NSProgressIndicator>,
    /// Shown when the login and background items couldn't be read; the list, the separator
    /// and the detail pane move down under it.
    banner: Banner,
    banner_shown: bool,
    sep: Retained<NSView>,
    pane: Retained<NSView>,
    /// Where the last finished scan got its login and background items.
    btm: Option<BtmSource>,
    turn_off: Retained<NSButton>,
    turn_on: Retained<NSButton>,
    /// Items being turned on or off, until the scan that shows where they stand.
    switched: Option<(Vec<String>, bool)>,
    /// Why at least one of those that needed a password didn't change.
    daemon_error: Option<String>,
    /// Waiting for macOS to drop leftover entries, before the scan that checks.
    cleaning: bool,
    /// How many leftover entries there were when Remove Leftover Entries was clicked.
    leftovers_before: Option<usize>,
    /// macOS kept some leftover entries after a cleanup.
    leftovers_kept: bool,
    /// What the last fix did, at the front of the header line until the next Scan Again.
    message: Option<String>,
    /// Why a fix failed, by item id, under that item's buttons.
    item_notes: Vec<(String, String)>,
    detail_w: f64,
    detail_title: Retained<NSTextField>,
    detail_text: Retained<NSTextField>,
    note: Retained<NSTextField>,
    commands: Retained<NSTextField>,
    primary: Retained<NSButton>,
    reinstall: Retained<NSButton>,
    replace: Retained<NSButton>,
    reveal: Retained<NSButton>,
    ignore: Retained<NSButton>,
    copy: Retained<NSButton>,
    _targets: Targets,
    items: Vec<StartupItem>,
    scan_ms: Option<u64>,
    repair: Option<RepairReport>,
    scanning: bool,
    repairing: bool,
    last: Last,
    /// The last scan or check failed: shown instead of the counts.
    error: Option<String>,
    /// Row key → what it shows.
    keys: Vec<Key>,
    selection: Vec<Key>,
    commands_text: String,
    /// The reinstall route of the selected broken app.
    route: Option<RouteInfo>,
    /// A Download and Replace in progress (the app's path).
    replacing: Option<PathBuf>,
    /// What to say under the buttons for an app (after Reinstall… or a replacement).
    notes: Vec<(PathBuf, String)>,
}

impl State {
    /// The one selected row, unless there are several.
    fn selected(&self) -> Option<Key> {
        match self.selection[..] {
            [key] => Some(key),
            _ => None,
        }
    }

    fn selected_items(&self) -> Vec<&StartupItem> {
        let item = |k: &Key| match k {
            Key::Item(i) => self.items.get(*i),
            _ => None,
        };
        self.selection.iter().filter_map(item).collect()
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Key {
    Item(usize),
    Broken(usize),
    Unsigned(usize),
    Header,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

const DETAIL_W: f64 = 300.0;
/// Room for three lines of text, and the gap under the banner.
const BANNER_H: f64 = 60.0;
const BANNER_SPACE: f64 = BANNER_H + 8.0;

fn build(mtm: MainThreadMarker, frame: NSRect) -> Retained<NSView> {
    let (w, h) = (frame.size.width, frame.size.height);
    let root = page::root(mtm, frame);
    let mut targets = Targets::default();
    let mut header = Header::new(
        mtm,
        &root,
        w,
        &tr("Startup items"),
        &tr("Everything set to start on its own, and who signed it."),
    );
    header.button(mtm, &root, &tr("Scan Again"), &mut targets, || {
        post(handle, Msg::Scan)
    });
    let repair_button = header.button(
        mtm,
        &root,
        &tr("Check Apps for Broken Signatures"),
        &mut targets,
        || post(handle, Msg::Repair),
    );
    let repair_bar = widgets::bar(mtm, rect(w - MARGIN - 300.0, 56.0, 300.0, 6.0));
    widgets::pin_right(&repair_bar);
    repair_bar.setHidden(true);
    root.addSubview(&repair_bar);
    let banner = Banner::new(
        mtm,
        rect(MARGIN, page::HEADER_H, w - 2.0 * MARGIN, BANNER_H),
        "lock.shield",
        Tint::Orange,
        "",
        &mut targets,
        vec![
            (
                &tr("Use Password…"),
                Box::new(|| post(handle, Msg::ScanWithPassword)),
            ),
            (
                &tr("Open Full Disk Access…"),
                Box::new(|| post(handle, Msg::FullDiskAccess)),
            ),
            (
                &tr("Remove Leftover Entries"),
                Box::new(|| post(handle, Msg::RemoveLeftovers)),
            ),
        ],
    );
    widgets::stretch_width(&banner.view);
    banner.view.setHidden(true);
    root.addSubview(&banner.view);
    let top = page::HEADER_H;
    let list = List::new(
        mtm,
        rect(0.0, top, w - DETAIL_W - 1.0, h - top),
        42.0,
        |e| post(handle, Msg::List(e)),
    );
    list.allow_multiple();
    list.set_commands(commands);
    list.set_empty_text(&tr("Looking for startup items…"));
    list.add_to(&root);
    let sep = crate::ui::fill(
        mtm,
        rect(w - DETAIL_W - 1.0, top, 1.0, h - top),
        &objc2_app_kit::NSColor::separatorColor(),
        0.0,
    );
    sep.setAutoresizingMask(
        objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable
            | objc2_app_kit::NSAutoresizingMaskOptions::ViewMinXMargin,
    );
    root.addSubview(&sep);
    // Detail pane. Its controls are stacked by `layout` under the text.
    let dx = w - DETAIL_W + 16.0;
    let dw = DETAIL_W - 32.0;
    let pane = crate::ui::flipped(mtm, rect(dx, top + 12.0, dw, h - top - 24.0));
    pane.setAutoresizingMask(
        objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable
            | objc2_app_kit::NSAutoresizingMaskOptions::ViewMinXMargin,
    );
    root.addSubview(&pane);
    let detail_title = widgets::text(mtm, "", 14.0, Weight::Semibold, Tint::Normal);
    detail_title.setFrame(rect(0.0, 0.0, dw, 20.0));
    pane.addSubview(&detail_title);
    let detail_text = widgets::wrap(
        mtm,
        &tr("Select an item to see where it comes from."),
        12.0,
        Tint::Secondary,
    );
    detail_text.setFrame(rect(0.0, 26.0, dw, 190.0));
    pane.addSubview(&detail_text);
    let mut button = |title: &str, msg: fn() -> Msg| {
        let b = widgets::button(mtm, title, &mut targets, move || post(handle, msg()));
        b.setHidden(true);
        pane.addSubview(&b);
        b
    };
    let turn_off = button("", || Msg::Switch(false));
    let turn_on = button("", || Msg::Switch(true));
    let primary = button("", || Msg::Primary);
    let reinstall = button(&tr("Reinstall…"), || Msg::Reinstall);
    let replace = button(&tr("Download and Replace…"), || Msg::Replace);
    let reveal = button(&tr("Show in Finder"), || Msg::Reveal);
    let ignore = button(&tr("Ignore"), || Msg::Ignore);
    let note = widgets::wrap(mtm, "", 11.5, Tint::Secondary);
    note.setSelectable(true);
    pane.addSubview(&note);
    let commands = widgets::wrap(mtm, "", 11.0, Tint::Normal);
    commands.setFont(Some(
        &objc2_app_kit::NSFont::monospacedSystemFontOfSize_weight(10.5, unsafe {
            objc2_app_kit::NSFontWeightRegular
        }),
    ));
    commands.setSelectable(true);
    pane.addSubview(&commands);
    let copy = button(&tr("Copy Commands"), || Msg::Copy);
    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            ticket: super::next_generation(),
            started: false,
            cancel: Arc::new(AtomicBool::new(false)),
            repair_cancel: Arc::new(AtomicBool::new(false)),
            replace_cancel: Arc::new(AtomicBool::new(false)),
            header,
            list,
            repair_button,
            repair_bar,
            banner,
            banner_shown: false,
            sep: Retained::into_super(sep),
            pane,
            btm: None,
            turn_off,
            turn_on,
            switched: None,
            daemon_error: None,
            cleaning: false,
            leftovers_before: None,
            leftovers_kept: false,
            message: None,
            item_notes: Vec::new(),
            detail_w: dw,
            detail_title,
            detail_text,
            note,
            commands,
            primary,
            reinstall,
            replace,
            reveal,
            ignore,
            copy,
            _targets: targets,
            items: Vec::new(),
            scan_ms: None,
            repair: None,
            scanning: false,
            repairing: false,
            last: Last::Scan,
            error: None,
            keys: Vec::new(),
            selection: Vec::new(),
            commands_text: String::new(),
            route: None,
            replacing: None,
            notes: Vec::new(),
        })
    });
    root
}

/// `kipimo://demo/startup/<row>` selects a row (`<row>+<row>` several); `repair` runs the
/// signature check.
#[cfg(dev)]
pub fn demo(arg: &str) {
    if arg == "repair" {
        post(handle, Msg::Repair);
    } else if arg == "flagged" {
        with(|st| {
            let k = st
                .keys
                .iter()
                .position(|k| matches!(k, Key::Item(i) if st.items[*i].needs_attention()));
            if let Some(k) = k {
                st.list.select_key(k);
            }
        });
    } else {
        let rows: Vec<usize> = arg.split('+').filter_map(|k| k.parse().ok()).collect();
        with(|st| st.list.select_keys(&rows));
    }
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.borrow_mut().as_mut().map(f))
}

/// A Download and Replace is under way (an update of Kipimo waits for it). While a handler
/// is using the page's state, this says yes, to be safe.
pub fn replacing() -> bool {
    STATE.with(|s| {
        s.try_borrow().map_or(true, |st| {
            st.as_ref().is_some_and(|st| st.replacing.is_some())
        })
    })
}

fn exe() -> Result<std::path::PathBuf, String> {
    std::env::current_exe().map_err(|e| e.to_string())
}

fn ignored_list() -> Vec<String> {
    crate::settings::get().ignored
}

fn handle(msg: Msg) {
    match msg {
        Msg::Scan => {
            with(|st| {
                st.message = None;
                st.leftovers_kept = false;
            });
            scan(false)
        }
        Msg::ScanWithPassword => scan(true),
        Msg::FullDiskAccess => page::open_full_disk_access(),
        Msg::RemoveLeftovers => remove_leftovers(),
        Msg::LeftoversOpened(r) => {
            let failed = with(|st| {
                st.cleaning = false;
                match r {
                    Ok(_) => false,
                    Err(e) => {
                        st.leftovers_before = None;
                        st.message = Some(trf(
                            "Couldn't open Login Items settings: {error}",
                            &[("error", &engine_text::text(&e))],
                        ));
                        true
                    }
                }
            })
            .unwrap_or(true);
            if failed {
                refresh();
            } else {
                scan(false);
            }
        }
        Msg::Switch(on) => switch(on),
        Msg::Switched(ids, on, (failed, root)) => {
            with(|st| {
                st.item_notes.retain(|(i, _)| !ids.contains(i));
                st.daemon_error = match root {
                    Err(AdminError::Failed(e)) => Some(e),
                    _ => None,
                };
                for (id, e) in failed {
                    st.item_notes.push((id, couldnt_change(&e)));
                }
                st.switched = Some((ids, on));
            });
            scan(false);
        }
        Msg::Removed(id, name, r) => {
            let rescan = with(|st| {
                st.primary.setEnabled(true);
                st.item_notes.retain(|(i, _)| *i != id);
                match r {
                    Ok(()) => {
                        st.message = Some(trf(
                            "{item} is removed and its files are in your Trash",
                            &[("item", &name)],
                        ));
                        true
                    }
                    Err(AdminError::Cancelled) => false,
                    Err(AdminError::Failed(e)) => {
                        st.item_notes.push((id, couldnt_change(&e)));
                        false
                    }
                }
            })
            .unwrap_or(false);
            if rescan {
                scan(false);
            } else {
                detail();
            }
        }
        Msg::Item(ticket, done, total) => {
            with(|st| {
                if st.ticket == ticket {
                    st.header.busy(
                        true,
                        &trf(
                            "Checking {done} of {total}…",
                            &[
                                ("done", &crate::format::count(done as u64)),
                                ("total", &crate::format::count(total as u64)),
                            ],
                        ),
                    );
                }
            });
        }
        Msg::Scanned(ticket, r) => {
            let done = with(|st| {
                if st.ticket != ticket {
                    return None;
                }
                st.scanning = false;
                match r {
                    Ok(inv) => {
                        if !inv.cancelled {
                            insights::startup_scanned(&inv);
                        }
                        st.btm = (!inv.cancelled).then(|| inv.btm_source.clone());
                        st.scan_ms = Some(inv.elapsed_ms);
                        st.last = Last::Scan;
                        st.error = None;
                        let ids: Vec<String> =
                            st.selected_items().iter().map(|i| i.id.clone()).collect();
                        st.items = inv.items;
                        if !ids.is_empty() {
                            let items = st.items.iter().enumerate();
                            st.selection = items
                                .filter(|(_, it)| ids.contains(&it.id))
                                .map(|(i, _)| Key::Item(i))
                                .collect();
                        }
                        if let Some((ids, on)) = st.switched.take() {
                            st.message = switched_text(&st.items, &ids, on);
                            if let Some(e) = st.daemon_error.take() {
                                let ids = unchanged_daemons(&st.items, &ids, on);
                                let notes = ids.map(|id| (id.clone(), couldnt_change(&e)));
                                st.item_notes.extend(notes);
                            }
                        }
                        if let Some(before) = st.leftovers_before.take() {
                            let left = st.items.iter().filter(|i| i.is_leftover_entry()).count();
                            let removed = before.saturating_sub(left);
                            st.message = (removed > 0).then(|| {
                                trn(
                                    removed as u64,
                                    "Removed {n} leftover entry",
                                    "Removed {n} leftover entries",
                                )
                            });
                            st.leftovers_kept = left > 0;
                        }
                        (!inv.cancelled).then(|| st.items.clone())
                    }
                    Err(e) => {
                        st.switched = None;
                        st.error = Some(engine_text::text(&e));
                        None
                    }
                }
            })
            .flatten();
            // A complete scan: forget ignored problems that are gone or have changed.
            if let Some(items) = done {
                let mut list = ignored_list();
                if ignore::prune_items(&mut list, &items) {
                    ignore::change(|l| *l = list);
                }
            }
            refresh();
        }
        Msg::List(ListEvent::Select(_)) => {
            with(|st| {
                let keys = st.list.selection().into_iter();
                let keys = keys.filter_map(|k| st.keys.get(k)).copied();
                st.selection = keys.filter(|k| *k != Key::Header).collect();
            });
            selection_changed();
        }
        Msg::List(ListEvent::Menu(k, tag)) => command(k, tag),
        Msg::List(_) => {}
        Msg::Repair => repair(),
        Msg::RepairProgress(ticket, done, total, name) => {
            with(|st| {
                if st.ticket != ticket {
                    return;
                }
                st.repair_bar.setHidden(false);
                st.repair_bar.setDoubleValue(if total > 0 {
                    done as f64 / total as f64
                } else {
                    0.0
                });
                let (done, total) = (
                    crate::format::count(done as u64),
                    crate::format::count(total as u64),
                );
                st.header.busy(
                    true,
                    &match name {
                        Some(app) => trf(
                            "Checking signatures {done} of {total} · {app}",
                            &[("done", &done), ("total", &total), ("app", &app)],
                        ),
                        None => trf(
                            "Checking signatures {done} of {total}",
                            &[("done", &done), ("total", &total)],
                        ),
                    },
                );
            });
        }
        Msg::Repaired(ticket, r) => {
            let done = with(|st| {
                if st.ticket != ticket {
                    return None;
                }
                st.repairing = false;
                st.repair_bar.setHidden(true);
                st.repair_button.setEnabled(true);
                match r {
                    Ok(rep) => {
                        st.last = Last::Repair;
                        st.error = None;
                        let complete = !rep.cancelled;
                        st.repair = Some(rep);
                        complete.then_some(())
                    }
                    Err(e) => {
                        st.error = Some(engine_text::text(&e));
                        None
                    }
                }
            })
            .flatten();
            if done.is_some() {
                let apps = with(|st| {
                    st.repair
                        .as_ref()
                        .map(|r| r.broken.iter().chain(&r.unsigned).cloned().collect())
                        .unwrap_or_default()
                })
                .unwrap_or_else(Vec::<AppCheck>::new);
                let mut list = ignored_list();
                if ignore::prune_apps(&mut list, &apps.iter().collect::<Vec<_>>()) {
                    ignore::change(|l| *l = list);
                }
            }
            refresh();
        }
        Msg::Primary => primary(),
        Msg::Disabled(results) => {
            show_outcome(&results);
            scan(false);
        }
        Msg::Copy => {
            if let Some(text) = with(|st| st.commands_text.clone()) {
                let pb = NSPasteboard::generalPasteboard();
                pb.clearContents();
                pb.setString_forType(&crate::util::ns(&text), unsafe { NSPasteboardTypeString });
                with(|st| st.copy.setTitle(&crate::util::ns(&tr("Copied"))));
            }
        }
        Msg::Reveal => {
            if let Some(p) = with(selected_path).flatten() {
                page::reveal(&[p]);
            }
        }
        Msg::Ignore => toggle_ignore(),
        Msg::Reinstall => reinstall(),
        Msg::Routed(info, act) => routed(*info, act),
        Msg::Replace => replace(),
        Msg::ReplaceProgress(path, text, fraction) => {
            with(|st| {
                if st.replacing.as_deref() != Some(path.as_path()) {
                    return;
                }
                st.header.busy(true, &text);
                match fraction {
                    Some(f) => {
                        st.repair_bar.setHidden(false);
                        st.repair_bar.setDoubleValue(f);
                    }
                    None => st.repair_bar.setHidden(true),
                }
            });
        }
        Msg::Replaced(path, r) => replaced(path, r),
    }
}

fn selected_path(st: &mut State) -> Option<PathBuf> {
    match st.selected() {
        Some(Key::Item(i)) => st
            .items
            .get(i)
            .and_then(|it| it.plist_path.clone().or(it.program.clone())),
        Some(Key::Broken(i)) | Some(Key::Unsigned(i)) => selected_app(st, i).map(|a| a.path),
        _ => None,
    }
}

/// The app behind a Broken/Unsigned row.
fn selected_app(st: &State, i: usize) -> Option<AppCheck> {
    let rep = st.repair.as_ref()?;
    match st.selected() {
        Some(Key::Broken(_)) => rep.broken.get(i).cloned(),
        Some(Key::Unsigned(_)) => rep.unsigned.get(i).cloned(),
        _ => None,
    }
}

/// Scans for startup items. With `password`, `sfltool dumpbtm` reads the login and background
/// items if the database can't be (it asks for an administrator password).
fn scan(password: bool) {
    let options = ScanOptions {
        sfltool_fallback: password,
        ..ScanOptions::default()
    };
    let Some((ticket, cancel)) = with(|st| {
        st.cancel.store(true, Ordering::Relaxed);
        st.cancel = Arc::new(AtomicBool::new(false));
        st.ticket = super::next_generation();
        st.started = true;
        st.scanning = true;
        st.repairing = false;
        st.header.busy(true, &tr("Looking for startup items…"));
        (st.ticket, st.cancel.clone())
    }) else {
        return;
    };
    page::spawn(
        Priority::User,
        move || {
            kipimo_startup::scan_isolated(&exe()?, &options, &cancel, |p, _| {
                post(handle, Msg::Item(ticket, p.done, p.total));
            })
        },
        move |r| post(handle, Msg::Scanned(ticket, r.and_then(|r| r))),
    );
}

fn repair() {
    let Some((ticket, cancel)) = with(|st| {
        if st.repairing {
            st.repair_cancel.store(true, Ordering::Relaxed);
            return None;
        }
        if st.replacing.is_some() {
            return None;
        }
        st.repair_cancel = Arc::new(AtomicBool::new(false));
        st.repairing = true;
        st.repair_bar.setDoubleValue(0.0);
        st.repair_bar.setHidden(false);
        st.header.busy(true, &tr("Finding apps…"));
        Some((st.ticket, st.repair_cancel.clone()))
    })
    .flatten() else {
        return;
    };
    page::spawn(
        Priority::User,
        move || {
            kipimo_startup::repair_check_isolated(
                &exe()?,
                &RepairOptions::default(),
                &cancel,
                |e| match e {
                    RepairEvent::Found { total } => {
                        post(handle, Msg::RepairProgress(ticket, 0, total, None))
                    }
                    RepairEvent::Started { .. } => {}
                    RepairEvent::Finished { check, done, total } => post(
                        handle,
                        Msg::RepairProgress(ticket, done, total, Some(check.name.clone())),
                    ),
                },
            )
        },
        move |r| post(handle, Msg::Repaired(ticket, r.and_then(|r| r))),
    );
}

/// Shows the banner when the last scan couldn't read the login and background items, or found
/// entries left by apps that are gone, and moves what's under it out of the way.
fn update_banner(st: &mut State, ignored: &[String]) {
    let leftovers = st
        .items
        .iter()
        .filter(|i| i.is_leftover_entry() && !ignore::item_ignored(i, ignored))
        .count() as u64;
    // Which of Use Password…, Open Full Disk Access… and Remove Leftover Entries show.
    let message = match &st.btm {
        Some(BtmSource::NoAccess) => Some((
            tr(
                "Login and background items need Full Disk Access. Allow it and scan again, or use your password for this scan.",
            ),
            [true, true, false],
        )),
        Some(BtmSource::Unavailable(_)) => Some((
            tr(
                "Kipimo couldn't read the login and background items. Your password lets it read them for this scan.",
            ),
            [true, false, false],
        )),
        _ if leftovers > 0 && st.leftovers_kept => Some((
            trn(
                leftovers,
                "macOS kept {n} leftover entry. It can't start, since its app is gone. Ignore it to stop the warning.",
                "macOS kept {n} leftover entries. They can't start, since their apps are gone. Ignore them to stop the warning.",
            ),
            [false, false, true],
        )),
        _ if leftovers > 0 => Some((
            trn(
                leftovers,
                "{n} login or background entry belongs to an app that is gone.",
                "{n} login or background entries belong to apps that are gone.",
            ),
            [false, false, true],
        )),
        _ => None,
    };
    let show = message.is_some();
    if let Some((text, buttons)) = message {
        for (b, on) in st.banner.buttons.iter().zip(buttons) {
            b.setHidden(!on);
            b.setEnabled(!st.cleaning && !st.scanning);
        }
        st.banner.set_message(&text);
    }
    if show != st.banner_shown {
        let dy = if show { BANNER_SPACE } else { -BANNER_SPACE };
        let views: [&NSView; 3] = [&st.list.scroll, &st.sep, &st.pane];
        for v in views {
            let mut f = v.frame();
            f.origin.y += dy;
            f.size.height -= dy;
            v.setFrame(f);
        }
        st.banner.view.setHidden(!show);
        st.banner_shown = show;
    }
}

/// Stops the leftover entries' jobs and opens Login Items, then scans again once macOS has
/// had a few seconds to drop them.
fn remove_leftovers() {
    let Some(items) = with(|st| {
        if st.cleaning || st.scanning {
            return Vec::new();
        }
        let items: Vec<StartupItem> = st
            .items
            .iter()
            .filter(|i| i.is_leftover_entry())
            .cloned()
            .collect();
        if !items.is_empty() {
            st.cleaning = true;
            st.leftovers_before = Some(items.len());
            st.header
                .busy(true, &tr("Waiting for macOS to remove leftover entries…"));
        }
        items
    })
    .filter(|i| !i.is_empty()) else {
        return;
    };
    refresh();
    page::spawn(
        Priority::User,
        move || {
            let r = kipimo_startup::remove_leftover_entries(&items);
            if r.is_ok() {
                std::thread::sleep(Duration::from_secs(4));
            }
            r
        },
        move |r| post(handle, Msg::LeftoversOpened(r.and_then(|r| r))),
    );
}

fn couldnt_change(error: &str) -> String {
    trf(
        "Couldn't change it: {error}",
        &[("error", &engine_text::text(error))],
    )
}

// ── Turning items off and on ───────────────────────────────────────────────

/// Won't start on its own, whatever turned it off.
fn is_off(item: &StartupItem) -> bool {
    item.state.enabled == Some(false) || item.state.launchd_override_disabled == Some(true)
}

/// The selected items that can go on (or off) here, and whether that takes a password.
fn to_switch(items: &[&StartupItem], on: bool) -> (Vec<StartupItem>, bool) {
    let mut password = false;
    let items = items.iter().filter(|i| is_off(i) == on).filter(|i| {
        let how = kipimo_startup::switchable(i, on);
        password |= how == Some(Switch::Password);
        how.is_some()
    });
    (items.map(|i| (*i).clone()).collect(), password)
}

fn switch_title(on: bool, password: bool) -> String {
    match (on, password) {
        (false, false) => tr("Turn Off"),
        (true, false) => tr("Turn On"),
        (false, true) => tr("Turn Off with Password…"),
        (true, true) => tr("Turn On with Password…"),
    }
}

/// Nothing is asked first: it is undone the same way.
fn switch(on: bool) {
    let items = with(|st| {
        let (items, _) = to_switch(&st.selected_items(), on);
        if st.scanning || st.switched.is_some() || items.is_empty() {
            return Vec::new();
        }
        let ids = items.iter().map(|i| i.id.clone()).collect();
        st.switched = Some((ids, on));
        st.header.busy(
            true,
            &if on {
                tr("Turning on…")
            } else {
                tr("Turning off…")
            },
        );
        items
    })
    .unwrap_or_default();
    if items.is_empty() {
        return;
    }
    detail();
    let ids: Vec<String> = items.iter().map(|i| i.id.clone()).collect();
    page::spawn(
        Priority::User,
        move || kipimo_startup::switch_items(&items, on),
        move |r| {
            let r = r.unwrap_or_else(|e| (Vec::new(), Err(AdminError::Failed(e))));
            post(handle, Msg::Switched(ids, on, r))
        },
    );
}

/// What the scan after a switch found: only what really changed counts.
fn switched_text(items: &[StartupItem], ids: &[String], on: bool) -> Option<String> {
    let changed: Vec<&StartupItem> = items
        .iter()
        .filter(|i| ids.contains(&i.id) && is_off(i) != on)
        .collect();
    let n = changed.len() as u64;
    Some(match (&changed[..], on) {
        ([], _) => return None,
        ([one], false) => trf("{item} is off and stays off", &[("item", &one.name)]),
        ([one], true) => trf("{item} is on", &[("item", &one.name)]),
        (_, false) => trn(
            n,
            "{n} item is off and stays off",
            "{n} items are off and stay off",
        ),
        (_, true) => trn(n, "{n} item is on", "{n} items are on"),
    })
}

/// The daemons the scan after a switch found as they were.
fn unchanged_daemons<'a>(
    items: &'a [StartupItem],
    ids: &'a [String],
    on: bool,
) -> impl Iterator<Item = &'a String> {
    let unchanged = move |i: &&StartupItem| {
        i.kind == ItemKind::LaunchDaemon && (is_off(i) == on || on && i.state.loaded == Some(false))
    };
    let all = items.iter().filter(unchanged).map(|i| &i.id);
    all.filter(|id| ids.contains(id))
}

// ── The shortcut menu ──────────────────────────────────────────────────────

const TURN_OFF: isize = 1;
const TURN_ON: isize = 2;
const SHOW: isize = 3;
const IGNORE: isize = 4;

/// What a right-click acts on: the selection when the row is part of it, else that row.
fn clicked(st: &State, row: usize) -> Vec<Key> {
    match st.keys.get(row) {
        Some(k) if st.selection.contains(k) => st.selection.clone(),
        Some(Key::Header) | None => Vec::new(),
        Some(k) => vec![*k],
    }
}

fn commands(row: usize) -> Vec<(String, isize)> {
    let ignored = ignored_list();
    with(|st| {
        let mut out = Vec::new();
        let keys = clicked(st, row);
        let items: Vec<&StartupItem> = keys
            .iter()
            .filter_map(|k| match k {
                Key::Item(i) => st.items.get(*i),
                _ => None,
            })
            .collect();
        for (on, tag) in [(false, TURN_OFF), (true, TURN_ON)] {
            let (targets, password) = to_switch(&items, on);
            if !targets.is_empty() && !st.scanning && st.switched.is_none() {
                out.push((switch_title(on, password), tag));
            }
        }
        if let [key] = keys[..] {
            out.push((tr("Show in Finder"), SHOW));
            let ignore = match key {
                Key::Item(i) => st
                    .items
                    .get(i)
                    .filter(|i| i.needs_attention())
                    .map(|i| ignore::item_ignored(i, &ignored)),
                _ => None,
            };
            if let Some(on) = ignore {
                out.push((ignore_title(on), IGNORE));
            }
        }
        out
    })
    .unwrap_or_default()
}

fn command(row: usize, tag: isize) {
    with(|st| {
        let keys = clicked(st, row);
        if keys != st.selection {
            st.selection = keys;
            st.list.select_key(row);
        }
    });
    selection_changed();
    match tag {
        TURN_OFF => switch(false),
        TURN_ON => switch(true),
        SHOW => handle(Msg::Reveal),
        IGNORE => toggle_ignore(),
        _ => {}
    }
}

/// Removes the selected system-wide item after macOS asks for a password.
fn remove_with_password() {
    let Some(item) = with(|st| match st.selected() {
        Some(Key::Item(i)) => st.items.get(i).cloned(),
        _ => None,
    })
    .flatten() else {
        return;
    };
    let Some(ActionOutcome::NeedsAdmin { remove }) = plan(&item) else {
        return;
    };
    if !page::confirm(
        &trf("Remove {item}?", &[("item", &item.name)]),
        &tr(
            "Kipimo stops it and moves its files to your Trash. macOS asks for your administrator password first.",
        ),
        &tr("Remove"),
    ) {
        return;
    }
    with(|st| st.primary.setEnabled(false));
    let (id, name) = (item.id.clone(), item.name.clone());
    page::spawn(
        Priority::User,
        move || kipimo_startup::run_with_password(&[remove]),
        move |r| {
            let r = r.unwrap_or_else(|e| Err(AdminError::Failed(e)));
            post(handle, Msg::Removed(id, name, r))
        },
    );
}

/// What removing one item takes.
fn plan(item: &StartupItem) -> Option<ActionOutcome> {
    let mut results = kipimo_startup::disable_items(std::slice::from_ref(item));
    results.pop().map(|r| r.outcome)
}

fn refresh() {
    let ignored = ignored_list();
    with(|st| {
        update_banner(st, &ignored);
        // While a scan, check or download runs, its progress stays in the header.
        if !st.scanning && !st.repairing && !st.cleaning && st.replacing.is_none() {
            let line = match (&st.message, status_line(st, &ignored)) {
                (Some(m), l) if l.is_empty() => m.clone(),
                (Some(m), l) => format!("{m} · {l}"),
                (None, l) => l,
            };
            st.header.busy(false, &line);
        }
        let mut rows = Vec::new();
        let mut keys = Vec::new();
        let push = |r: Row, k: Key, rows: &mut Vec<Row>, keys: &mut Vec<Key>| {
            let mut r = r;
            r.key = keys.len();
            rows.push(r);
            keys.push(k);
        };
        if let Some(rep) = &st.repair {
            let counted = |v: &[AppCheck]| {
                v.iter()
                    .filter(|a| !ignore::app_ignored(a, &ignored))
                    .count()
            };
            let mut h = Row::header(
                0,
                fill(
                    &trn(
                        rep.checked as u64,
                        "App signatures: {broken} of {n} app broken",
                        "App signatures: {broken} of {n} apps broken",
                    ),
                    &[("broken", &crate::format::count(counted(&rep.broken) as u64))],
                ),
            );
            h.value = trf(
                "{n} unsigned",
                &[("n", &crate::format::count(counted(&rep.unsigned) as u64))],
            );
            push(h, Key::Header, &mut rows, &mut keys);
            // Ignored apps go last in their group, dimmed.
            for want_ignored in [false, true] {
                for (i, a) in rep.broken.iter().enumerate() {
                    let ig = ignore::app_ignored(a, &ignored);
                    if ig == want_ignored {
                        push(app_row(a, true, ig), Key::Broken(i), &mut rows, &mut keys);
                    }
                }
            }
            for want_ignored in [false, true] {
                for (i, a) in rep.unsigned.iter().enumerate() {
                    let ig = ignore::app_ignored(a, &ignored);
                    if ig == want_ignored {
                        push(
                            app_row(a, false, ig),
                            Key::Unsigned(i),
                            &mut rows,
                            &mut keys,
                        );
                    }
                }
            }
            if rep.broken.is_empty() && rep.unsigned.is_empty() {
                let mut r = Row::new(0, tr("Every app's signature checks out"));
                r.icon = Some(Icon::Symbol("checkmark.seal", Tint::Green));
                push(r, Key::Header, &mut rows, &mut keys);
            }
        }
        let flagged: Vec<bool> = st
            .items
            .iter()
            .map(|i| i.needs_attention() && !ignore::item_ignored(i, &ignored))
            .collect();
        let mut order: Vec<usize> = (0..st.items.len()).collect();
        order.sort_by_key(|&i| {
            (
                section(&st.items[i]),
                !flagged[i],
                st.items[i].is_apple(),
                st.items[i].name.to_lowercase(),
            )
        });
        let mut last = usize::MAX;
        for i in order {
            let it = &st.items[i];
            let ig = ignore::item_ignored(it, &ignored);
            let sec = section(it);
            if sec != last {
                let n = st.items.iter().filter(|x| section(x) == sec).count();
                let mut h = Row::header(0, section_title(sec));
                h.value = crate::format::count(n as u64);
                push(h, Key::Header, &mut rows, &mut keys);
                last = sec;
            }
            let mut r = Row::new(0, &it.name);
            r.icon = Some(Icon::Symbol(
                symbol(it),
                if flagged[i] {
                    Tint::Orange
                } else {
                    Tint::Secondary
                },
            ));
            let who = it
                .developer
                .clone()
                .or_else(|| {
                    let signed = it.signature.as_ref().filter(|s| s.signer.is_some());
                    signed.map(engine_text::signer)
                })
                .or_else(|| it.owner.as_ref().map(|o| o.name.clone()))
                .unwrap_or_else(|| it.label.clone());
            r.subtitle = match &it.program {
                Some(p) => format!("{who} · {}", page::tilde(p)),
                None => who,
            };
            let mut flags = it.flags.clone();
            if it.is_orphaned()
                && !flags.contains(&Flag::OwnerAppMissing)
                && !flags.contains(&Flag::ProgramMissing)
            {
                flags.push(Flag::OwnerAppMissing);
            }
            if ig {
                r.badges.push(ignored_badge());
            }
            for f in flags {
                r.badges.push(flag_badge(f, ig));
            }
            r.value = state_text(it);
            r.value_tint = Tint::Secondary;
            r.dim = it.is_apple() || ig;
            push(r, Key::Item(i), &mut rows, &mut keys);
        }
        // Keep the selection on the same entry when the rows move (after Ignore).
        st.keys = keys;
        st.list.set_rows(rows);
        let selection = st.selection.iter();
        let selection: Vec<usize> = selection
            .filter_map(|s| st.keys.iter().position(|k| k == s))
            .collect();
        st.list.select_keys(&selection);
    });
    selection_changed();
}

/// The selection changed (or what it shows did): update the pane, and for a broken app look
/// up, offline, where a good copy could come from.
fn selection_changed() {
    let lookup = with(|st| {
        let path = match st.selected() {
            Some(Key::Broken(i)) => selected_app(st, i).map(|a| a.path),
            _ => None,
        };
        if st.route.as_ref().map(|r| &r.path) != path.as_ref() {
            st.route = None;
        }
        path.filter(|_| st.route.is_none())
    })
    .flatten();
    detail();
    if let Some(path) = lookup {
        find_route(path, false, false);
    }
}

fn toggle_ignore() {
    enum Target {
        Item(Box<StartupItem>),
        App(Box<AppCheck>),
    }
    let Some(target) = with(|st| match st.selected() {
        Some(Key::Item(i)) => st
            .items
            .get(i)
            .cloned()
            .map(|it| Target::Item(Box::new(it))),
        Some(Key::Broken(i)) | Some(Key::Unsigned(i)) => {
            selected_app(st, i).map(|a| Target::App(Box::new(a)))
        }
        _ => None,
    })
    .flatten() else {
        return;
    };
    let ignored = ignored_list();
    match target {
        Target::Item(it) => {
            if ignore::item_ignored(&it, &ignored) {
                ignore::change(|l| ignore::unignore_item(l, &it));
            } else {
                ignore::change(|l| ignore::ignore_item(l, &it));
            }
        }
        Target::App(a) => {
            if ignore::app_ignored(&a, &ignored) {
                ignore::change(|l| ignore::unignore_app(l, &a));
            } else {
                ignore::change(|l| ignore::ignore_app(l, &a));
            }
        }
    }
    refresh();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, kind: &str, off: bool, loaded: bool) -> StartupItem {
        serde_json::from_value(serde_json::json!({
            "id": id, "kind": kind, "scope": "System", "label": id, "name": id,
            "plist_path": format!("/Library/{id}.plist"), "arguments": [],
            "state": {"launchd_override_disabled": off, "loaded": loaded, "disabled_key": false, "background": "NotFound"},
            "flags": [],
        }))
        .unwrap()
    }

    #[test]
    fn a_mixed_selection_switches_only_what_can_change() {
        let items = [
            item("agent-on", "LaunchAgent", false, true),
            item("agent-off", "LaunchAgent", true, false),
            item("daemon-off", "LaunchDaemon", true, false),
            item("login", "LoginItem", false, true),
        ];
        let all: Vec<&StartupItem> = items.iter().collect();
        let ids = |on| {
            let (items, password) = to_switch(&all, on);
            (
                items.into_iter().map(|i| i.id).collect::<Vec<_>>(),
                password,
            )
        };
        assert_eq!(ids(false), (vec!["agent-on".into()], false));
        assert_eq!(
            ids(true),
            (vec!["agent-off".into(), "daemon-off".into()], true)
        );
    }

    #[test]
    fn only_daemons_that_stayed_as_they_were_are_reported() {
        let after = [
            item("went-on", "LaunchDaemon", false, true),
            item("refused", "LaunchDaemon", true, false),
            item("not-started", "LaunchDaemon", false, false),
            item("not-asked", "LaunchDaemon", true, false),
        ];
        let ids = ["went-on", "refused", "not-started"].map(String::from);
        let left: Vec<_> = unchanged_daemons(&after, &ids, true).collect();
        assert_eq!(left, ["refused", "not-started"]);
        let left: Vec<_> = unchanged_daemons(&after, &ids, false).collect();
        assert_eq!(left, ["went-on", "not-started"]);
    }
}
