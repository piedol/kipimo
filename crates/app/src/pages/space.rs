//! Space (tool C): pick a root, scan it with live progress, and drill down
//! through folders sorted by size, each with a bar showing its share of the
//! folder above, or as a map of nested rectangles. Reveal in Finder or move one or more items
//! to the Trash. Before
//! scanning a home folder or a disk without Full Disk Access, Kipimo explains
//! that macOS would ask about each protected folder, and waits for the user.
//! The map is dropped when the page closes.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use kipimo_space::{
    Entry, EntryKind, FileEntry, NodeId, NodeState, ScanOptions, ScanProgress, ScanSummary,
    ScanTarget, SpaceMap, TargetKind, TrashOutcome, TrashResult, TrashSkip,
};
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSButton, NSPopUpButton, NSSegmentedControl, NSView};
use objc2_foundation::NSRect;

use crate::engine_text;
use crate::format;
use crate::i18n::{tr, trf, trn};
use crate::i18n_text::fill;
use crate::list::{Icon, List, ListEvent, Row};
use crate::page::{self, Footer, Header, MARGIN, Priority, post};
use crate::tools_window::ToolPage;
use crate::treemap::{Tile, Treemap};
use crate::ui::{Weight, rect};
use crate::widgets::{self, Banner, Targets, Tint};

pub struct Page;

impl ToolPage for Page {
    fn view(&mut self, mtm: MainThreadMarker, frame: NSRect) -> Retained<NSView> {
        build(mtm, frame)
    }

    fn closed(&mut self) {
        // Dropping the state drops the map (the scan thread lets go of its copy once cancelled).
        if let Some(st) = STATE.with(|s| s.borrow_mut().take()) {
            st.cancel.store(true, Ordering::Relaxed);
        }
    }
}

enum Msg {
    Scan,
    PickTarget(usize),
    Progress(u64, ScanProgress),
    Scanned(u64, Result<ScanSummary, String>),
    List(ListEvent),
    Crumb(u32),
    Mode(usize),
    Reveal,
    Trash,
    Trashed(u64, Vec<TrashResult>),
    FullDiskAccess,
    Folder(PathBuf),
}

/// What a row stands for.
#[derive(Clone)]
enum Item {
    Folder(NodeId, PathBuf, u64),
    File(PathBuf, u64),
    Other,
}

