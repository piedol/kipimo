//! Clutter: files that exist twice, photos that look alike, and large files nobody has opened
//! for long, in folders the user picks. Nothing starts ticked, and one file of each group can't
//! be ticked, so one always stays. For photos, the one selected is shown next to the one
//! Kipimo suggests keeping.

use std::cell::RefCell;
use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use kipimo_space::clutter::{self, Clutter, Found, Group, Progress, Reason, Removal};
use kipimo_space::{TrashOutcome, TrashResult};
use objc2::rc::Retained;
use objc2::{AnyThread, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSButton, NSImage, NSImageScaling, NSImageView, NSModalResponseOK, NSOpenPanel, NSPopUpButton,
    NSSegmentedControl, NSTextField, NSView,
};
use objc2_foundation::NSRect;

use crate::format;
use crate::i18n::{tr, trf, trn};
use crate::i18n_text::fill;
use crate::list::{Badge, Check, Icon, List, ListEvent, Row};
use crate::page::{self, Footer, Header, MARGIN, Priority, post};
use crate::tools_window::ToolPage;
use crate::ui::{Weight, rect};
use crate::util::ns;
use crate::widgets::{self, Banner, Targets, Tint};

pub struct Page;

impl ToolPage for Page {
    fn view(&mut self, mtm: MainThreadMarker, frame: NSRect) -> Retained<NSView> {
        build(mtm, frame)
    }

    fn closed(&mut self) {
        if let Some(st) = STATE.with(|s| s.borrow_mut().take()) {
            st.cancel.store(true, Ordering::Relaxed);
        }
    }
}

enum Msg {
    Scan,
    Place(usize),
    Progress(u64, Progress),
    Scanned(u64, Result<Clutter, String>),
    View(usize),
    List(ListEvent),
    TickCopies,
    Trash,
    Trashed(u64, Vec<TrashResult>),
}

#[derive(Clone, Copy, PartialEq)]
enum View {
    Copies,
    Photos,
    Large,
}

const VIEWS: [View; 3] = [View::Copies, View::Photos, View::Large];

/// The user's own folders, in the home.
const FOLDERS: [&str; 6] = [
    "Desktop",
    "Documents",
    "Downloads",
    "Movies",
    "Music",
    "Pictures",
];

/// What the picker offers. After these comes what was chosen last, if anything was.
const OWN_FOLDERS: usize = 0;
const HOME: usize = 1;
const CHOOSE: usize = 2;

/// Beyond this many files nobody scrolls; what is removed makes room for more.
const MAX_FILES: usize = 5_000;

struct State {
    ticket: u64,
    cancel: Arc<AtomicBool>,
    header: Header,
    footer: Footer,
    picker: Retained<NSPopUpButton>,
    scan_button: Retained<NSButton>,
    tick_button: Retained<NSButton>,
    trash_button: Retained<NSButton>,
    views: Retained<NSSegmentedControl>,
    hint: Retained<NSTextField>,
    banner: Banner,
    list: List,
    preview: Preview,
    _targets: Targets,
    body: NSRect,
    roots: Vec<PathBuf>,
    place: usize,
    chosen: Vec<PathBuf>,
    /// The user knows that macOS will ask about folders.
    accepted_prompts: bool,
    scanning: bool,
    moving: bool,
    found: Option<Clutter>,
    view: View,
    /// Per view, in the order of [`VIEWS`].
    ticked: [HashSet<PathBuf>; 3],
    /// What each row shows: the group and the file in it.
    rows: Vec<Option<(usize, usize)>>,
    /// What the last move did, until something is ticked.
    note: String,
}

