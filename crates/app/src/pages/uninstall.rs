//! Uninstall (tool B): every app with its size and when it was last used.
//! Selecting one finds its leftovers and shows the review: the app and its
//! files with sizes, items over 1 GB unticked. Running apps must be quit first;
//! apps installed by a `.pkg` belong to the system, so the user drags them to
//! the Trash in Finder (which asks for a password) and Kipimo cleans up after.

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use kipimo_clean::{
    AppIndex, AppTarget, AppsEvent, InstalledApp, ItemOutcome, ItemResult, Leftover,
    LeftoverReport, Protection, SkipReason, UninstallReport, UninstallStatus,
};
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::NSView;
use objc2_foundation::NSRect;

use crate::format;
use crate::i18n::{tr, trf, trn};
use crate::i18n_text::fill;
use crate::list::{Badge, Icon, List, ListEvent, Row};
use crate::page::{self, Header, Priority, post};
use crate::review::{Ask, Batch, Helper, Review, ReviewApp};
use crate::tools_window::ToolPage;
use crate::ui::rect;
use crate::widgets::{self, Targets, Tint};

pub struct Page;

impl ToolPage for Page {
    fn view(&mut self, mtm: MainThreadMarker, frame: NSRect) -> Retained<NSView> {
        build(mtm, frame)
    }

    fn shown(&mut self) {
        let start = STATE.with(|s| s.borrow().as_ref().is_some_and(|s| !s.started));
        if start {
            post(handle, Msg::Load);
        }
    }

    fn closed(&mut self) {
        if let Some(st) = STATE.with(|s| s.borrow_mut().take()) {
            st.cancel.store(true, Ordering::Relaxed);
            st.find_cancel.store(true, Ordering::Relaxed);
        }
    }
}

enum Msg {
    Load,
    Apps(u64, AppsEvent),
    Listed(u64, Result<(Vec<InstalledApp>, Arc<AppIndex>), String>),
    List(ListEvent),
    Sort(usize),
    Found(u64, PathBuf, Result<LeftoverReport, String>),
    /// The selection when several apps are in it, and the leftovers of each it can remove.
    FoundAll(u64, Vec<PathBuf>, Result<Vec<Found>, String>),
    Ask(Ask),
    Stopped(PathBuf),
    Uninstalled(u64, Result<UninstallReport, String>),
    UninstalledAll(u64, Result<Vec<UninstallReport>, String>),
    /// The app's name, and how its files' move went.
    Reset(u64, String, Result<Vec<ItemResult>, String>),
}

type Found = (PathBuf, Vec<Leftover>);

struct State {
    ticket: u64,
    started: bool,
    cancel: Arc<AtomicBool>,
    find_cancel: Arc<AtomicBool>,
    header: Header,
    list: List,
    review: Review,
    _targets: Targets,
    apps: Vec<InstalledApp>,
    admin: HashSet<PathBuf>,
    sizes: HashMap<PathBuf, u64>,
    index: Option<Arc<AppIndex>>,
    sort: usize,
    selected: Vec<PathBuf>,
    working: bool,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

const LEFT_W: f64 = 320.0;

fn build(mtm: MainThreadMarker, frame: NSRect) -> Retained<NSView> {
    let (w, h) = (frame.size.width, frame.size.height);
    let root = page::root(mtm, frame);
    let mut targets = Targets::default();
    let header = Header::new(
        mtm,
        &root,
        w,
        &tr("Uninstall"),
        &tr("Remove an app and the files it left in your Library."),
    );
    let sorts = [tr("Name"), tr("Size"), tr("Last used")];
    let sort = widgets::popup(mtm, &sorts, 0, &mut targets, |i| post(handle, Msg::Sort(i)));
    // At least 130 pt, wider when a translated choice needs it.
    sort.sizeToFit();
    let sort_w = sort.frame().size.width.max(130.0);
    sort.setFrame(rect(w - page::MARGIN - sort_w, 12.0, sort_w, 25.0));
    widgets::pin_right(&sort);
    root.addSubview(&sort);
    let top = page::HEADER_H;
    let list = List::new(mtm, rect(0.0, top, LEFT_W, h - top), 44.0, |e| {
        post(handle, Msg::List(e))
    });
    list.scroll
        .setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable);
    list.allow_multiple();
    list.set_commands(|_| vec![(tr("Show in Finder"), 0)]);
    list.set_empty_text(&tr("Finding apps…"));
    list.add_to(&root);
    let sep = crate::ui::fill(
        mtm,
        rect(LEFT_W, top, 1.0, h - top),
        &objc2_app_kit::NSColor::separatorColor(),
        0.0,
    );
    sep.setAutoresizingMask(objc2_app_kit::NSAutoresizingMaskOptions::ViewHeightSizable);
    root.addSubview(&sep);
    let review = Review::new(
        mtm,
        rect(LEFT_W + 1.0, top, w - LEFT_W - 1.0, h - top),
        |ask| post(handle, Msg::Ask(ask)),
    );
    root.addSubview(&review.view);
    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            ticket: super::next_generation(),
            started: false,
            cancel: Arc::new(AtomicBool::new(false)),
            find_cancel: Arc::new(AtomicBool::new(false)),
            header,
            list,
            review,
            _targets: targets,
            apps: Vec::new(),
            admin: HashSet::new(),
            sizes: HashMap::new(),
            index: None,
            sort: 0,
            selected: Vec::new(),
            working: false,
        })
    });
    root
}