impl Item {
    fn file(&self) -> Option<(&PathBuf, u64)> {
        match self {
            Item::Folder(_, p, b) | Item::File(p, b) => Some((p, *b)),
            Item::Other => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum View {
    Folders,
    Map,
    Largest,
}

const VIEWS: [View; 3] = [View::Folders, View::Map, View::Largest];

struct State {
    ticket: u64,
    cancel: Arc<AtomicBool>,
    header: Header,
    footer: Footer,
    picker: Retained<NSPopUpButton>,
    scan_button: Retained<NSButton>,
    trash_button: Retained<NSButton>,
    reveal_button: Retained<NSButton>,
    mode: Retained<NSSegmentedControl>,
    banner: Banner,
    crumbs: Retained<NSView>,
    crumb_targets: Targets,
    list: List,
    treemap: Retained<Treemap>,
    _targets: Targets,
    body: NSRect,
    width: f64,
    choices: Vec<ScanTarget>,
    /// A folder that isn't among the choices; the picker lists it last.
    custom: Option<PathBuf>,
    choice: usize,
    map: Option<SpaceMap>,
    current: Option<NodeId>,
    scanning: bool,
    accepted_prompts: bool,
    view: View,
    /// What is selected, with sizes: rows and tiles move when the content changes.
    selected: Vec<(PathBuf, u64)>,
    /// What the last move to the Trash did, shown while nothing is selected.
    note: String,
    items: Vec<Item>,
    last_refresh: Instant,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

const CRUMBS_H: f64 = 30.0;

fn build(mtm: MainThreadMarker, frame: NSRect) -> Retained<NSView> {
    let (w, h) = (frame.size.width, frame.size.height);
    let root = page::root(mtm, frame);
    let mut targets = Targets::default();
    let mut header = Header::new(
        mtm,
        &root,
        w,
        &tr("Space"),
        &tr("See what fills your disk, folder by folder, largest first."),
    );
    let scan_titles = [tr("Scan"), tr("Scan Again"), tr("Scan Anyway"), tr("Stop")];
    let scan_button = header.button_for_titles(mtm, &root, &scan_titles, &mut targets, || {
        post(handle, Msg::Scan)
    });
    let choices = kipimo_space::scan_targets();
    let names: Vec<String> = choices
        .iter()
        .map(|t| match t.kind {
            TargetKind::Home => trf("Home folder ({name})", &[("name", &t.name)]),
            _ => trf(
                "{name} ({size} used)",
                &[("name", &t.name), ("size", &format::bytes(t.used_bytes))],
            ),
        })
        .collect();
    let picker = widgets::popup(mtm, &names, 0, &mut targets, |i| {
        post(handle, Msg::PickTarget(i))
    });
    // Left of the Scan button, whose width depends on the language.
    picker.setFrame(rect(header.left_edge() - 250.0, 12.0, 250.0, 25.0));
    widgets::pin_right(&picker);
    root.addSubview(&picker);
    header
        .status
        .setFrame(rect(w - MARGIN - 420.0, 40.0, 420.0, 15.0));

    let fda = tr("Open Full Disk Access…");
    let banner = Banner::new(
        mtm,
        rect(MARGIN, page::HEADER_H, w - 2.0 * MARGIN, 52.0),
        "lock.shield",
        Tint::Orange,
        &tr(
            "Without Full Disk Access, macOS asks about each protected folder (Desktop, Documents, Downloads, other apps' data) and the scan waits for your answer. Allow it first, or click Scan Anyway.",
        ),
        &mut targets,
        vec![(&fda, Box::new(|| post(handle, Msg::FullDiskAccess)))],
    );
    widgets::stretch_width(&banner.view);
    banner.view.setHidden(true);
    root.addSubview(&banner.view);

    let mode = widgets::segments(
        mtm,
        &[tr("Folders"), tr("Map"), tr("Largest files")],
        &mut targets,
        |i| post(handle, Msg::Mode(i)),
    );
    let mode_w = mode.frame().size.width;
    mode.setFrame(rect(
        w - MARGIN - mode_w,
        page::HEADER_H + 3.0,
        mode_w,
        24.0,
    ));
    widgets::pin_right(&mode);
    root.addSubview(&mode);
    let crumbs = crate::ui::flipped(
        mtm,
        rect(
            MARGIN,
            page::HEADER_H,
            w - 2.0 * MARGIN - mode_w - 20.0,
            CRUMBS_H,
        ),
    );
    widgets::stretch_width(&crumbs);
    root.addSubview(&crumbs);

    let body = page::body(w, h, CRUMBS_H + 4.0);
    let list = List::new(mtm, body, 38.0, |e| post(handle, Msg::List(e)));
    list.set_empty_text(&tr("Pick a place and click Scan."));
    list.allow_multiple();
    list.set_commands(|_| commands());
    list.add_to(&root);
    let treemap = Treemap::new(
        mtm,
        rect(MARGIN, body.origin.y, w - 2.0 * MARGIN, body.size.height),
        |e| post(handle, Msg::List(e)),
        |_| commands(),
    );
    widgets::stretch(&treemap);
    treemap.setHidden(true);
    root.addSubview(&treemap);
    let mut footer = Footer::new(mtm, &root, w, h);
    let trash_button = footer.button(mtm, &root, &tr("Move to Trash…"), &mut targets, || {
        post(handle, Msg::Trash)
    });
    let reveal_button = footer.button(mtm, &root, &tr("Show in Finder"), &mut targets, || {
        post(handle, Msg::Reveal)
    });
    trash_button.setEnabled(false);
    reveal_button.setEnabled(false);
    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            ticket: super::next_generation(),
            cancel: Arc::new(AtomicBool::new(false)),
            header,
            footer,
            picker,
            scan_button,
            trash_button,
            reveal_button,
            mode,
            banner,
            crumbs,
            crumb_targets: Targets::default(),
            list,
            treemap,
            _targets: targets,
            body,
            width: w,
            choices,
            custom: None,
            choice: 0,
            map: None,
            current: None,
            scanning: false,
            accepted_prompts: false,
            view: View::Folders,
            selected: Vec::new(),
            note: String::new(),
            items: Vec::new(),
            last_refresh: Instant::now(),
        })
    });
    root
}

