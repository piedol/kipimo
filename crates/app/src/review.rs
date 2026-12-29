//! Reviewing an app's files before they go to the Trash: the app itself (when
//! uninstalling) and its leftovers, with sizes up front. Anything over 1 GB
//! starts unticked, so a big container (OrbStack's 33 GB, a VM image) is never
//! swept up by default. Used by the Uninstall page and by the window that
//! opens from the "app moved to the Trash" alert.

use std::cell::RefCell;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::rc::{Rc, Weak};

use kipimo_clean::{Confidence, ItemResult, Leftover, LeftoverKind, LeftoverReport, Protection};
use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_app_kit::{NSButton, NSRunningApplication, NSTextField, NSView};
use objc2_foundation::NSRect;

use crate::format;
use crate::i18n::{tr, trf, trn};
use crate::i18n_text::fill;
use crate::list::{Badge, Check, Icon, List, ListEvent, Row};
use crate::page::{self, MARGIN};
use crate::ui::{Weight, rect};
use crate::widgets::{self, Targets, Tint};

/// Leftovers above this start unticked.
pub const BIG_ITEM: u64 = kipimo_clean::BIG_ITEM;

/// A process running from inside an app bundle (the app, or a helper keeping it "running").
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Helper {
    pub pid: i32,
    pub name: String,
    /// Its job in the user's launchd domain, when launchd started it (and would restart it).
    pub job: Option<String>,
}

impl Helper {
    /// The processes whose executable is inside `bundle`.
    pub fn running_in(bundle: &Path) -> Vec<Helper> {
        use kipimo_clean::RunningApps;
        let real = std::fs::canonicalize(bundle).unwrap_or_else(|_| bundle.to_path_buf());
        kipimo_clean::SystemRunningApps
            .processes()
            .into_iter()
            .filter(|p| p.executable.starts_with(&real))
            .map(|p| Helper {
                pid: p.pid,
                name: p.name().to_owned(),
                job: kipimo_startup::user_job_of_pid(p.pid),
            })
            .collect()
    }

    /// Asks apps to quit, removes launchd's jobs from this session (which stops them without a
    /// restart) and signals the rest to end. Some take a moment.
    pub fn stop(helpers: &[Helper]) {
        for h in helpers {
            if let Some(job) = &h.job {
                if let Err(e) = kipimo_startup::stop_user_job(job) {
                    crate::util::log(format!("couldn't stop {job}: {e}"));
                }
            } else if let Some(app) =
                NSRunningApplication::runningApplicationWithProcessIdentifier(h.pid)
            {
                app.terminate();
            } else {
                // SAFETY: plain signal to a process of this user found inside the bundle.
                unsafe { libc::kill(h.pid, libc::SIGTERM) };
            }
        }
    }

    /// "Foo Helper and fooagent".
    pub fn names(helpers: &[Helper]) -> String {
        let mut names: Vec<&str> = helpers.iter().map(|h| h.name.as_str()).collect();
        names.dedup();
        match names.as_slice() {
            [] => String::new(),
            [one] => (*one).to_owned(),
            [rest @ .., last] => trf(
                "{names} and {last}",
                // The list separator is translated too: Chinese and Japanese use "、".
                &[("names", &rest.join(&tr(", "))), ("last", last)],
            ),
        }
    }
}

#[derive(Clone, Debug)]
pub struct ReviewApp {
    pub path: PathBuf,
    pub name: String,
    pub bytes: u64,
    pub running: bool,
    /// What keeps it running (empty when it isn't).
    pub helpers: Vec<Helper>,
    pub protected: Option<Protection>,
    /// Owned by another user (root, from a `.pkg`): only Finder, with a password, can move it.
    pub admin_owned: bool,
}

impl ReviewApp {
    pub fn admin_owned(path: &Path) -> bool {
        // SAFETY: getuid never fails.
        let me = unsafe { libc::getuid() };
        std::fs::symlink_metadata(path).is_ok_and(|m| m.uid() != me)
    }
}

