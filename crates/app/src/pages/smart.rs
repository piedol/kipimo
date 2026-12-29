//! Smart Scan: the checks of the other tools at once, and one button for what is safe to do
//! about them. Each line leads to its tool, which has the details and everything that needs a
//! decision.

use std::cell::RefCell;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use kipimo_clean::JunkItem;
use kipimo_space::TrashOutcome;
use kipimo_space::clutter::{self, Clutter, ClutterOptions};
use kipimo_startup::ReplaceError;
use kipimo_updates::{AppUpdate, Status};
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSButton, NSView};
use objc2_foundation::NSRect;

use crate::i18n::{tr, trf, trn};
use crate::i18n_text::fill;
use crate::install::{self, IfOpen};
use crate::list::{Badge, Check, Icon, List, ListEvent, Row};
use crate::page::{self, Footer, Header, Priority, post};
use crate::tools_window::{self, Tab, ToolPage};
use crate::util::ns;
use crate::widgets::{self, Targets, Tint};
use crate::{busy, engine_text, format, insights};

pub struct Page;

impl ToolPage for Page {
    fn view(&mut self, mtm: MainThreadMarker, frame: NSRect) -> Retained<NSView> {
        build(mtm, frame)
    }

    fn shown(&mut self) {
        if with(|st| st.ticket == 0) == Some(true) {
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
    /// Scan, or stop what is going on.
    Scan,
    Found(u64, usize, Result<Arc<Found>, String>),
    List(ListEvent),
    Fix,
    Fixing(u64, String),
    Fixed(u64, usize, Outcome),
    Finished(u64, Option<PathBuf>),
}

/// The checks, in the order shown.
const JUNK: usize = 0;
const COPIES: usize = 1;
const UPDATES: usize = 2;
const STARTUP: usize = 3;
const CHECKS: usize = 4;

/// What a check found.
enum Found {
    /// What Clean up would tick.
    Junk(Vec<JunkItem>),
    Copies(Clutter),
    Updates {
        /// The apps with an update, as the Updates page lists them.
        waiting: Vec<AppUpdate>,
        /// Those Kipimo can install without closing anything, with their downloads.
        ready: Vec<(PathBuf, String)>,
    },
    /// Items worth a look, by name.
    Startup(Vec<String>),
    /// Looking would make macOS ask about each folder.
    NeedsAccess,
}

/// What came of fixing one line.
struct Outcome {
    text: String,
    /// Everything went as planned.
    good: bool,
}

#[derive(Default)]
struct Line {
    found: Option<Result<Arc<Found>, String>>,
    ticked: bool,
    outcome: Option<Outcome>,
}

struct State {
    /// 0 before the first scan.
    ticket: u64,
    cancel: Arc<AtomicBool>,
    header: Header,
    footer: Footer,
    list: List,
    scan_button: Retained<NSButton>,
    fix_button: Retained<NSButton>,
    _targets: Targets,
    lines: [Line; CHECKS],
    fixing: bool,
}

impl State {
    fn scanning(&self) -> bool {
        self.ticket != 0 && self.lines.iter().any(|l| l.found.is_none())
    }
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
        &tr("Smart Scan"),
        &tr("Checks everything at once. You decide what Kipimo does about it."),
    );
    let titles = [tr("Scan Again"), tr("Stop")];
    let scan_button = header.button_for_titles(mtm, &root, &titles, &mut targets, || {
        post(handle, Msg::Scan)
    });
    let list = List::new(mtm, page::body(w, h, 0.0), 52.0, |e| {
        post(handle, Msg::List(e))
    });
    list.set_commands(|key| {
        let tool = tab(key).title();
        vec![(trf("Open {tool}", &[("tool", &tool)]), 0)]
    });
    list.add_to(&root);
    let mut footer = Footer::new(mtm, &root, w, h);
    let fix_button = footer.button(mtm, &root, &tr("Fix Selected…"), &mut targets, || {
        post(handle, Msg::Fix)
    });
    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            ticket: 0,
            cancel: Arc::new(AtomicBool::new(false)),
            header,
            footer,
            list,
            scan_button,
            fix_button,
            _targets: targets,
            lines: Default::default(),
            fixing: false,
        })
    });
    refresh();
    root
}

/// `smart/tick=<row>+<row>`.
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