/// Scan a specific folder or drive.
pub fn scan_folder(path: PathBuf) {
    post(handle, Msg::Folder(path));
}

/// `kipimo://demo/space/<row>` opens that folder; `map` and `largest` switch the view;
/// `scan=<folder>` scans one; `select=<row>+<row>` selects.
#[cfg(dev)]
pub fn demo(arg: &str) {
    let show = |i: usize| {
        post(handle, Msg::Mode(i));
        with(|st| st.mode.setSelectedSegment(i as isize));
    };
    match arg {
        "map" => show(1),
        "largest" => show(2),
        _ => {
            if let Some(folder) = arg.strip_prefix("scan=") {
                scan_folder(PathBuf::from(folder));
            } else if let Some(keys) = arg.strip_prefix("select=") {
                let keys: Vec<usize> = keys.split('+').filter_map(|k| k.parse().ok()).collect();
                with(|st| match st.view {
                    View::Map => st.treemap.select(keys),
                    _ => st.list.select_keys(&keys),
                });
            } else if let Ok(k) = arg.parse::<usize>() {
                post(handle, Msg::List(ListEvent::DoubleClick(k)));
            }
        }
    }
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.borrow_mut().as_mut().map(f))
}

fn handle(msg: Msg) {
    match msg {
        Msg::Scan => scan(),
        Msg::PickTarget(i) => {
            with(|st| {
                st.choice = i;
                st.accepted_prompts = false;
                st.banner.view.setHidden(true);
                st.scan_button.setTitle(&crate::util::ns(&tr("Scan")));
            });
        }
        Msg::Folder(p) => {
            with(|st| {
                if st.scanning {
                    st.cancel.store(true, Ordering::Relaxed);
                    st.scanning = false;
                }
                // A drive is in the list; any other folder joins it.
                let listed = st
                    .choices
                    .iter()
                    .position(|t| t.kind != TargetKind::Home && t.path == p);
                st.choice = listed.unwrap_or(st.choices.len());
                if listed.is_none() {
                    if st.custom.is_some() {
                        st.picker.removeItemAtIndex(st.choice as isize);
                    }
                    let title = crate::util::ns(&page::tilde(&p));
                    st.picker.addItemWithTitle(&title);
                    st.custom = Some(p);
                }
                st.picker.selectItemAtIndex(st.choice as isize);
            });
            scan();
        }
        Msg::Progress(ticket, p) => {
            let refresh_rows = with(|st| {
                if st.ticket != ticket {
                    return false;
                }
                st.header.busy(
                    true,
                    &fill(
                        &trn(
                            p.files,
                            "Scanning… {size} in {n} file · {path}",
                            "Scanning… {size} in {n} files · {path}",
                        ),
                        &[
                            ("size", &format::bytes(p.bytes)),
                            (
                                "path",
                                &p.current_path
                                    .as_deref()
                                    .map(page::tilde)
                                    .unwrap_or_default(),
                            ),
                        ],
                    ),
                );
                if st.last_refresh.elapsed().as_millis() > 1000 {
                    st.last_refresh = Instant::now();
                    return true;
                }
                false
            })
            .unwrap_or(false);
            if refresh_rows {
                refresh();
            }
        }
        Msg::Scanned(ticket, r) => {
            with(|st| {
                if st.ticket != ticket {
                    return;
                }
                st.scanning = false;
                match r {
                    Ok(s) => {
                        let mut line = fill(
                            &trn(
                                s.totals.files,
                                "{size} in {n} file, {seconds} s",
                                "{size} in {n} files, {seconds} s",
                            ),
                            &[
                                ("size", &format::bytes(s.totals.bytes)),
                                ("seconds", &format::decimal(s.elapsed_ms as f64 / 1000.0, 1)),
                            ],
                        );
                        if s.needs_full_disk_access > 0 {
                            line = format!(
                                "{line} · {}",
                                trn(
                                    s.needs_full_disk_access,
                                    "{n} folder needs Full Disk Access",
                                    "{n} folders need Full Disk Access",
                                )
                            );
                        }
                        st.header.busy(false, &line);
                    }
                    Err(e) => st.header.busy(false, &e),
                }
            });
            refresh();
        }
        Msg::List(e) => match e {
            ListEvent::DoubleClick(k) | ListEvent::Disclose(k) => {
                let node = with(|st| match st.items.get(k) {
                    Some(Item::Folder(n, _, _)) => Some(*n),
                    _ => None,
                })
                .flatten();
                if let Some(n) = node {
                    with(|st| {
                        st.current = Some(n);
                        if st.view == View::Largest {
                            st.view = View::Folders;
                            st.mode.setSelectedSegment(0);
                        }
                    });
                    refresh();
                }
            }
            ListEvent::Select(_) => selection_changed(),
            ListEvent::Menu(k, tag) => command(k, tag),
            ListEvent::Toggle(_) => {}
        },
        Msg::Crumb(n) => {
            with(|st| st.current = Some(NodeId(n)));
            refresh();
        }
        Msg::Mode(i) => {
            with(|st| st.view = VIEWS[i.min(2)]);
            refresh();
        }
        Msg::Reveal => {
            let paths: Vec<PathBuf> = selected().into_iter().map(|(p, _)| p).collect();
            page::reveal(&paths);
        }
        Msg::Trash => trash(),
        Msg::Trashed(ticket, results) => {
            let note = results_note(&results);
            with(|st| {
                if st.ticket == ticket {
                    st.note = note;
                }
            });
            refresh();
        }
        Msg::FullDiskAccess => page::open_full_disk_access(),
    }
}