/// Before launch agent plists go to the Trash: remove their jobs from launchd, so their
/// programs stop now instead of running on (and being restarted) until the next login.
pub fn unload_agents(picked: &[Leftover]) {
    for l in picked
        .iter()
        .filter(|l| l.kind == LeftoverKind::LaunchAgent)
    {
        if let Err(e) = kipimo_startup::unload_user_agent(&l.path) {
            crate::util::log(format!("couldn't unload {}: {e}", l.path.display()));
        }
    }
}

/// Whether a leftover starts ticked: the engine's default, never over 1 GB, never one that needs an administrator.
pub fn starts_ticked(l: &Leftover) -> bool {
    l.default_selected && l.bytes <= BIG_ITEM && !l.needs_admin
}

pub fn kind_label(k: LeftoverKind) -> String {
    match k {
        LeftoverKind::ApplicationSupport => tr("Application Support"),
        LeftoverKind::ApplicationScripts => tr("Application Scripts"),
        LeftoverKind::Caches => tr("Cache"),
        LeftoverKind::Container => tr("Container"),
        LeftoverKind::GroupContainer => tr("Group container"),
        LeftoverKind::Preferences => tr("Preferences"),
        LeftoverKind::ByHostPreferences => tr("Preferences (this Mac)"),
        LeftoverKind::SavedState => tr("Saved window state"),
        LeftoverKind::HttpStorage => tr("Web storage"),
        LeftoverKind::WebKit => tr("WebKit data"),
        LeftoverKind::Logs => tr("Logs"),
        LeftoverKind::Cookies => tr("Cookies"),
        LeftoverKind::LaunchAgent => tr("Launch agent"),
        LeftoverKind::LaunchDaemon => tr("Launch daemon"),
        LeftoverKind::PrivilegedHelper => tr("Privileged helper"),
    }
}

fn kind_symbol(k: LeftoverKind) -> &'static str {
    match k {
        LeftoverKind::Caches => "shippingbox",
        LeftoverKind::Preferences | LeftoverKind::ByHostPreferences => "slider.horizontal.3",
        LeftoverKind::Logs => "doc.text",
        LeftoverKind::LaunchAgent | LeftoverKind::LaunchDaemon | LeftoverKind::PrivilegedHelper => {
            "power"
        }
        LeftoverKind::Cookies | LeftoverKind::HttpStorage | LeftoverKind::WebKit => "globe",
        LeftoverKind::SavedState => "macwindow",
        _ => "folder",
    }
}

/// Files that hold an app's settings and data, as opposed to what makes it run at login.
fn resets(l: &Leftover) -> bool {
    use LeftoverKind::*;
    !matches!(l.kind, LaunchAgent | LaunchDaemon | PrivilegedHelper)
}

/// What the user asked for with the pane's buttons.
pub enum Ask {
    /// Move these to the Trash, with the app if there is one.
    Move(Vec<Leftover>),
    /// Several apps, each with the files that go with it.
    MoveApps(Vec<Batch>),
    /// Quit the app or its helpers.
    Stop(ReviewApp),
    /// Move only the app's settings and data.
    Reset(Vec<Leftover>),
}

/// One of several apps to uninstall together, with the files ticked by default.
#[derive(Clone)]
pub struct Batch {
    pub app: ReviewApp,
    pub leftovers: Vec<Leftover>,
}

#[derive(Default)]
struct Data {
    /// Set instead of `app` and `report` when several apps are selected; `ticked` is theirs.
    batch: Vec<Batch>,
    app: Option<ReviewApp>,
    report: Option<LeftoverReport>,
    ticked: Vec<bool>,
    results: Option<(Option<ItemResult>, Vec<ItemResult>)>,
    busy: bool,
}

pub struct Review {
    pub view: Retained<NSView>,
    data: Rc<RefCell<Data>>,
    list: Rc<List>,
    title: Retained<NSTextField>,
    size: Retained<NSTextField>,
    summary: Retained<NSTextField>,
    note: Retained<NSTextField>,
    button: Retained<NSButton>,
    reset: Retained<NSButton>,
    spinner: Retained<objc2_app_kit::NSProgressIndicator>,
    _targets: Targets,
}