/// The selected photo above the one to compare it with.
struct Preview {
    view: Retained<NSView>,
    images: [Retained<NSImageView>; 2],
    names: [Retained<NSTextField>; 2],
    /// What is shown: loading a photo again for every tick would be slow.
    paths: [Option<PathBuf>; 2],
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

const BAR_H: f64 = 30.0;
const PREVIEW_W: f64 = 260.0;

fn build(mtm: MainThreadMarker, frame: NSRect) -> Retained<NSView> {
    let (w, h) = (frame.size.width, frame.size.height);
    let root = page::root(mtm, frame);
    let mut targets = Targets::default();
    let mut header = Header::new(
        mtm,
        &root,
        w,
        &tr("Clutter"),
        &tr("Duplicates, photos that look alike, and large files you haven't opened for long."),
    );
    let scan_titles = [tr("Scan"), tr("Scan Again"), tr("Scan Anyway"), tr("Stop")];
    let scan_button = header.button_for_titles(mtm, &root, &scan_titles, &mut targets, || {
        post(handle, Msg::Scan)
    });
    let places = [
        tr("Your folders"),
        tr("Home folder"),
        tr("Choose a Folder…"),
    ];
    let picker = widgets::popup(mtm, &places, 0, &mut targets, |i| {
        post(handle, Msg::Place(i))
    });
    picker.setFrame(rect(header.left_edge() - 220.0, 12.0, 220.0, 25.0));
    widgets::pin_right(&picker);
    root.addSubview(&picker);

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
        vec![(&fda, Box::new(page::open_full_disk_access))],
    );
    widgets::stretch_width(&banner.view);
    banner.view.setHidden(true);
    root.addSubview(&banner.view);

    let views = widgets::segments(
        mtm,
        &[tr("Duplicates"), tr("Similar photos"), tr("Large and old")],
        &mut targets,
        |i| post(handle, Msg::View(i)),
    );
    let views_w = views.frame().size.width;
    views.setFrame(rect(
        w - MARGIN - views_w,
        page::HEADER_H + 3.0,
        views_w,
        24.0,
    ));
    widgets::pin_right(&views);
    root.addSubview(&views);
    let hint = widgets::text(mtm, "", 12.0, Weight::Regular, Tint::Secondary);
    hint.setFrame(rect(
        MARGIN,
        page::HEADER_H + 7.0,
        w - 2.0 * MARGIN - views_w - 16.0,
        16.0,
    ));
    widgets::stretch_width(&hint);
    root.addSubview(&hint);

    let body = page::body(w, h, BAR_H + 4.0);
    let list = List::new(mtm, body, 38.0, |e| post(handle, Msg::List(e)));
    list.set_empty_text(&tr("Pick a place and click Scan."));
    list.set_commands(|_| vec![(tr("Show in Finder"), 0)]);
    list.add_to(&root);
    let preview = Preview::new(mtm, body);
    root.addSubview(&preview.view);
    let mut footer = Footer::new(mtm, &root, w, h);
    let trash_button = footer.button(mtm, &root, &tr("Move to Trash…"), &mut targets, || {
        post(handle, Msg::Trash)
    });
    let tick_button = footer.button(mtm, &root, &tr("Tick All but One"), &mut targets, || {
        post(handle, Msg::TickCopies)
    });
    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            ticket: super::next_generation(),
            cancel: Arc::new(AtomicBool::new(false)),
            header,
            footer,
            picker,
            scan_button,
            tick_button,
            trash_button,
            views,
            hint,
            banner,
            list,
            preview,
            _targets: targets,
            body,
            roots: own_folders(),
            place: OWN_FOLDERS,
            chosen: Vec::new(),
            accepted_prompts: false,
            scanning: false,
            moving: false,
            found: None,
            view: View::Copies,
            ticked: Default::default(),
            rows: Vec::new(),
            note: String::new(),
        })
    });
    refresh();
    root
}

impl Preview {
    fn new(mtm: MainThreadMarker, body: NSRect) -> Preview {
        let (w, h) = (PREVIEW_W, body.size.height);
        let view = crate::ui::flipped(mtm, rect(body.size.width - MARGIN - w, body.origin.y, w, h));
        // A fixed width at the right edge, as tall as the list.
        view.setAutoresizingMask(
            objc2_app_kit::NSAutoresizingMaskOptions::ViewMinXMargin
                | objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable,
        );
        let half = h / 2.0;
        let image = |y| {
            let i =
                NSImageView::initWithFrame(NSImageView::alloc(mtm), rect(0.0, y, w, half - 26.0));
            i.setImageScaling(NSImageScaling::ScaleProportionallyUpOrDown);
            view.addSubview(&i);
            i
        };
        let name = |y| {
            let t = widgets::text(mtm, "", 11.0, Weight::Regular, Tint::Secondary);
            t.setAlignment(objc2_app_kit::NSTextAlignment::Center);
            t.setFrame(rect(0.0, y, w, 15.0));
            view.addSubview(&t);
            t
        };
        let images = [image(0.0), image(half)];
        let names = [name(half - 22.0), name(h - 22.0)];
        Preview {
            view,
            images,
            names,
            paths: [None, None],
        }
    }