fn tab(line: usize) -> Tab {
    [Tab::Clean, Tab::Clutter, Tab::Updates, Tab::Startup][line.min(CHECKS - 1)]
}

fn handle(msg: Msg) {
    match msg {
        Msg::Scan => scan(),
        Msg::Found(ticket, line, found) => {
            with(|st| {
                if st.ticket != ticket {
                    return;
                }
                if let Ok(found) = &found {
                    report(found);
                }
                // Copies are the user's own files: finding them is no reason to remove them.
                st.lines[line].ticked = line != COPIES && found.as_ref().is_ok_and(|f| can_fix(f));
                st.lines[line].found = Some(found);
                if !st.scanning() {
                    st.header.busy(false, "");
                }
            });
            refresh();
        }
        Msg::List(ListEvent::Toggle(k)) => {
            with(|st| {
                if !st.fixing
                    && let Some(line) = st.lines.get_mut(k)
                    && let Some(Ok(found)) = &line.found
                    && can_fix(found)
                {
                    line.ticked = !line.ticked;
                }
            });
            refresh();
        }
        Msg::List(ListEvent::Disclose(k) | ListEvent::DoubleClick(k) | ListEvent::Menu(k, _)) => {
            tools_window::show(tab(k));
            if k == COPIES {
                super::clutter::scan_once();
            }
        }
        Msg::List(ListEvent::Select(_)) => {}
        Msg::Fix => fix(),
        Msg::Fixing(ticket, text) => {
            with(|st| {
                if st.ticket == ticket {
                    st.header.busy(true, &text);
                }
            });
        }
        Msg::Fixed(ticket, line, outcome) => {
            with(|st| {
                if st.ticket == ticket {
                    st.lines[line].ticked = false;
                    st.lines[line].outcome = Some(outcome);
                }
            });
            refresh();
        }
        Msg::Finished(ticket, blocked) => {
            with(|st| {
                if st.ticket == ticket {
                    st.fixing = false;
                    st.header.busy(false, "");
                }
            });
            refresh();
            if let Some(app) = blocked {
                install::offer_app_management(&app);
            }
        }
    }
}

fn scan() {
    let access = page::full_disk_access() != Some(false);
    let Some((ticket, cancel)) = with(|st| {
        st.cancel.store(true, Ordering::Relaxed);
        if st.fixing {
            return None;
        }
        if st.scanning() {
            // Stopped: what isn't known yet stays unknown.
            st.ticket = super::next_generation();
            for line in &mut st.lines {
                line.found.get_or_insert(Err(tr("Cancelled")));
            }
            st.header.busy(false, "");
            return None;
        }
        st.cancel = Arc::new(AtomicBool::new(false));
        st.ticket = super::next_generation();
        st.lines = Default::default();
        st.header.busy(true, &tr("Scanning…"));
        Some((st.ticket, st.cancel.clone()))
    })
    .flatten() else {
        return refresh();
    };
    refresh();
    let start = |line: usize, check: fn(bool, &AtomicBool) -> Result<Found, String>| {
        let cancel = cancel.clone();
        page::spawn(
            Priority::User,
            move || check(access, &cancel),
            move |r| {
                let r = r.and_then(|r| r).map(Arc::new);
                post(handle, Msg::Found(ticket, line, r));
            },
        );
    };
    start(JUNK, find_junk);
    start(COPIES, find_copies);
    start(UPDATES, find_updates);
    start(STARTUP, find_startup);
}

fn find_junk(access: bool, cancel: &AtomicBool) -> Result<Found, String> {
    let mut options = super::clean::scan_options(access);
    // The rest needs a decision, and takes the longest to find.
    options.categories.retain(|c| c.info().default_selected);
    let report = kipimo_clean::scan_junk(&super::env()?, &options, &mut |_| {}, cancel);
    let items = report.categories.into_iter().flat_map(|c| c.items);
    Ok(Found::Junk(items.filter(|i| i.default_selected).collect()))
}

fn find_copies(access: bool, cancel: &AtomicBool) -> Result<Found, String> {
    if !access {
        return Ok(Found::NeedsAccess);
    }
    let folders = super::clutter::own_folders();
    let options = ClutterOptions {
        // Only the copies: the rest needs a look, and takes the longest to find.
        min_photo: u64::MAX,
        large: u64::MAX,
        large_if_old: u64::MAX,
        ..Default::default()
    };
    let found = clutter::find(&folders, &options, cancel, &mut |_| {});
    Ok(Found::Copies(found))
}