/// `kipimo://demo/uninstall/<app name>`: select an app, as a click would (screenshots, checks);
/// `<name>+<name>` several.
#[cfg(dev)]
pub fn demo(names: &str) {
    with(|st| {
        let wanted = |a: &InstalledApp| names.split('+').any(|n| a.name.eq_ignore_ascii_case(n));
        let apps = st.apps.iter().enumerate().filter(|(_, a)| wanted(a));
        let keys: Vec<usize> = apps.map(|(i, _)| i).collect();
        st.list.select_keys(&keys);
    });
}

fn with<R>(f: impl FnOnce(&mut State) -> R) -> Option<R> {
    STATE.with(|s| s.borrow_mut().as_mut().map(f))
}

fn handle(msg: Msg) {
    match msg {
        Msg::Load => load(),
        Msg::Apps(ticket, e) => {
            let changed = with(|st| {
                if st.ticket != ticket {
                    return false;
                }
                match e {
                    AppsEvent::Found { app } => {
                        if ReviewApp::admin_owned(&app.path) {
                            st.admin.insert(app.path.clone());
                        }
                        st.apps.push(app);
                        true
                    }
                    AppsEvent::Sized { path, bytes } => {
                        st.sizes.insert(path, bytes);
                        true
                    }
                    AppsEvent::Progress { bytes, .. } => {
                        st.header.busy(
                            true,
                            &trf("Measuring apps… {size}", &[("size", &format::bytes(bytes))]),
                        );
                        false
                    }
                }
            })
            .unwrap_or(false);
            if changed {
                refresh_list();
            }
        }
        Msg::Listed(ticket, r) => {
            with(|st| {
                if st.ticket != ticket {
                    return;
                }
                match r {
                    Ok((apps, index)) => {
                        let total: u64 = apps.iter().filter_map(|a| a.size_bytes).sum();
                        for a in &apps {
                            if let Some(b) = a.size_bytes {
                                st.sizes.insert(a.path.clone(), b);
                            }
                        }
                        st.apps = apps;
                        st.index = Some(index);
                        st.header.busy(
                            false,
                            &format!(
                                "{} · {}",
                                trn(st.apps.len() as u64, "{n} app", "{n} apps"),
                                format::bytes(total)
                            ),
                        );
                    }
                    Err(e) => st.header.busy(false, &e),
                }
            });
            refresh_list();
            // An app picked before the index was ready.
            review(with(|st| st.selected.clone()).unwrap_or_default());
        }
        Msg::List(ListEvent::Select(_)) => {
            // Reloading the list while apps stream in re-selects the same rows; ignore that.
            let paths = with(|st| {
                let keys = st.list.selection().into_iter();
                let mut paths: Vec<PathBuf> = keys
                    .filter_map(|k| Some(st.apps.get(k)?.path.clone()))
                    .collect();
                paths.sort();
                (paths != st.selected).then_some(paths)
            });
            match paths.flatten() {
                Some(none) if none.is_empty() => {
                    with(|st| {
                        if !st.working {
                            st.find_cancel.store(true, Ordering::Relaxed);
                            st.selected.clear();
                            st.review.clear("");
                        }
                    });
                }
                Some(paths) => review(paths),
                None => {}
            }
        }
        Msg::List(ListEvent::Menu(k, _)) => {
            let path = with(|st| Some(st.apps.get(k)?.path.clone())).flatten();
            page::reveal(path.as_slice());
        }
        Msg::List(_) => {}
        Msg::Sort(i) => {
            with(|st| st.sort = i);
            refresh_list();
        }
        Msg::Found(ticket, path, r) => {
            with(|st| {
                if st.ticket != ticket || st.selected != [path.clone()] {
                    return;
                }
                let app = review_app(st, &path);
                match r {
                    Ok(report) => st.review.show(app, report),
                    Err(e) => st.review.clear(&e),
                }
            });
        }
        Msg::FoundAll(ticket, paths, r) => {
            with(|st| {
                if st.ticket != ticket || st.selected != paths {
                    return;
                }
                match r {
                    Ok(found) => {
                        let apps = found.into_iter().filter_map(|(path, leftovers)| {
                            let app = review_app(st, &path)?;
                            Some(Batch { app, leftovers })
                        });
                        st.review.show_batch(apps.collect());
                    }
                    Err(e) => st.review.clear(&e),
                }
            });
        }
        Msg::Ask(Ask::Move(picked)) => uninstall(picked),
        Msg::Ask(Ask::MoveApps(apps)) => uninstall_all(apps),
        Msg::Ask(Ask::Stop(app)) => stop(app),
        Msg::Ask(Ask::Reset(picked)) => reset(picked),
        Msg::Stopped(path) => {
            if with(|st| st.selected == [path.clone()]) == Some(true) {
                review(vec![path]);
            }
        }
        Msg::Reset(ticket, name, r) => {
            with(|st| {
                if st.ticket != ticket {
                    return;
                }
                st.working = false;
                match r {
                    Ok(results) => {
                        let note = if results.iter().any(|r| r.moved()) {
                            trf(
                                "{app} starts afresh the next time you open it. Put Back in Finder restores its files.",
                                &[("app", &name)],
                            )
                        } else {
                            String::new()
                        };
                        st.review.results(None, results, &note);
                    }
                    Err(e) => st.review.clear(&e),
                }
            });
        }
        Msg::UninstalledAll(ticket, r) => {
            let blocked = with(|st| {
                if st.ticket != ticket {
                    return None;
                }
                st.working = false;
                let reports = match r {
                    Ok(reports) => reports,
                    Err(e) => {
                        st.review.clear(&e);
                        return None;
                    }
                };
                let gone = |a: &InstalledApp| {
                    let mut done = reports.iter().filter(|r| r.app.moved());
                    done.any(|r| r.app.path == a.path)
                };
                st.apps.retain(|a| !gone(a));
                still_selected(st);
                let blocked = reports.iter().find(|r| blocked_by_app_management(r));
                let blocked = blocked.map(|r| page::app_name(&r.app.path));
                let results: Vec<ItemResult> = reports
                    .into_iter()
                    .flat_map(|r| {
                        // Files that stayed because their app did say nothing new.
                        let leftovers = if r.app.moved() {
                            r.leftovers
                        } else {
                            Vec::new()
                        };
                        std::iter::once(r.app).chain(leftovers)
                    })
                    .collect();
                let moved = results.iter().filter(|r| r.moved()).count() as u64;
                let note = trn(
                    moved,
                    "{n} item is in the Trash. Put Back in Finder restores it.",
                    "{n} items are in the Trash. Put Back in Finder restores them.",
                );
                st.review.results(None, results, &note);
                blocked
            });
            refresh_list();
            if let Some(name) = blocked.flatten() {
                offer_app_management(&name);
            }
        }
        Msg::Uninstalled(ticket, r) => {
            with(|st| {
                if st.ticket != ticket {
                    return;
                }
                st.working = false;
                let name = st.review.app().map(|a| a.name).unwrap_or_default();
                match r {
                    Ok(report) => {
                        let note = match &report.status {
                            UninstallStatus::Done => trf(
                                "{app} and {n} of its files are in the Trash. Put Back in Finder restores them.",
                                &[
                                    ("app", &name),
                                    (
                                        "n",
                                        &format::count(
                                            report.leftovers.iter().filter(|r| r.moved()).count()
                                                as u64,
                                        ),
                                    ),
                                ],
                            ),
                            UninstallStatus::QuitFirst => {
                                trf("Quit {app} first, then try again.", &[("app", &name)])
                            }
                            UninstallStatus::Refused { .. } => {
                                trf("{app} is part of macOS and stays.", &[("app", &name)])
                            }
                            UninstallStatus::NotAnApp => tr("That isn't an app bundle any more."),
                            UninstallStatus::AppNotMoved if blocked_by_app_management(&report) => {
                                trf(
                                    "macOS blocked moving {app}, so its files stayed too. Allow Kipimo in System Settings › Privacy & Security › App Management, then try again.",
                                    &[("app", &name)],
                                )
                            }
                            UninstallStatus::AppNotMoved => trf(
                                "{app} couldn't be moved, so its files stayed too.",
                                &[("app", &name)],
                            ),
                            UninstallStatus::Cancelled => tr("Cancelled."),
                        };
                        if report.status == UninstallStatus::Done {
                            let p = report.app.path.clone();
                            st.apps.retain(|a| a.path != p);
                            still_selected(st);
                        }
                        if blocked_by_app_management(&report) {
                            let name = name.clone();
                            // After this state update, outside `with`.
                            crate::util::main_async(move || offer_app_management(&name));
                        }
                        st.review.results(Some(report.app), report.leftovers, &note);
                    }
                    Err(e) => st.review.clear(&e),
                }
            });
            refresh_list();
        }
    }
}