impl Review {
    pub fn new(mtm: MainThreadMarker, frame: NSRect, on: impl Fn(Ask) + 'static) -> Review {
        let on = Rc::new(on);
        let (w, h) = (frame.size.width, frame.size.height);
        let view = crate::ui::flipped(mtm, frame);
        widgets::stretch(&view);
        let title = widgets::text(mtm, "", 17.0, Weight::Semibold, Tint::Normal);
        title.setFrame(rect(MARGIN, 14.0, w - 2.0 * MARGIN, 22.0));
        widgets::stretch_width(&title);
        view.addSubview(&title);
        let size = widgets::text(mtm, "", 26.0, Weight::BigDigits, Tint::Normal);
        size.setFrame(rect(MARGIN, 38.0, w - 2.0 * MARGIN, 32.0));
        widgets::stretch_width(&size);
        view.addSubview(&size);
        let summary = widgets::wrap(mtm, "", 12.0, Tint::Secondary);
        summary.setFrame(rect(MARGIN, 72.0, w - 2.0 * MARGIN, 32.0));
        widgets::stretch_width(&summary);
        view.addSubview(&summary);
        let spinner = widgets::spinner(mtm, rect(w - MARGIN - 16.0, 18.0, 16.0, 16.0));
        widgets::pin_right(&spinner);
        view.addSubview(&spinner);

        let data = Rc::new(RefCell::new(Data::default()));
        let list_slot: Rc<RefCell<Weak<List>>> = Rc::new(RefCell::new(Weak::new()));
        // Filled once the labels exist, below the list.
        let labels_slot: Rc<RefCell<Option<Labels>>> = Rc::new(RefCell::new(None));
        let (d, slot, labels) = (data.clone(), list_slot.clone(), labels_slot.clone());
        let list = Rc::new(List::new(
            mtm,
            rect(0.0, 108.0, w, h - 108.0 - 96.0),
            40.0,
            move |e| {
                if let ListEvent::Menu(k, _) = e {
                    let path = d.borrow().path(k);
                    page::reveal(path.as_slice());
                }
                let ListEvent::Toggle(k) = e else { return };
                let Ok(mut data) = d.try_borrow_mut() else {
                    return;
                };
                if data.busy || data.results.is_some() || k == 0 {
                    return;
                }
                let i = k - 1;
                let leftover = data.report.as_ref().and_then(|r| r.leftovers.get(i));
                let can = match data.batch.get(i) {
                    Some(b) => !b.app.admin_owned,
                    None => leftover.is_some_and(|l| !l.needs_admin),
                };
                if can && let Some(t) = data.ticked.get_mut(i) {
                    *t = !*t;
                }
                drop(data);
                if let Some(list) = slot.borrow().upgrade() {
                    list.set_rows(rows(&d.borrow()));
                }
                if let Some(labels) = labels.borrow().as_ref() {
                    refresh_labels(labels, &d.borrow());
                }
            },
        ));
        *list_slot.borrow_mut() = Rc::downgrade(&list);
        const SHOW: isize = 1;
        let d = data.clone();
        list.set_commands(move |k| match d.borrow().path(k) {
            Some(_) => vec![(tr("Show in Finder"), SHOW)],
            None => Vec::new(),
        });
        list.add_to(&view);

        let mut targets = Targets::default();
        let note = widgets::wrap(mtm, "", 12.0, Tint::Secondary);
        // Its own line above the buttons, so it isn't cut short in a narrow pane.
        note.setFrame(rect(MARGIN, h - 90.0, w - 2.0 * MARGIN, 36.0));
        note.setAutoresizingMask(
            objc2_app_kit::NSAutoresizingMaskOptions::ViewWidthSizable
                | objc2_app_kit::NSAutoresizingMaskOptions::ViewMinYMargin,
        );
        view.addSubview(&note);
        let (d, asked) = (data.clone(), on.clone());
        let button = widgets::button(mtm, &tr("Move to Trash"), &mut targets, move || {
            let ask = d.borrow().ask();
            asked(ask);
        });
        // Both buttons grow to fit their titles, which run longer in some languages. The
        // first also says "Stop…" while the app runs, so it fits the longer of the two.
        let fit = |b: &NSButton, titles: &[String]| {
            let widest = titles
                .iter()
                .map(|t| {
                    b.setTitle(&crate::util::ns(t));
                    b.fittingSize().width
                })
                .fold(0.0, f64::max);
            (widest + 8.0).ceil()
        };
        let move_w = fit(&button, &[tr("Stop…"), tr("Move to Trash")]).max(140.0);
        button.setFrame(rect(w - MARGIN - move_w, h - 44.0, move_w, 30.0));
        widgets::pin_bottom_right(&button);
        view.addSubview(&button);
        let d = data.clone();
        let reset = widgets::button(mtm, &tr("Reset App…"), &mut targets, move || {
            let picked = d.borrow().picked();
            let picked = picked.into_iter().filter(resets).collect();
            on(Ask::Reset(picked));
        });
        let reset_w = fit(&reset, &[tr("Reset App…")]).max(110.0);
        reset.setFrame(rect(
            w - MARGIN - move_w - 4.0 - reset_w,
            h - 44.0,
            reset_w,
            30.0,
        ));
        widgets::pin_bottom_right(&reset);
        view.addSubview(&reset);
        let r = Review {
            view,
            data,
            list,
            title,
            size,
            summary,
            note,
            button,
            reset,
            spinner,
            _targets: targets,
        };
        *labels_slot.borrow_mut() = Some(r.labels());
        r.clear(&tr("Select an app to see what it installed."));
        r
    }