fn find_updates(_: bool, cancel: &AtomicBool) -> Result<Found, String> {
    let options = super::updates::options(false);
    let report = kipimo_updates::scan(
        &super::updates::discover_options(),
        &options,
        |_| {},
        cancel,
    );
    let hidden = crate::settings::hidden_updates();
    let mut waiting = report.apps;
    waiting.retain(|u| u.status == Status::UpdateAvailable && !hidden.contains(&u.app.path));
    let ready = waiting.iter().filter_map(|u| {
        let url = kipimo_updates::installable(u)?;
        let path = &u.app.path;
        let free = kipimo_startup::replaceable(path).is_ok() && !busy::is_running(path);
        free.then(|| (path.clone(), url.to_string()))
    });
    Ok(Found::Updates {
        ready: ready.collect(),
        waiting,
    })
}

fn find_startup(_: bool, cancel: &AtomicBool) -> Result<Found, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let options = kipimo_startup::ScanOptions::default();
    let inventory = kipimo_startup::scan_isolated(&exe, &options, cancel, |_, _| {})?;
    // What the Startup items page counts as "needs a look".
    let ignored = crate::settings::get().ignored;
    let mut items = inventory.items;
    items.retain(|i| i.needs_attention() && !crate::ignore::item_ignored(i, &ignored));
    Ok(Found::Startup(items.into_iter().map(|i| i.name).collect()))
}

/// Tells the recommendation what is known now.
fn report(found: &Found) {
    match found {
        Found::Junk(items) => insights::junk_scanned(items.iter().map(|i| i.bytes).sum()),
        Found::Updates { waiting, .. } => insights::updates_checked(waiting),
        _ => {}
    }
}

fn can_fix(found: &Found) -> bool {
    match found {
        Found::Junk(items) => !items.is_empty(),
        Found::Copies(c) => !c.copies.is_empty(),
        Found::Updates { ready, .. } => !ready.is_empty(),
        Found::Startup(_) | Found::NeedsAccess => false,
    }
}

/// Space a line's fix frees, once the Trash is empty.
fn frees(found: &Found) -> u64 {
    match found {
        Found::Junk(items) => items.iter().map(|i| i.bytes).sum(),
        Found::Copies(c) => c.copies.iter().map(|g| g.frees()).sum(),
        _ => 0,
    }
}

/// How many files, apps or items a line is about.
fn count(found: &Found) -> u64 {
    let n = match found {
        Found::Junk(items) => items.len(),
        Found::Copies(c) => c.copies.iter().map(|g| g.files.len() - 1).sum(),
        Found::Updates { waiting, .. } => waiting.len(),
        Found::Startup(names) => names.len(),
        Found::NeedsAccess => 0,
    };
    n as u64
}

/// What the ticked lines found.
fn ticked(st: &State) -> impl Iterator<Item = &Found> {
    let ticked = st.lines.iter().filter(|l| l.ticked);
    ticked.filter_map(|l| l.found.as_ref()?.as_deref().ok())
}

fn names(paths: &[(PathBuf, String)]) -> String {
    let names: Vec<String> = paths.iter().map(|(p, _)| page::app_name(p)).collect();
    names.join(", ")
}