fn blocked_by_app_management(r: &UninstallReport) -> bool {
    r.app.outcome
        == (ItemOutcome::Skipped {
            reason: SkipReason::AppManagement,
        })
}

fn offer_app_management(name: &str) {
    if page::ask(
        &trf("macOS blocked moving {app}", &[("app", name)]),
        &tr(
            "Moving some signed apps needs App Management permission. Turn on Kipimo in System Settings › Privacy & Security › App Management, then try again.",
        ),
        &tr("Open Settings"),
    ) {
        page::open_app_management();
    }
}

/// Quit the app, or stop the helpers that keep it running (after asking).
fn stop(app: ReviewApp) {
    let helpers = Helper::running_in(&app.path);
    if helpers.is_empty() {
        post(handle, Msg::Stopped(app.path));
        return;
    }
    let names = Helper::names(&helpers);
    let launchd = helpers.iter().any(|h| h.job.is_some());
    let mut detail = trf(
        "Kipimo asks {apps} to quit; an app can still ask you to save first.",
        &[("apps", &names)],
    );
    if launchd {
        detail = format!(
            "{detail} {}",
            tr(
                "Background helpers launchd keeps alive are stopped for this session and start again at your next login, unless you uninstall the app now."
            )
        );
    }
    if !page::confirm(
        &trf("Stop {apps}?", &[("apps", &names)]),
        &detail,
        &tr("Stop"),
    ) {
        return;
    }
    let path = app.path.clone();
    page::spawn(
        Priority::User,
        move || {
            Helper::stop(&helpers);
            // Give quitting apps a moment before looking again.
            std::thread::sleep(std::time::Duration::from_millis(1500));
        },
        move |_| post(handle, Msg::Stopped(path)),
    );
}