    fn show(&mut self, files: [Option<(&Found, String)>; 2]) {
        for (i, file) in files.into_iter().enumerate() {
            let path = file.as_ref().map(|(f, _)| f.path.clone());
            if self.paths[i] == path {
                continue;
            }
            self.paths[i] = path;
            let image = file.as_ref().and_then(|(f, _)| {
                NSImage::initWithContentsOfFile(NSImage::alloc(), &ns(&f.path.to_string_lossy()))
            });
            self.images[i].setImage(image.as_deref());
            widgets::set_text(&self.names[i], &file.map(|(_, s)| s).unwrap_or_default());
        }
    }
}

/// `clutter/scan=<folder>`, `clutter/view=<n>`, `clutter/tick=<row>+<row>`, `clutter/<row>`.
#[cfg(dev)]
pub fn demo(arg: &str) {
    if let Some(folder) = arg.strip_prefix("scan=") {
        with(|st| st.roots = vec![PathBuf::from(folder)]);
        post(handle, Msg::Scan);
    } else if let Some(i) = arg.strip_prefix("view=").and_then(|i| i.parse().ok()) {
        with(|st| st.views.setSelectedSegment(i as isize));
        post(handle, Msg::View(i));
    } else if let Some(rows) = arg.strip_prefix("tick=") {
        for k in rows.split('+').filter_map(|k| k.parse().ok()) {
            post(handle, Msg::List(ListEvent::Toggle(k)));
        }
    } else if let Ok(k) = arg.parse() {
        with(|st| st.list.select_key(k));
    }
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.borrow_mut().as_mut().map(f))
}

fn roots(place: usize, chosen: &[PathBuf]) -> Vec<PathBuf> {
    match place {
        OWN_FOLDERS => own_folders(),
        HOME => kipimo_core::home_dir().into_iter().collect(),
        _ => chosen.to_vec(),
    }
}

/// The user's own folders, where Smart Scan looks too.
pub fn own_folders() -> Vec<PathBuf> {
    let home = kipimo_core::home_dir().unwrap_or_default();
    FOLDERS.iter().map(|f| home.join(f)).collect()
}

/// Scan, unless that was done.
pub fn scan_once() {
    if with(|st| st.found.is_none() && !st.scanning) == Some(true) {
        post(handle, Msg::Scan);
    }
}

/// Every copy but the first of each group.
pub fn spare_copies(found: &Clutter) -> Vec<Removal> {
    let groups = groups(found, View::Copies);
    removals(&groups, View::Copies, &all_but_one(&groups))
}

fn all_but_one(groups: &[&[Found]]) -> HashSet<PathBuf> {
    let spare = groups.iter().flat_map(|files| &files[1..]);
    spare.map(|f| f.path.clone()).collect()
}