fn fix() {
    let detail = with(|st| {
        let lines = ticked(st).map(|found| match found {
            Found::Junk(_) => trf(
                "{size} of caches, logs and leftovers go to the Trash.",
                &[("size", &format::bytes(frees(found)))],
            ),
            Found::Copies(_) => fill(
                &trn(
                    count(found),
                    "{n} extra copy ({size}) goes to the Trash. One of each stays.",
                    "{n} extra copies ({size}) go to the Trash. One of each stays.",
                ),
                &[("size", &format::bytes(frees(found)))],
            ),
            Found::Updates { ready, .. } => fill(
                &trn(
                    ready.len() as u64,
                    "{n} app is updated, after a check of its signature: {names}.",
                    "{n} apps are updated, after a check of their signatures: {names}.",
                ),
                &[("names", &names(ready))],
            ),
            Found::Startup(_) | Found::NeedsAccess => String::new(),
        });
        lines.collect::<Vec<_>>().join("\n\n")
    })
    .unwrap_or_default();
    if detail.is_empty() || !page::confirm(&tr("Fix these now?"), &detail, &tr("Fix")) {
        return;
    }
    let Some((ticket, cancel, work)) = with(|st| {
        if st.fixing || st.scanning() {
            return None;
        }
        st.fixing = true;
        st.cancel = Arc::new(AtomicBool::new(false));
        st.header.busy(true, &tr("Working…"));
        let lines = st.lines.iter().enumerate().filter(|(_, l)| l.ticked);
        let work = lines.filter_map(|(i, l)| Some((i, l.found.clone()?.ok()?)));
        Some((st.ticket, st.cancel.clone(), work.collect::<Vec<_>>()))
    })
    .flatten() else {
        return;
    };
    refresh();
    page::spawn(
        Priority::User,
        move || {
            let _moving = crate::trash_guard::moving();
            let mut blocked = None;
            for (line, found) in work {
                if cancel.load(Ordering::Relaxed) {
                    break;
                }
                let outcome = match &*found {
                    Found::Junk(items) => clean(items, &cancel),
                    Found::Copies(c) => remove_copies(c, &cancel),
                    Found::Updates { waiting, ready } => {
                        update(waiting, ready, &cancel, &mut blocked, |text| {
                            post(handle, Msg::Fixing(ticket, text))
                        })
                    }
                    Found::Startup(_) | Found::NeedsAccess => continue,
                };
                post(handle, Msg::Fixed(ticket, line, outcome));
            }
            blocked
        },
        move |r| post(handle, Msg::Finished(ticket, r.ok().flatten())),
    );
}

fn moved_text(bytes: u64, left: usize) -> Outcome {
    let mut text = trf(
        "Moved {size} to the Trash",
        &[("size", &format::bytes(bytes))],
    );
    if left > 0 {
        let left = trn(left as u64, "{n} left in place", "{n} left in place");
        text = format!("{text} · {left}");
    }
    Outcome {
        text,
        good: left == 0,
    }
}

fn clean(items: &[JunkItem], cancel: &AtomicBool) -> Outcome {
    let env = match super::env() {
        Ok(env) => env,
        Err(text) => return Outcome { text, good: false },
    };
    let options = super::clean::scan_options(true);
    let report = kipimo_clean::clean(&env, items, &options, &mut |_| {}, cancel);
    let left = report.results.iter().filter(|r| !r.moved());
    let still_there = left.clone().map(|r| r.bytes).sum();
    crate::util::main_async(move || insights::junk_scanned(still_there));
    moved_text(report.moved_bytes, left.count())
}

fn remove_copies(found: &Clutter, cancel: &AtomicBool) -> Outcome {
    let removals = super::clutter::spare_copies(found);
    let results = clutter::remove(&removals, cancel);
    let went = |path: &PathBuf| {
        let moved = |o: &TrashOutcome| matches!(o, TrashOutcome::Moved { .. });
        results.iter().any(|r| r.path == *path && moved(&r.outcome))
    };
    let (gone, left): (Vec<_>, Vec<_>) = removals.iter().partition(|r| went(&r.file.path));
    moved_text(gone.iter().map(|r| r.file.frees).sum(), left.len())
}

/// Installs the updates one after another. `blocked` gets the app macOS wouldn't let Kipimo
/// change: without that permission, the rest would fail the same way.
fn update(
    waiting: &[AppUpdate],
    ready: &[(PathBuf, String)],
    cancel: &AtomicBool,
    blocked: &mut Option<PathBuf>,
    progress: impl Fn(String),
) -> Outcome {
    let mut updated = Vec::new();
    let mut problem = None;
    for (path, url) in ready {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        match install::install(path, url, IfOpen::Refuse, cancel, |text, _| progress(text)) {
            Ok(_) => updated.push(path),
            Err(e) => {
                let why = engine_text::replace_error(&e);
                problem.get_or_insert(format!("{}: {why}", page::app_name(path)));
                if let ReplaceError::Blocked(_) = e {
                    *blocked = Some(path.clone());
                    break;
                }
            }
        }
    }
    let mut rest = waiting.to_vec();
    rest.retain(|u| !updated.contains(&&u.app.path));
    crate::util::main_async(move || insights::updates_checked(&rest));
    let updated = updated.len() as u64;
    let mut text = trn(updated, "{n} app updated", "{n} apps updated");
    if let Some(problem) = &problem {
        text = format!("{text} · {problem}");
    }
    Outcome {
        text,
        good: updated == ready.len() as u64,
    }
}