fn review_app(st: &State, path: &PathBuf) -> Option<ReviewApp> {
    let a = st.apps.iter().find(|a| &a.path == path)?;
    // Looked up now: the app (or a helper) may have quit or started since the list was made.
    let helpers = Helper::running_in(path);
    Some(ReviewApp {
        path: a.path.clone(),
        name: a.name.clone(),
        bytes: st.sizes.get(path).copied().or(a.size_bytes).unwrap_or(0),
        running: !helpers.is_empty(),
        helpers,
        protected: a.protected,
        admin_owned: st.admin.contains(path),
    })
}

fn load() {
    let Some((ticket, cancel)) = with(|st| {
        st.started = true;
        st.header.busy(true, &tr("Finding apps…"));
        (st.ticket, st.cancel.clone())
    }) else {
        return;
    };
    page::spawn(
        Priority::User,
        move || {
            let env = super::env()?;
            let apps =
                kipimo_clean::list_apps(&env, &mut |e| post(handle, Msg::Apps(ticket, e)), &cancel);
            let index = Arc::new(AppIndex::build(&env, &cancel));
            Ok::<_, String>((apps, index))
        },
        move |r| post(handle, Msg::Listed(ticket, r.and_then(|r| r))),
    );
}

/// Show what the selected apps left around the Mac, once it is found.
fn review(paths: Vec<PathBuf>) {
    let Some((ticket, cancel, index, apps)) = with(|st| {
        if st.working || paths.is_empty() {
            return None;
        }
        st.find_cancel.store(true, Ordering::Relaxed);
        st.find_cancel = Arc::new(AtomicBool::new(false));
        st.selected = paths.clone();
        let apps: Vec<ReviewApp> = paths.iter().filter_map(|p| review_app(st, p)).collect();
        match &apps[..] {
            [app] => st.review.loading(Some(app.clone()), &app.name),
            _ => {
                let n = apps.len() as u64;
                st.review.loading(None, &trn(n, "{n} app", "{n} apps"));
            }
        }
        // The index (every installed app, to know what's shared) arrives with the list.
        let index = st.index.clone()?;
        Some((st.ticket, st.find_cancel.clone(), index, apps))
    })
    .flatten() else {
        return;
    };
    // Apps of macOS among several others just stay out of it.
    let ours = apps.iter().filter(|a| a.protected.is_none());
    let targets: Vec<PathBuf> = ours.map(|a| a.path.clone()).collect();
    if targets.is_empty() {
        with(|st| {
            st.review
                .clear(&tr("Part of macOS: it can't be uninstalled."))
        });
        return;
    }
    let find = move || {
        let env = super::env()?;
        let find = |path: PathBuf| {
            let target = AppTarget::from_bundle(&env, &path);
            let report = target.map(|t| kipimo_clean::find_leftovers(&env, &t, &index, &cancel));
            (path, report)
        };
        Ok::<_, String>(targets.into_iter().map(find).collect::<Vec<_>>())
    };
    page::spawn(Priority::User, find, move |r| {
        let found = r.and_then(|r| r);
        if paths.len() > 1 {
            let leftovers = |(path, r): (PathBuf, Option<LeftoverReport>)| {
                (path, r.map(|r| r.leftovers).unwrap_or_default())
            };
            let found = found.map(|f| f.into_iter().map(leftovers).collect());
            return post(handle, Msg::FoundAll(ticket, paths, found));
        }
        let found = found.and_then(|mut found| {
            let (_, report) = found.remove(0);
            report.ok_or_else(|| {
                tr(
                    "This app has no bundle identifier, so Kipimo can't tell which files are its own.",
                )
            })
        });
        post(handle, Msg::Found(ticket, paths[0].clone(), found));
    });
}