fn handle(msg: Msg) {
    match msg {
        Msg::Scan => scan(),
        Msg::Place(CHOOSE) => choose(),
        Msg::Place(i) => {
            with(|st| {
                st.place = i;
                st.roots = roots(i, &st.chosen);
            });
        }
        Msg::Progress(ticket, p) => {
            let of = |text: String, done: usize, total: usize| {
                let count = |n| format::count(n as u64);
                fill(&text, &[("done", &count(done)), ("total", &count(total))])
            };
            let text = match p {
                Progress::Listing(n) => {
                    trn(n, "Looking through {n} file…", "Looking through {n} files…")
                }
                Progress::Comparing(done, total) => {
                    of(tr("Comparing files: {done} of {total}…"), done, total)
                }
                Progress::Photos(done, total) => {
                    of(tr("Looking at photos: {done} of {total}…"), done, total)
                }
            };
            with(|st| {
                if st.ticket == ticket && st.scanning {
                    st.header.busy(true, &text);
                }
            });
        }
        Msg::Scanned(ticket, r) => {
            with(|st| {
                if st.ticket != ticket {
                    return;
                }
                st.scanning = false;
                match r {
                    Ok(found) => {
                        st.header.busy(false, &summary(&found));
                        st.found = Some(found);
                    }
                    Err(e) => st.header.busy(false, &e),
                }
            });
            refresh();
        }
        Msg::View(i) => {
            with(|st| {
                st.view = VIEWS[i.min(2)];
                st.note.clear();
            });
            refresh();
        }
        Msg::List(ListEvent::Toggle(k)) => {
            with(|st| {
                let file = file(st, k).map(|f| f.path.clone());
                if let Some(path) = file.filter(|_| !st.moving) {
                    let ticked = &mut st.ticked[st.view as usize];
                    if !ticked.remove(&path) {
                        ticked.insert(path);
                    }
                    st.note.clear();
                }
            });
            refresh();
        }
        Msg::List(ListEvent::Select(_)) => show_photos(),
        Msg::List(ListEvent::DoubleClick(k) | ListEvent::Menu(k, _)) => {
            let path = with(|st| Some(file(st, k)?.path.clone())).flatten();
            page::reveal(path.as_slice());
        }
        Msg::List(ListEvent::Disclose(_)) => {}
        Msg::TickCopies => {
            with(|st| {
                st.note.clear();
                if let Some(found) = &st.found {
                    st.ticked[View::Copies as usize] =
                        all_but_one(&shown(&groups(found, View::Copies), MAX_FILES));
                }
            });
            refresh();
        }
        Msg::Trash => trash(),
        Msg::Trashed(ticket, results) => {
            with(|st| {
                if st.ticket != ticket {
                    return;
                }
                st.moving = false;
                st.header.busy(false, "");
                st.note = super::space::results_note(&results);
                let moved = results
                    .iter()
                    .filter(|r| matches!(r.outcome, TrashOutcome::Moved { .. }));
                let gone: HashSet<PathBuf> = moved.map(|r| r.path.clone()).collect();
                if let Some(found) = &mut st.found {
                    forget(found, &gone);
                }
                for ticked in &mut st.ticked {
                    ticked.retain(|p| !gone.contains(p));
                }
            });
            refresh();
        }
    }
}

fn summary(c: &Clutter) -> String {
    let mut parts = vec![trn(c.files, "{n} file checked", "{n} files checked")];
    if c.projects > 0 {
        parts.push(trn(
            c.projects,
            "{n} software project left out",
            "{n} software projects left out",
        ));
    }
    if c.unreadable > 0 {
        parts.push(trn(
            c.unreadable,
            "{n} folder needs Full Disk Access",
            "{n} folders need Full Disk Access",
        ));
    }
    parts.join(" · ")
}

/// Drops files that are gone, and groups they leave alone.
fn forget(found: &mut Clutter, gone: &HashSet<PathBuf>) {
    for groups in [&mut found.copies, &mut found.photos] {
        for g in groups.iter_mut() {
            g.files.retain(|f| !gone.contains(&f.path));
        }
        groups.retain(|g| g.files.len() > 1);
    }
    found.large.retain(|f| !gone.contains(&f.path));
}

fn choose() {
    let panel = NSOpenPanel::openPanel(crate::util::mtm());
    panel.setCanChooseDirectories(true);
    panel.setCanChooseFiles(false);
    panel.setAllowsMultipleSelection(true);
    panel.setPrompt(Some(&ns(&tr("Choose"))));
    let paths: Vec<PathBuf> = if panel.runModal() == NSModalResponseOK {
        let urls = panel.URLs();
        urls.iter().filter_map(|u| u.to_file_path()).collect()
    } else {
        Vec::new()
    };
    with(|st| {
        let Some(first) = paths.first() else {
            // As it was.
            st.picker.selectItemAtIndex(st.place as isize);
            return;
        };
        let title = match paths.len() {
            1 => page::tilde(first),
            n => trn(n as u64, "{n} folder", "{n} folders"),
        };
        // One extra entry stands for what was chosen last.
        if st.picker.numberOfItems() > CHOOSE as isize + 1 {
            st.picker.removeItemAtIndex(CHOOSE as isize + 1);
        }
        st.picker.addItemWithTitle(&ns(&title));
        st.place = CHOOSE + 1;
        st.picker.selectItemAtIndex(st.place as isize);
        st.roots = paths.clone();
        st.chosen = paths;
    });
}