    /// An empty review with a message.
    pub fn clear(&self, msg: &str) {
        *self.data.borrow_mut() = Data::default();
        widgets::set_text(&self.title, "");
        widgets::set_text(&self.size, "");
        widgets::set_text(&self.summary, "");
        widgets::set_text(&self.note, "");
        self.list.set_empty_text(msg);
        self.list.set_rows(Vec::new());
        self.list.set_hidden(true);
        self.button.setHidden(true);
        self.reset.setHidden(true);
        widgets::spin(&self.spinner, false);
    }

    /// The finder is looking.
    pub fn loading(&self, app: Option<ReviewApp>, name: &str) {
        self.clear(&trf(
            "Looking for the files {app} left around your Mac…",
            &[("app", name)],
        ));
        widgets::set_text(&self.title, name);
        if let Some(a) = &app {
            widgets::set_text(&self.size, &format::bytes(a.bytes));
        }
        self.data.borrow_mut().app = app;
        widgets::spin(&self.spinner, true);
    }

    pub fn show(&self, app: Option<ReviewApp>, report: LeftoverReport) {
        widgets::spin(&self.spinner, false);
        {
            let mut d = self.data.borrow_mut();
            *d = Data {
                ticked: report.leftovers.iter().map(starts_ticked).collect(),
                app,
                report: Some(report),
                ..Data::default()
            };
        }
        self.show_list();
    }

    /// Several apps to uninstall together, each with every file found for it.
    pub fn show_batch(&self, apps: Vec<Batch>) {
        widgets::spin(&self.spinner, false);
        let ready = |mut b: Batch| {
            b.leftovers.retain(starts_ticked);
            b
        };
        *self.data.borrow_mut() = Data {
            ticked: apps.iter().map(|b| !b.app.admin_owned).collect(),
            batch: apps.into_iter().map(ready).collect(),
            ..Data::default()
        };
        self.show_list();
    }

    fn show_list(&self) {
        self.list.set_empty_text("");
        self.list.set_hidden(false);
        self.refresh();
    }

    pub fn busy(&self, text: &str) {
        self.data.borrow_mut().busy = true;
        widgets::spin(&self.spinner, true);
        widgets::set_text(&self.note, text);
        self.button.setEnabled(false);
        self.reset.setEnabled(false);
        self.list.set_rows(rows(&self.data.borrow()));
    }

    pub fn results(&self, app: Option<ItemResult>, leftovers: Vec<ItemResult>, note: &str) {
        widgets::spin(&self.spinner, false);
        let moved: u64 = app
            .iter()
            .chain(leftovers.iter())
            .filter(|r| r.moved())
            .map(|r| r.bytes)
            .sum();
        {
            let mut d = self.data.borrow_mut();
            d.busy = false;
            d.results = Some((app, leftovers));
        }
        widgets::set_text(
            &self.size,
            &trf(
                "{size} moved to the Trash",
                &[("size", &format::bytes(moved))],
            ),
        );
        // It says what would move; the list now says what did.
        widgets::set_text(&self.summary, "");
        widgets::set_text(&self.note, note);
        self.button.setHidden(true);
        self.reset.setHidden(true);
        self.list.set_hidden(false);
        self.list.set_rows(rows(&self.data.borrow()));
    }