fn scan() {
    let fda = page::full_disk_access();
    let Some((ticket, cancel, root)) = with(|st| {
        if st.scanning {
            st.cancel.store(true, Ordering::Relaxed);
            return None;
        }
        let custom = st.custom.as_ref().filter(|_| st.choice >= st.choices.len());
        let (root, protected) = match custom {
            // A folder is as protected as the volume it is on (the startup disk or a
            // network share can hold folders macOS asks about).
            Some(p) => {
                let volume = st
                    .choices
                    .iter()
                    .filter(|t| t.kind != TargetKind::Home && p.starts_with(&t.path))
                    .max_by_key(|t| t.path.as_os_str().len());
                let protected =
                    volume.is_none_or(|t| t.kind == TargetKind::StartupDisk || !t.local);
                (p.clone(), protected)
            }
            None => {
                let t = st.choices.get(st.choice)?;
                (
                    t.path.clone(),
                    matches!(t.kind, TargetKind::Home | TargetKind::StartupDisk) || !t.local,
                )
            }
        };
        if protected && fda == Some(false) && !st.accepted_prompts {
            st.banner.view.setHidden(false);
            st.accepted_prompts = true;
            st.scan_button
                .setTitle(&crate::util::ns(&tr("Scan Anyway")));
            relayout(st);
            return None;
        }
        st.banner.view.setHidden(true);
        relayout(st);
        st.cancel = Arc::new(AtomicBool::new(false));
        st.ticket = super::next_generation();
        st.note.clear();
        st.scanning = true;
        st.scan_button.setTitle(&crate::util::ns(&tr("Stop")));
        st.header.busy(true, &tr("Scanning…"));
        Some((st.ticket, st.cancel.clone(), root))
    })
    .flatten() else {
        refresh();
        return;
    };
    let map = match SpaceMap::new(&root, ScanOptions::default()) {
        Ok(m) => m,
        Err(e) => {
            with(|st| {
                st.scanning = false;
                st.header.busy(false, &engine_text::space_error(&e));
            });
            return;
        }
    };
    with(|st| {
        st.current = Some(map.root());
        st.map = Some(map.clone());
    });
    refresh();
    page::spawn(
        Priority::User,
        move || {
            map.scan(&cancel, |p| post(handle, Msg::Progress(ticket, p.clone())))
                .map_err(|e| engine_text::space_error(&e))
        },
        move |r| post(handle, Msg::Scanned(ticket, r.and_then(|r| r))),
    );
}