fn scan() {
    let fda = page::full_disk_access();
    let Some((ticket, cancel, roots)) = with(|st| {
        if st.scanning || st.moving {
            st.cancel.store(true, Ordering::Relaxed);
            return None;
        }
        let home = kipimo_core::home_dir().unwrap_or_default();
        let asks = fda == Some(false) && st.roots.iter().any(|r| r.starts_with(&home));
        if asks && !st.accepted_prompts {
            st.accepted_prompts = true;
            st.banner.view.setHidden(false);
            return None;
        }
        st.banner.view.setHidden(true);
        st.cancel = Arc::new(AtomicBool::new(false));
        st.ticket = super::next_generation();
        st.scanning = true;
        st.found = None;
        st.ticked = Default::default();
        st.note.clear();
        st.header.busy(true, &tr("Scanning…"));
        Some((st.ticket, st.cancel.clone(), st.roots.clone()))
    })
    .flatten() else {
        refresh();
        return;
    };
    refresh();
    page::spawn(
        Priority::User,
        move || {
            clutter::find(&roots, &Default::default(), &cancel, &mut |p| {
                post(handle, Msg::Progress(ticket, p))
            })
        },
        move |r| post(handle, Msg::Scanned(ticket, r)),
    );
}

/// The groups of a view; in the last one, every file is on its own.
fn groups(found: &Clutter, view: View) -> Vec<&[Found]> {
    fn files(groups: &[Group]) -> Vec<&[Found]> {
        groups.iter().map(|g| &g.files[..]).collect()
    }
    match view {
        View::Copies => files(&found.copies),
        View::Photos => files(&found.photos),
        View::Large => found.large.iter().map(std::slice::from_ref).collect(),
    }
}

/// Those the list has room for. Only what has a row can be ticked and removed.
fn shown<'a>(groups: &[&'a [Found]], mut room: usize) -> Vec<&'a [Found]> {
    let mut out = Vec::new();
    for files in groups {
        let some = &files[..files.len().min(room)];
        // One of a group alone says nothing.
        if some.is_empty() || (some.len() == 1 && files.len() > 1) {
            break;
        }
        room -= some.len();
        out.push(some);
    }
    out
}

fn file(st: &State, key: usize) -> Option<&Found> {
    let (group, file) = (*st.rows.get(key)?)?;
    let found = st.found.as_ref()?;
    match st.view {
        View::Copies => found.copies.get(group)?.files.get(file),
        View::Photos => found.photos.get(group)?.files.get(file),
        View::Large => found.large.get(group),
    }
}

/// What is ticked in these groups, each with the reason it can go.
fn removals(groups: &[&[Found]], view: View, ticked: &HashSet<PathBuf>) -> Vec<Removal> {
    let mut out = Vec::new();
    for files in groups {
        let (going, staying): (Vec<_>, Vec<_>) =
            files.iter().partition(|f| ticked.contains(&f.path));
        let staying: Vec<PathBuf> = staying.into_iter().map(|f| f.path.clone()).collect();
        for file in going {
            out.push(Removal {
                file: file.clone(),
                reason: match view {
                    View::Copies => Reason::CopyOf(staying.clone()),
                    View::Photos => Reason::LooksLike(staying.clone()),
                    View::Large => Reason::Unwanted,
                },
            });
        }
    }
    out
}

fn trash() {
    let Some((removals, view)) = with(|st| {
        let found = st.found.as_ref().filter(|_| !st.moving && !st.scanning)?;
        let ticked = &st.ticked[st.view as usize];
        let groups = groups(found, st.view);
        Some((removals(&groups, st.view, ticked), st.view))
    })
    .flatten() else {
        return;
    };
    let size = format::bytes(removals.iter().map(|r| r.file.frees).sum());
    let detail = match view {
        View::Copies => trf(
            "They take {size}. Kipimo compares each one once more with the copy that stays. You can put them back from the Trash in Finder.",
            &[("size", &size)],
        ),
        _ => trf(
            "They take {size}. You can put any of them back from the Trash in Finder.",
            &[("size", &size)],
        ),
    };
    let title = trn(
        removals.len() as u64,
        "Move {n} item to the Trash?",
        "Move {n} items to the Trash?",
    );
    if removals.is_empty() || !page::confirm(&title, &detail, &tr("Move to Trash")) {
        return;
    }
    let Some((ticket, cancel)) = with(|st| {
        st.moving = true;
        st.cancel = Arc::new(AtomicBool::new(false));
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
            clutter::remove(&removals, &cancel)
        },
        move |r| post(handle, Msg::Trashed(ticket, r.unwrap_or_default())),
    );
}