    /// The app this review is about, unless there are several.
    pub fn app(&self) -> Option<ReviewApp> {
        self.data.borrow().app.clone()
    }

    /// The report shown, if any.
    pub fn report(&self) -> Option<LeftoverReport> {
        self.data.borrow().report.clone()
    }

    fn refresh(&self) {
        refresh_labels(&self.labels(), &self.data.borrow());
        self.list.set_rows(rows(&self.data.borrow()));
    }

    fn labels(&self) -> Labels {
        Labels {
            title: self.title.clone(),
            size: self.size.clone(),
            summary: self.summary.clone(),
            note: self.note.clone(),
            button: self.button.clone(),
            reset: self.reset.clone(),
        }
    }
}

impl Data {
    fn picked(&self) -> Vec<Leftover> {
        let all = self.report.iter().flat_map(|r| &r.leftovers);
        let ticked = all.zip(&self.ticked).filter(|(_, t)| **t);
        ticked.map(|(l, _)| l.clone()).collect()
    }

    fn picked_apps(&self) -> Vec<Batch> {
        let ticked = self.batch.iter().zip(&self.ticked).filter(|(_, t)| **t);
        ticked.map(|(b, _)| b.clone()).collect()
    }

    /// What the main button does now.
    fn ask(&self) -> Ask {
        match &self.app {
            Some(app) if app.running => Ask::Stop(app.clone()),
            _ if !self.batch.is_empty() => Ask::MoveApps(self.picked_apps()),
            _ => Ask::Move(self.picked()),
        }
    }

    /// The file behind a row, while there is something to choose.
    fn path(&self, key: usize) -> Option<PathBuf> {
        if self.results.is_some() {
            return None;
        }
        let Some(i) = key.checked_sub(1) else {
            return Some(self.app.as_ref()?.path.clone());
        };
        match self.batch.get(i) {
            Some(b) => Some(b.app.path.clone()),
            None => Some(self.report.as_ref()?.leftovers.get(i)?.path.clone()),
        }
    }
}

/// The views that show the selection. The list's toggle handler shares them, so ticking a
/// row updates the size, the summary and the button along with the checkbox.
#[derive(Clone)]
struct Labels {
    title: Retained<NSTextField>,
    size: Retained<NSTextField>,
    summary: Retained<NSTextField>,
    note: Retained<NSTextField>,
    button: Retained<NSButton>,
    reset: Retained<NSButton>,
}