fn relayout(st: &State) {
    let shift = if st.banner.view.isHidden() { 0.0 } else { 60.0 };
    let mut c = st.crumbs.frame();
    c.origin.y = page::HEADER_H + shift;
    st.crumbs.setFrame(c);
    let mut m = st.mode.frame();
    m.origin.y = page::HEADER_H + shift + 3.0;
    st.mode.setFrame(m);
    crate::widgets::set_top(&st.list.scroll, st.body.origin.y + shift);
    crate::widgets::set_top(&st.treemap, st.body.origin.y + shift);
}

fn selected() -> Vec<(PathBuf, u64)> {
    with(|st| st.selected.clone()).unwrap_or_default()
}

/// The sum of a selection. In the map it can hold a folder and something inside it, which
/// count once.
fn total(items: &[(PathBuf, u64)]) -> u64 {
    let mut items: Vec<&(PathBuf, u64)> = items.iter().collect();
    // Whatever is inside a folder comes right after it.
    items.sort();
    items.dedup_by(|next, kept| next.0.starts_with(&kept.0));
    items.iter().map(|(_, b)| b).sum()
}

fn selection_changed() {
    with(|st| {
        let keys = match st.view {
            View::Map => st.treemap.selection(),
            _ => st.list.selection(),
        };
        let files = keys.iter().filter_map(|k| st.items.get(*k)?.file());
        let items: Vec<(PathBuf, u64)> = files.map(|(p, b)| (p.clone(), b)).collect();
        if !items.is_empty() {
            st.note.clear();
        }
        let text = match &items[..] {
            [] => st.note.clone(),
            [(p, b)] => format!("{} · {}", page::tilde(p), format::bytes(*b)),
            many => format!(
                "{} · {}",
                trn(many.len() as u64, "{n} item selected", "{n} items selected"),
                format::bytes(total(many))
            ),
        };
        st.trash_button
            .setEnabled(!items.is_empty() && !st.scanning);
        st.reveal_button.setEnabled(!items.is_empty());
        widgets::set_text(&st.footer.text, &text);
        st.selected = items;
    });
}

const SHOW: isize = 1;
const TRASH: isize = 2;

fn commands() -> Vec<(String, isize)> {
    let mut out = vec![(tr("Show in Finder"), SHOW)];
    if with(|st| !st.scanning) == Some(true) {
        out.push((tr("Move to Trash…"), TRASH));
    }
    out
}

/// A right-click acts on the selection when it is on part of it, else on that row.
fn command(key: usize, tag: isize) {
    with(|st| {
        if st.view != View::Map {
            st.list.click(key);
        }
    });
    selection_changed();
    match tag {
        SHOW => handle(Msg::Reveal),
        TRASH => trash(),
        _ => {}
    }
}

/// What a move to the Trash did, in a line.
pub fn results_note(results: &[TrashResult]) -> String {
    let name = |r: &TrashResult| {
        let name = r.path.file_name().unwrap_or_default();
        name.to_string_lossy().into_owned()
    };
    let problem = |r: &TrashResult| match &r.outcome {
        // Something moved with its folder is no problem, nor is what the user stopped.
        TrashOutcome::Moved { .. }
        | TrashOutcome::Skipped(TrashSkip::InsideAnotherSelectedItem | TrashSkip::Cancelled) => {
            None
        }
        TrashOutcome::Skipped(s) => Some(trf(
            "Left in place: {reason}",
            &[("reason", &engine_text::trash_skip(s))],
        )),
        TrashOutcome::Failed { error } => Some(trf(
            "Couldn't move it: {error}",
            &[("error", &engine_text::text(error))],
        )),
    };
    let moved = |r: &&TrashResult| matches!(r.outcome, TrashOutcome::Moved { .. });
    let first = results.iter().find(moved);
    let mut lines = Vec::new();
    match (results.iter().filter(moved).count(), first) {
        (1, Some(one)) => lines.push(trf("{name} is in the Trash.", &[("name", &name(one))])),
        (0, _) => {}
        (n, _) => lines.push(trn(
            n as u64,
            "{n} item is in the Trash. Put Back in Finder restores it.",
            "{n} items are in the Trash. Put Back in Finder restores them.",
        )),
    }
    for r in results {
        if let Some(problem) = problem(r) {
            lines.push(match results.len() {
                1 => problem,
                _ => format!("{}: {problem}.", name(r)),
            });
        }
    }
    lines.join(" ")
}