/// Move the app's settings and data to the Trash; the app stays.
fn reset(picked: Vec<Leftover>) {
    let Some((ticket, app, report, cancel)) = with(|st| {
        let report = st.review.report()?;
        Some((st.ticket, st.review.app()?, report, st.cancel.clone()))
    })
    .flatten() else {
        return;
    };
    let bytes: u64 = picked.iter().map(|l| l.bytes).sum();
    if !page::confirm(
        &trf("Reset {app}?", &[("app", &app.name)]),
        &fill(
            &trn(
                picked.len() as u64,
                "The {n} file ticked in the list ({size}) goes to the Trash, with the settings and data in it. {app} itself stays.",
                "The {n} files ticked in the list ({size}) go to the Trash, with the settings and data in them. {app} itself stays.",
            ),
            &[("size", &format::bytes(bytes)), ("app", &app.name)],
        ),
        &tr("Move to Trash"),
    ) {
        return;
    }
    with(|st| {
        st.working = true;
        st.review.busy(&tr("Moving to the Trash…"));
    });
    page::spawn(
        Priority::User,
        move || {
            let _moving = crate::trash_guard::moving();
            let env = super::env()?;
            Ok(kipimo_clean::remove_leftovers(
                &env,
                &report.target,
                &picked,
                &mut |_, _| {},
                &cancel,
            ))
        },
        move |r| post(handle, Msg::Reset(ticket, app.name, r.and_then(|r| r))),
    );
}

fn uninstall_all(apps: Vec<Batch>) {
    let Some((ticket, cancel)) = with(|st| (st.ticket, st.cancel.clone())) else {
        return;
    };
    let bytes = |b: &Batch| b.app.bytes + b.leftovers.iter().map(|l| l.bytes).sum::<u64>();
    let total = apps.iter().map(bytes).sum();
    if !page::confirm(
        &trn(
            apps.len() as u64,
            "Move {n} app and its files to the Trash?",
            "Move {n} apps and their files to the Trash?",
        ),
        &trf(
            "{size} in all. You can put them back from the Trash in Finder.",
            &[("size", &format::bytes(total))],
        ),
        &tr("Move to Trash"),
    ) {
        return;
    }
    with(|st| {
        st.working = true;
        st.review.busy(&tr("Moving to the Trash…"));
    });
    page::spawn(
        Priority::User,
        move || {
            let _moving = crate::trash_guard::moving();
            let env = super::env()?;
            let uninstall = |b: Batch| {
                // One that stays open is left alone, and the report says so. After a cancel,
                // so is everything else.
                let path = &b.app.path;
                if !cancel.load(Ordering::Relaxed)
                    && (!crate::busy::is_running(path) || crate::busy::quit_and_wait(path).gone)
                {
                    crate::review::unload_agents(&b.leftovers);
                }
                let (app, files) = (&b.app, &b.leftovers);
                kipimo_clean::uninstall(&env, &app.path, app.bytes, files, &mut |_| {}, &cancel)
            };
            Ok(apps.into_iter().map(uninstall).collect())
        },
        move |r| post(handle, Msg::UninstalledAll(ticket, r.and_then(|r| r))),
    );
}