/// Write the title, size, summary, note and buttons for the current selection.
fn refresh_labels(l: &Labels, d: &Data) {
    if !d.batch.is_empty() {
        let picked = d.picked_apps();
        let leftovers = picked.iter().flat_map(|b| &b.leftovers);
        let files: u64 = leftovers.clone().map(|l| l.bytes).sum();
        let apps: u64 = picked.iter().map(|b| b.app.bytes).sum();
        let n = picked.len() as u64;
        widgets::set_text(&l.title, &trn(n, "{n} app", "{n} apps"));
        widgets::set_text(&l.size, &format::bytes(apps + files));
        let summary = tr(
            "Files over 1 GB and those that may hold your own data stay. Select one app alone to choose them.",
        );
        widgets::set_text(&l.summary, &summary);
        let note = tr(
            "Open apps quit first. Everything goes to the Trash; Put Back in Finder restores it.",
        );
        widgets::set_text(&l.note, &note);
        l.reset.setHidden(true);
        l.button.setHidden(false);
        l.button.setTitle(&crate::util::ns(&tr("Move to Trash")));
        l.button.setEnabled(n > 0 && !d.busy);
        return;
    }
    let Some(report) = &d.report else { return };
    let picked = d.picked();
    let picked_bytes: u64 = picked.iter().map(|l| l.bytes).sum();
    let big = report
        .leftovers
        .iter()
        .filter(|l| l.bytes > BIG_ITEM)
        .count();
    match &d.app {
        Some(app) => {
            widgets::set_text(&l.title, &app.name);
            widgets::set_text(&l.size, &format::bytes(app.bytes + picked_bytes));
            let mut s = fill(
                &trn(
                    report.leftovers.len() as u64,
                    "{app} ({app_size}) and {picked} of its {n} file ({size}).",
                    "{app} ({app_size}) and {picked} of its {n} files ({size}).",
                ),
                &[
                    (
                        "app",
                        &app.path
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default(),
                    ),
                    ("app_size", &format::bytes(app.bytes)),
                    ("picked", &format::count(picked.len() as u64)),
                    ("size", &format::bytes(picked_bytes)),
                ],
            );
            if big > 0 {
                s = format!("{s} {}", tr("Items over 1 GB start unticked."));
            }
            widgets::set_text(&l.summary, &s);
            let can_reset = app.protected.is_none() && report.other_copy.is_none();
            l.reset.setHidden(!can_reset);
            l.reset
                .setEnabled(!app.running && !d.busy && picked.iter().any(resets));
            let (enabled, note) = if let Some(p) = app.protected {
                (
                    false,
                    match p {
                        Protection::ShipsWithMacOS => trf(
                            "{app} is part of macOS and can't be removed.",
                            &[("app", &app.name)],
                        ),
                        Protection::Kipimo => tr("That's Kipimo itself."),
                    },
                )
            } else if app.running {
                (
                    true,
                    if app.helpers.is_empty() {
                        trf(
                            "{app} is running. Quit it first, or click Stop.",
                            &[("app", &app.name)],
                        )
                    } else {
                        trf(
                            "Still running: {helpers}. Quit {app} first, or click Stop.",
                            &[
                                ("helpers", &Helper::names(&app.helpers)),
                                ("app", &app.name),
                            ],
                        )
                    },
                )
            } else if app.admin_owned {
                (
                    false,
                    trf(
                        "{app} was installed by an installer and belongs to the system. Drag it to the Trash in Finder (it asks for your password); Kipimo then offers to clean up what it left.",
                        &[("app", &app.name)],
                    ),
                )
            } else if report.other_copy.is_some() {
                (
                    true,
                    tr("Another copy of this app is installed, so its files stay."),
                )
            } else {
                (
                    true,
                    tr("Everything goes to the Trash; Put Back in Finder restores it."),
                )
            };
            l.button.setHidden(false);
            l.button.setTitle(&crate::util::ns(&if app.running {
                tr("Stop…")
            } else {
                tr("Move to Trash")
            }));
            l.button.setEnabled(enabled && !d.busy);
            widgets::set_text(&l.note, &note);
        }
        None => {
            let name = report
                .target
                .names
                .first()
                .cloned()
                .unwrap_or_else(|| report.target.bundle_id.clone());
            widgets::set_text(&l.title, &trf("Files left by {app}", &[("app", &name)]));
            widgets::set_text(&l.size, &format::bytes(picked_bytes));
            let mut s = fill(
                &trn(
                    report.leftovers.len() as u64,
                    "{picked} of {n} item selected ({size} in all).",
                    "{picked} of {n} items selected ({size} in all).",
                ),
                &[
                    ("picked", &format::count(picked.len() as u64)),
                    ("size", &format::bytes(report.total_bytes)),
                ],
            );
            if big > 0 {
                s = format!("{s} {}", tr("Items over 1 GB start unticked."));
            }
            widgets::set_text(&l.summary, &s);
            l.button.setHidden(false);
            l.button.setTitle(&crate::util::ns(&tr("Move to Trash")));
            l.button.setEnabled(!picked.is_empty() && !d.busy);
            widgets::set_text(
                &l.note,
                &tr("They go to the Trash; Put Back in Finder restores them."),
            );
        }
    }
}