fn show_photos() {
    with(|st| {
        if st.view != View::Photos {
            return;
        }
        let selected = st.list.selection().first().copied();
        let place = selected.and_then(|k| *st.rows.get(k)?);
        let files = place.and_then(|(g, f)| {
            let group = &st.found.as_ref()?.photos.get(g)?.files;
            Some((group.get(f)?, group.get(usize::from(f == 0))?))
        });
        let line = |f: &Found| {
            let name = f.path.file_name().unwrap_or_default().to_string_lossy();
            format!("{name} · {}", format::bytes(f.len))
        };
        match files {
            Some((a, b)) => st.preview.show([Some((a, line(a))), Some((b, line(b)))]),
            None => st.preview.show([None, None]),
        }
    });
}

fn group_title(view: View, files: &[Found]) -> String {
    let n = files.len() as u64;
    match view {
        View::Copies => fill(
            &trn(n, "{n} copy, {size} each", "{n} copies, {size} each"),
            &[("size", &format::bytes(files[0].len))],
        ),
        _ => trn(n, "{n} similar photo", "{n} similar photos"),
    }
}

fn row(key: usize, f: &Found) -> Row {
    let name = f.path.file_name().unwrap_or_default().to_string_lossy();
    let mut r = Row::new(key, name);
    r.icon = Some(Icon::File(f.path.clone()));
    r.subtitle = f.path.parent().map(page::tilde).unwrap_or_default();
    r.value = format::bytes(f.len);
    r
}

fn rows(st: &State) -> (Vec<Row>, Vec<Option<(usize, usize)>>) {
    let (mut rows, mut places) = (Vec::new(), Vec::new());
    let Some(found) = &st.found else {
        return (rows, places);
    };
    let ticked = &st.ticked[st.view as usize];
    let all = groups(found, st.view);
    let count = |groups: &[&[Found]]| groups.iter().map(|g| g.len()).sum::<usize>();
    let shown = shown(&all, MAX_FILES);
    let missing = count(&all) - count(&shown);
    for (g, files) in shown.into_iter().enumerate() {
        let grouped = st.view != View::Large;
        if grouped {
            rows.push(Row::header(rows.len(), group_title(st.view, all[g])));
            places.push(None);
        }
        let left = files.iter().filter(|f| !ticked.contains(&f.path)).count();
        for (i, f) in files.iter().enumerate() {
            let on = ticked.contains(&f.path);
            let last = grouped && !on && left == 1;
            let mut r = row(rows.len(), f);
            r.check = Some(Check::from(on));
            r.check_enabled = !st.moving && !last;
            if last {
                r.badges.push(Badge::new(tr("Stays"), Tint::Green));
            } else if grouped && i == 0 && !on {
                r.badges
                    .push(Badge::new(tr("Best to keep"), Tint::Secondary));
            }
            if !grouped {
                let when = page::ago(f.touched);
                let last = match f.opened {
                    true => trf("Last used {when}", &[("when", &when)]),
                    false => trf("Added or changed {when}", &[("when", &when)]),
                };
                r.subtitle = format!("{last} · {}", r.subtitle);
            } else if f.frees == 0 {
                r.badges
                    .push(Badge::new(tr("Shares its space"), Tint::Secondary));
            }
            rows.push(r);
            places.push(Some((g, i)));
        }
    }
    if missing > 0 {
        let title = trn(
            missing as u64,
            "{n} more file, listed once there is room",
            "{n} more files, listed once there is room",
        );
        rows.push(Row::header(rows.len(), title));
        places.push(None);
    }
    (rows, places)
}

fn hint(view: View) -> String {
    match view {
        View::Copies => tr("The same files, byte for byte. One of each always stays."),
        View::Photos => tr("Alike, not identical: look before you tick. One of each always stays."),
        View::Large => tr("Over 100 MB, or over 10 MB and not used for a year."),
    }
}