fn uninstall(picked: Vec<Leftover>) {
    let Some((ticket, app, cancel)) = with(|st| {
        let app = st.review.app()?;
        Some((st.ticket, app, st.cancel.clone()))
    })
    .flatten() else {
        return;
    };
    let bytes: u64 = app.bytes + picked.iter().map(|l| l.bytes).sum::<u64>();
    let ok = page::confirm(
        &trf(
            "Move {app} and {n} of its files to the Trash?",
            &[
                ("app", &app.name),
                ("n", &format::count(picked.len() as u64)),
            ],
        ),
        &trf(
            "{size} in all. You can put them back from the Trash in Finder.",
            &[("size", &format::bytes(bytes))],
        ),
        &tr("Move to Trash"),
    );
    if !ok {
        return;
    }
    with(|st| {
        st.working = true;
        st.review.busy(&tr("Moving to the Trash…"));
    });
    page::spawn(
        Priority::User,
        move || {
            let _moving = crate::trash_guard::moving();
            let env = super::env()?;
            crate::review::unload_agents(&picked);
            Ok::<_, String>(kipimo_clean::uninstall(
                &env,
                &app.path,
                app.bytes,
                &picked,
                &mut |_| {},
                &cancel,
            ))
        },
        move |r| post(handle, Msg::Uninstalled(ticket, r.and_then(|r| r))),
    );
}

/// Forgets selected apps that are gone. Otherwise the list's news that they are no longer
/// selected would clear the results of removing them.
fn still_selected(st: &mut State) {
    let apps = &st.apps;
    st.selected.retain(|p| apps.iter().any(|a| a.path == *p));
}

fn refresh_list() {
    with(|st| {
        let mut order: Vec<usize> = (0..st.apps.len()).collect();
        let size = |i: &usize| st.sizes.get(&st.apps[*i].path).copied().unwrap_or(0);
        match st.sort {
            1 => order.sort_by_key(|i| std::cmp::Reverse(size(i))),
            2 => order.sort_by_key(|i| std::cmp::Reverse(st.apps[*i].last_used_unix.unwrap_or(0))),
            _ => order.sort_by_key(|i| st.apps[*i].name.to_lowercase()),
        }
        let rows = order
            .into_iter()
            .map(|i| {
                let a = &st.apps[i];
                let mut r = Row::new(i, &a.name);
                r.icon = Some(Icon::File(a.path.clone()));
                let mut sub = Vec::new();
                if let Some(v) = &a.version {
                    sub.push(v.clone());
                }
                sub.push(match a.last_used_unix {
                    Some(t) => trf("used {when}", &[("when", &page::ago(t))]),
                    None => tr("never opened"),
                });
                r.subtitle = sub.join(" · ");
                r.value = st
                    .sizes
                    .get(&a.path)
                    .map(|b| format::bytes(*b))
                    .unwrap_or_else(|| "…".into());
                if a.running {
                    r.badges.push(Badge::new(tr("Running"), Tint::Orange));
                }
                if let Some(p) = a.protected {
                    let label = match p {
                        Protection::ShipsWithMacOS => "macOS".to_string(),
                        Protection::Kipimo => tr("This app"),
                    };
                    r.badges.push(Badge::new(label, Tint::Secondary));
                    r.dim = true;
                } else if st.admin.contains(&a.path) {
                    r.badges.push(Badge::new(tr("Admin"), Tint::Secondary));
                }
                r
            })
            .collect();
        st.list.set_rows(rows);
        // The same apps stay selected; a removed one makes the others' keys move up.
        let apps = st.apps.iter().enumerate();
        let selected = apps.filter(|(_, a)| st.selected.contains(&a.path));
        let keys: Vec<usize> = selected.map(|(i, _)| i).collect();
        st.list.select_keys(&keys);
    });
}