fn subtitle(found: &Found) -> String {
    match found {
        Found::Junk(items) if items.is_empty() => tr("Nothing to clean."),
        Found::Junk(_) => tr("Caches, logs and leftovers that are safe to clean."),
        Found::Copies(c) if c.copies.is_empty() => tr("No duplicates in your folders."),
        Found::Copies(_) => trn(
            count(found),
            "{n} extra copy in your folders. One of each stays.",
            "{n} extra copies in your folders. One of each stays.",
        ),
        Found::Updates { waiting, .. } if waiting.is_empty() => tr("Your apps are up to date."),
        Found::Updates { waiting, ready } => {
            let ready = trn(
                ready.len() as u64,
                "{n} can be installed now",
                "{n} can be installed now",
            );
            let names: Vec<&str> = waiting.iter().map(|u| u.app.name.as_str()).collect();
            format!("{ready} · {}", names.join(", "))
        }
        Found::Startup(names) if names.is_empty() => tr("Nothing unusual starts by itself."),
        Found::Startup(names) => trf("Worth a look: {names}", &[("names", &names.join(", "))]),
        Found::NeedsAccess => tr("Needs Full Disk Access"),
    }
}

fn rows(st: &State) -> Vec<Row> {
    let row = |(i, line): (usize, &Line)| {
        let mut r = Row::new(i, tab(i).title());
        r.icon = Some(Icon::Symbol(tab(i).symbol(), Tint::Blue));
        r.disclosure = Some(false);
        r.check = Some(Check::from(line.ticked));
        r.check_enabled = false;
        match &line.found {
            None => r.subtitle = tr("Checking…"),
            Some(Err(e)) => {
                r.subtitle = e.clone();
                r.dim = true;
            }
            Some(Ok(found)) => {
                r.check_enabled = can_fix(found) && !st.fixing && line.outcome.is_none();
                r.subtitle = subtitle(found);
                r.value = match (frees(found), count(found)) {
                    (0, 0) => String::new(),
                    (0, n) => format::count(n),
                    (bytes, _) => format::bytes(bytes),
                };
            }
        }
        if let Some(outcome) = &line.outcome {
            r.subtitle = outcome.text.clone();
            r.value.clear();
            r.badges.push(match outcome.good {
                true => Badge::new(tr("Done"), Tint::Green),
                false => Badge::new(tr("Not everything"), Tint::Orange),
            });
        }
        r
    };
    st.lines.iter().enumerate().map(row).collect()
}

fn refresh() {
    with(|st| {
        st.list.set_rows(rows(st));
        let working = st.scanning() || st.fixing;
        let title = if working {
            tr("Stop")
        } else {
            tr("Scan Again")
        };
        st.scan_button.setTitle(&ns(&title));
        st.fix_button
            .setEnabled(!working && ticked(st).next().is_some());
        let bytes: u64 = ticked(st).map(frees).sum();
        let text = if bytes > 0 {
            trf("{size} selected", &[("size", &format::bytes(bytes))])
        } else {
            String::new()
        };
        widgets::set_text(&st.footer.text, &text);
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_a_line_offers_and_counts() {
        let none = Found::Copies(Clutter::default());
        assert!(!can_fix(&none) && count(&none) == 0 && frees(&none) == 0);
        let dir = std::env::temp_dir().join(format!("kipimo-smart-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for name in ["a.bin", "b.bin", "c.bin"] {
            std::fs::write(dir.join(name), vec![7; 200_000]).unwrap();
        }
        let go_on = AtomicBool::new(false);
        let found = clutter::find(
            std::slice::from_ref(&dir),
            &Default::default(),
            &go_on,
            &mut |_| {},
        );
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(super::super::clutter::spare_copies(&found).len(), 2);
        let copies = Found::Copies(found);
        assert!(can_fix(&copies) && count(&copies) == 2 && frees(&copies) >= 400_000);

        // Neither is Kipimo's to fix, whatever it found.
        assert!(!can_fix(&Found::NeedsAccess));
        let startup = Found::Startup(vec!["Helper".into()]);
        assert!(!can_fix(&startup) && count(&startup) == 1);
    }
}