fn refresh() {
    with(|st| {
        let shift = if st.banner.view.isHidden() { 0.0 } else { 60.0 };
        for (view, y) in [
            (&**st.views as &NSView, page::HEADER_H + 3.0),
            (&**st.hint as &NSView, page::HEADER_H + 7.0),
        ] {
            let mut f = view.frame();
            f.origin.y = y + shift;
            view.setFrame(f);
        }
        let top = st.body.origin.y + shift;
        widgets::set_top(&st.list.scroll, top);
        widgets::set_top(&st.preview.view, top);

        let selected = st.list.selection().first().copied();
        let selected = selected.and_then(|k| Some(file(st, k)?.path.clone()));
        let (rows, places) = rows(st);
        st.rows = places;
        let photos = st.view == View::Photos && !rows.is_empty();
        st.preview.view.setHidden(!photos);
        let whole = st.preview.view.frame().origin.x + PREVIEW_W + MARGIN;
        let mut f = st.list.scroll.frame();
        f.size.width = whole
            - if photos {
                PREVIEW_W + 2.0 * MARGIN
            } else {
                0.0
            };
        st.list.scroll.setFrame(f);

        st.list.set_empty_text(&match (&st.found, st.scanning) {
            (_, true) => String::new(),
            (None, false) => tr("Pick a place and click Scan."),
            (Some(_), false) => tr("Nothing here to clear up."),
        });
        st.list.set_rows(rows);
        let key = (0..st.rows.len()).find(|k| {
            let path = file(st, *k).map(|f| &f.path);
            path.is_some() && path == selected.as_ref()
        });
        st.list.select_keys(key.as_slice());

        widgets::set_text(&st.hint, &hint(st.view));
        st.scan_button.setTitle(&ns(
            &match (st.scanning || st.moving, st.banner.view.isHidden()) {
                (true, _) => tr("Stop"),
                (false, false) => tr("Scan Anyway"),
                (false, true) if st.found.is_some() => tr("Scan Again"),
                (false, true) => tr("Scan"),
            },
        ));
        st.picker.setEnabled(!st.scanning && !st.moving);
        let found = st.found.as_ref().filter(|_| !st.moving);
        st.tick_button.setHidden(st.view != View::Copies);
        st.tick_button
            .setEnabled(found.is_some_and(|f| !f.copies.is_empty()));
        let ticked = &st.ticked[st.view as usize];
        let listed = st.found.iter().flat_map(|f| groups(f, st.view)).flatten();
        let going: Vec<u64> = listed
            .filter(|f| ticked.contains(&f.path))
            .map(|f| f.frees)
            .collect();
        st.trash_button.setEnabled(!going.is_empty() && !st.moving);
        let text = if !going.is_empty() {
            format!(
                "{} · {}",
                trn(
                    going.len() as u64,
                    "{n} item selected",
                    "{n} items selected"
                ),
                format::bytes(going.iter().sum())
            )
        } else if !st.note.is_empty() || st.found.is_none() {
            st.note.clone()
        } else {
            tr("Nothing selected")
        };
        widgets::set_text(&st.footer.text, &text);
    });
    show_photos();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_entry_of_the_picker_has_its_folders() {
        let chosen = vec![PathBuf::from("/Volumes/Photos")];
        assert_eq!(roots(OWN_FOLDERS, &chosen), own_folders());
        assert_eq!(roots(HOME, &chosen).len(), 1);
        assert_ne!(roots(HOME, &chosen), chosen);
        // The one added for what was chosen last, picked again.
        assert_eq!(roots(CHOOSE + 1, &chosen), chosen);
    }

    #[test]
    fn only_listed_copies_are_ticked_and_one_of_each_stays() {
        let dir = std::env::temp_dir().join(format!("kipimo-clutter-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (name, byte, size) in [
            ("a", 1, 300_000),
            ("b", 1, 300_000),
            ("c", 1, 300_000),
            ("d", 2, 200_000),
            ("e", 2, 200_000),
        ] {
            std::fs::write(dir.join(name), vec![byte; size]).unwrap();
        }
        let go_on = AtomicBool::new(false);
        let folders = std::slice::from_ref(&dir);
        let found = clutter::find(folders, &Default::default(), &go_on, &mut |_| {});
        std::fs::remove_dir_all(&dir).unwrap();

        let listed = |room| {
            let groups = shown(&groups(&found, View::Copies), room);
            let sizes: Vec<usize> = groups.iter().map(|g| g.len()).collect();
            (sizes, all_but_one(&groups).len())
        };
        assert_eq!(listed(MAX_FILES), (vec![3, 2], 3));
        // No room for a second one to compare with.
        assert_eq!(listed(4), (vec![3], 2));
        assert_eq!(listed(2), (vec![2], 1));
        assert_eq!(listed(1), (vec![], 0));

        for removal in spare_copies(&found) {
            let Reason::CopyOf(stays) = removal.reason else {
                panic!()
            };
            assert_eq!(stays.len(), 1);
        }
    }
}