fn trash() {
    let items = selected();
    let size = format::bytes(total(&items));
    let (title, detail) = match &items[..] {
        [] => return,
        [(path, _)] => {
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            (
                trf("Move “{name}” to the Trash?", &[("name", &name)]),
                trf(
                    "{size} at {path}. You can put it back from the Trash in Finder.",
                    &[("size", &size), ("path", &page::tilde(path))],
                ),
            )
        }
        many => (
            trn(
                many.len() as u64,
                "Move {n} item to the Trash?",
                "Move {n} items to the Trash?",
            ),
            trf(
                "{size} in all. You can put them back from the Trash in Finder.",
                &[("size", &size)],
            ),
        ),
    };
    if !page::confirm(&title, &detail, &tr("Move to Trash")) {
        return;
    }
    let paths: Vec<PathBuf> = items.into_iter().map(|(p, _)| p).collect();
    let Some((ticket, map)) = with(|st| Some((st.ticket, st.map.clone()?))).flatten() else {
        return;
    };
    page::spawn(
        Priority::User,
        move || {
            let _moving = crate::trash_guard::moving();
            map.move_to_trash(&paths)
        },
        move |r| post(handle, Msg::Trashed(ticket, r.unwrap_or_default())),
    );
}

fn entry_row(key: usize, e: &Entry) -> (Row, Item) {
    let mut r = Row::new(key, &e.name);
    r.value = format::bytes(e.size);
    r.bar = Some(e.fraction_of_parent);
    let item = match (e.kind, &e.path, e.node) {
        (EntryKind::Folder, Some(p), Some(n)) => {
            r.icon = Some(Icon::Symbol("folder", Tint::Secondary));
            r.disclosure = Some(false);
            r.subtitle = match &e.state {
                NodeState::Skipped(reason) => {
                    r.dim = true;
                    engine_text::space_skip(reason)
                }
                NodeState::Pending => tr("Not read yet"),
                NodeState::Scanned => trf(
                    "{files}, {folders}",
                    &[
                        ("files", &trn(e.files, "{n} file", "{n} files")),
                        ("folders", &trn(e.folders, "{n} folder", "{n} folders")),
                    ],
                ),
            };
            Item::Folder(n, p.clone(), e.size)
        }
        (EntryKind::File, Some(p), _) => {
            r.icon = Some(Icon::File(p.clone()));
            r.disclosure_space = true;
            r.subtitle = tr("File");
            Item::File(p.clone(), e.size)
        }
        _ => {
            r.icon = Some(Icon::Symbol("doc.on.doc", Tint::Tertiary));
            r.disclosure_space = true;
            r.subtitle = trn(e.files, "{n} smaller file", "{n} smaller files");
            r.dim = true;
            Item::Other
        }
    };
    (r, item)
}

fn file_row(key: usize, f: &FileEntry, parent_size: u64) -> (Row, Item) {
    let mut r = Row::new(key, &f.name);
    r.icon = Some(Icon::File(f.path.clone()));
    r.subtitle = f.path.parent().map(page::tilde).unwrap_or_default();
    r.value = format::bytes(f.size);
    r.bar = Some(if parent_size > 0 {
        f.size as f64 / parent_size as f64
    } else {
        0.0
    });
    (r, Item::File(f.path.clone(), f.size))
}

/// The most tiles worth drawing at one level; the rest are one grey one.
const TILES: usize = 60;