fn rows(d: &Data) -> Vec<Row> {
    if let Some((app, leftovers)) = &d.results {
        let all: Vec<ItemResult> = app
            .iter()
            .cloned()
            .chain(leftovers.iter().cloned())
            .collect();
        return crate::pages::result_rows(&all, 1);
    }
    let mut out = Vec::new();
    for (i, b) in d.batch.iter().enumerate() {
        let files: u64 = b.leftovers.iter().map(|l| l.bytes).sum();
        let mut r = Row::new(i + 1, &b.app.name);
        r.icon = Some(Icon::File(b.app.path.clone()));
        r.check = Some(Check::from(d.ticked[i]));
        r.check_enabled = !b.app.admin_owned && !d.busy;
        r.dim = b.app.admin_owned;
        let count = trn(b.leftovers.len() as u64, "{n} file", "{n} files");
        r.subtitle = format!(
            "{} · {count} · {}",
            format::bytes(b.app.bytes),
            format::bytes(files)
        );
        r.value = format::bytes(b.app.bytes + files);
        if b.app.running {
            r.badges.push(Badge::new(tr("Running"), Tint::Orange));
        }
        if b.app.admin_owned {
            r.badges
                .push(Badge::new(tr("Installed by an installer"), Tint::Secondary));
        }
        out.push(r);
    }
    let Some(report) = &d.report else { return out };
    if let Some(app) = &d.app {
        let mut r = Row::new(0, &app.name);
        r.icon = Some(Icon::File(app.path.clone()));
        r.check = Some(Check::On);
        r.check_enabled = false;
        r.subtitle = page::tilde(&app.path);
        r.value = format::bytes(app.bytes);
        if app.running {
            r.badges.push(Badge::new(tr("Running"), Tint::Orange));
        }
        if app.protected.is_some() {
            r.badges
                .push(Badge::new(tr("Part of macOS"), Tint::Secondary));
        } else if app.admin_owned {
            r.badges
                .push(Badge::new(tr("Installed by an installer"), Tint::Secondary));
        }
        out.push(r);
    }
    for (i, l) in report.leftovers.iter().enumerate() {
        let name = l
            .path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let mut r = Row::new(i + 1, name);
        r.icon = Some(Icon::Symbol(kind_symbol(l.kind), Tint::Secondary));
        r.check = Some(Check::from(d.ticked.get(i).copied().unwrap_or(false)));
        r.check_enabled = !l.needs_admin && !d.busy;
        r.subtitle = format!("{} · {}", kind_label(l.kind), page::tilde(&l.path));
        r.value = format::bytes(l.bytes);
        if l.bytes > BIG_ITEM {
            r.value_tint = Tint::Orange;
            r.badges.push(Badge::new(tr("Over 1 GB"), Tint::Orange));
        }
        if l.needs_admin {
            r.badges
                .push(Badge::new(tr("Needs an administrator"), Tint::Secondary));
        }
        if l.confidence == Confidence::Low {
            r.badges.push(Badge::new(tr("Unsure match"), Tint::Orange));
        }
        r.dim = l.needs_admin;
        out.push(r);
    }
    if !report.kept.is_empty() {
        let base = report.leftovers.len() + 10;
        out.push(Row::header(base, tr("Kept: another app still uses these")));
        for (i, k) in report.kept.iter().enumerate() {
            let name = k
                .path
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            let mut r = Row::new(base + 1 + i, name);
            r.icon = Some(Icon::Symbol(kind_symbol(k.kind), Tint::Tertiary));
            r.subtitle = format!(
                "{} · {}",
                crate::pages::skip_text(&k.reason),
                page::tilde(&k.path)
            );
            r.dim = true;
            out.push(r);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn leftover(bytes: u64, default_selected: bool, needs_admin: bool) -> Leftover {
        Leftover {
            path: PathBuf::from("/Users/x/Library/Group Containers/HUAQ24HBR6.dev.orbstack"),
            kind: LeftoverKind::GroupContainer,
            confidence: Confidence::High,
            reason: "matches the app's team".into(),
            bytes,
            needs_admin,
            default_selected,
        }
    }

    #[test]
    fn big_items_start_unticked() {
        // OrbStack's group container on this Mac: 33.5 GB.
        assert!(!starts_ticked(&leftover(33_500_000_000, true, false)));
        assert!(starts_ticked(&leftover(BIG_ITEM, true, false)));
        assert!(starts_ticked(&leftover(12_000, true, false)));
        assert!(!starts_ticked(&leftover(12_000, false, false)));
        assert!(!starts_ticked(&leftover(12_000, true, true)));
    }
}