/// The map's tiles for a folder, with an item for each key.
fn tiles(map: &SpaceMap, node: NodeId, nested: bool, items: &mut Vec<Item>) -> Vec<Tile> {
    let entries = map.children(node);
    let mut out = Vec::new();
    let mut rest = 0;
    for (i, e) in entries.iter().enumerate() {
        let Some(path) = e.path.as_ref().filter(|_| i < TILES) else {
            rest += e.size;
            continue;
        };
        let key = items.len();
        items.push(match e.node {
            Some(node) => Item::Folder(node, path.clone(), e.size),
            None => Item::File(path.clone(), e.size),
        });
        // An app is one thing to the user.
        let app = path.extension().is_some_and(|x| x == "app");
        let inside = match e.node {
            Some(node) if !nested && !app => tiles(map, node, true, items),
            _ => Vec::new(),
        };
        out.push(Tile {
            key: Some(key),
            name: e.name.clone(),
            value: format::bytes(e.size),
            size: e.size,
            inside,
        });
    }
    if rest > 0 {
        out.push(Tile {
            name: tr("Smaller items"),
            value: format::bytes(rest),
            size: rest,
            ..Tile::default()
        });
        out.sort_by_key(|t| std::cmp::Reverse(t.size));
    }
    out
}

fn refresh() {
    let mtm = crate::util::mtm();
    with(|st| {
        let (Some(map), Some(current)) = (st.map.clone(), st.current) else {
            return;
        };
        st.items = match st.view {
            View::Map => {
                let mut items = Vec::new();
                st.treemap
                    .set_tiles(tiles(&map, current, false, &mut items));
                items
            }
            View::Folders | View::Largest => {
                let (rows, items): (Vec<Row>, Vec<Item>) = if st.view == View::Largest {
                    let size = map.folder(current).map(|f| f.size).unwrap_or(0);
                    let files = map.largest_files(current, 200);
                    let files = files.iter().enumerate();
                    files.map(|(i, f)| file_row(i, f, size)).unzip()
                } else {
                    let entries = map.children(current);
                    let entries = entries.iter().enumerate();
                    entries.map(|(i, e)| entry_row(i, e)).unzip()
                };
                st.list.set_rows(rows);
                items
            }
        };
        let still = |(k, item): (usize, &Item)| {
            let (path, _) = item.file()?;
            st.selected.iter().any(|(p, _)| p == path).then_some(k)
        };
        let keys: Vec<usize> = st.items.iter().enumerate().filter_map(still).collect();
        match st.view {
            View::Map => st.treemap.select(keys),
            _ => st.list.select_keys(&keys),
        }
        st.list.set_hidden(st.view == View::Map);
        st.treemap.setHidden(st.view != View::Map);
        // Breadcrumb: root › … › current.
        for v in st.crumbs.subviews().iter() {
            v.removeFromSuperview();
        }
        st.crumb_targets = Targets::default();
        // Root first, down to (and including) the current folder.
        let chain = map.ancestors(current);
        let mut x = 0.0;
        let last = chain.len().saturating_sub(1);
        for (i, n) in chain.iter().enumerate() {
            let name = map
                .folder(*n)
                .map(|f| {
                    if f.parent.is_none() {
                        page::tilde(&f.path)
                    } else {
                        f.name
                    }
                })
                .unwrap_or_default();
            if i > 0 {
                let sep = widgets::text(mtm, "›", 12.0, Weight::Regular, Tint::Tertiary);
                sep.setFrame(rect(x, 7.0, 10.0, 16.0));
                st.crumbs.addSubview(&sep);
                x += 12.0;
            }
            let id = n.0;
            let b = widgets::button(mtm, &name, &mut st.crumb_targets, move || {
                post(handle, Msg::Crumb(id))
            });
            b.setBordered(false);
            b.setFont(Some(&crate::ui::font(
                12.0,
                if i == last {
                    Weight::Semibold
                } else {
                    Weight::Regular
                },
            )));
            let bw = crate::ui::text_width(&b) + 4.0;
            b.setFrame(rect(x, 5.0, bw, 20.0));
            st.crumbs.addSubview(&b);
            x += bw + 2.0;
            if x > st.width - 2.0 * MARGIN - st.mode.frame().size.width - 40.0 {
                break;
            }
        }
        st.scan_button.setTitle(&crate::util::ns(&if st.scanning {
            tr("Stop")
        } else {
            tr("Scan Again")
        }));
        st.picker.setEnabled(!st.scanning);
    });
    selection_changed();
}
