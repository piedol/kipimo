//! The tools window's pages, one per tool. Each is built when its tool is first picked and
//! dropped (scans cancelled, results freed) when the window closes.

pub mod clean;
pub mod clutter;
pub mod maintenance;
pub mod privacy;
pub mod smart;
pub mod space;
pub mod startup;
pub mod uninstall;
pub mod updates;

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use kipimo_clean::{Env, ItemOutcome, ItemResult, SkipReason};

use crate::i18n::{tr, trf, trn};
use crate::list::{Badge, Icon, Row};
use crate::tools_window::{Tab, ToolPage};
use crate::widgets::Tint;
use crate::{format, page};

/// A tool's page.
pub fn make(tab: Tab) -> Box<dyn ToolPage> {
    match tab {
        Tab::Smart => Box::new(smart::Page),
        Tab::Clean => Box::new(clean::Page),
        Tab::Clutter => Box::new(clutter::Page),
        Tab::Uninstall => Box::new(uninstall::Page),
        Tab::Space => Box::new(space::Page),
        Tab::Startup => Box::new(startup::Page),
        Tab::Maintenance => Box::new(maintenance::Page),
        Tab::Privacy => Box::new(privacy::Page),
        Tab::Updates => Box::new(updates::Page),
    }
}

/// `kipimo://demo/<page>/<arg>` (development builds only): drive a page the way a
/// click would, for screenshots and checks without touching other apps. `click=<title>`
/// presses the page's button of that name.
#[cfg(dev)]
pub fn demo(path: &str) {
    let (page, arg) = path.split_once('/').unwrap_or((path, ""));
    if let Some(title) = arg.strip_prefix("click=") {
        return crate::shots::click(title);
    }
    match page {
        "smart" => smart::demo(arg),
        "clean" => clean::demo(arg),
        "clutter" => clutter::demo(arg),
        "uninstall" => uninstall::demo(arg),
        "space" => space::demo(arg),
        "startup" => startup::demo(arg),
        "maintenance" => maintenance::demo(arg),
        "privacy" => privacy::demo(arg),
        "updates" => updates::demo(arg),
        // `review/<path of an app in a Trash folder>`: the leftovers review (read-only until confirmed).
        "review" => crate::review_window::show_bundle(PathBuf::from(format!("/{arg}"))),
        // `review-id/<bundle id>`: the review for an app that's no longer in the Trash.
        "review-id" => crate::review_window::show_id(&format!("{arg}\t{arg}")),
        _ => {}
    }
}

static GENERATION: AtomicU64 = AtomicU64::new(1);

/// The Mac as the cleaning engine sees it.
pub fn env() -> Result<Env, String> {
    Env::current_user().map_err(|e| crate::engine_text::text(&e.to_string()))
}

/// A fresh number for a page instance or a job, so results that arrive after
/// the page closed (or after a newer scan started) are dropped.
pub fn next_generation() -> u64 {
    GENERATION.fetch_add(1, Ordering::Relaxed)
}

/// Asks before quitting apps (names and bundles) to get at what they have in use.
fn confirm_quit(apps: &[(String, PathBuf)]) -> bool {
    let names: Vec<&str> = apps.iter().map(|(name, _)| name.as_str()).collect();
    let (title, list) = match names[..] {
        [] => return false,
        [name] => (trf("Quit {app}?", &[("app", name)]), String::new()),
        _ => (
            trn(names.len() as u64, "Quit {n} app?", "Quit {n} apps?"),
            format!("{}\n\n", names.join(", ")),
        ),
    };
    let detail = tr(
        "Kipimo then scans again and offers what was in use. An app with unsaved work asks you about it first.",
    );
    page::confirm(&title, &format!("{list}{detail}"), &tr("Quit"))
}

/// Why an engine left something alone, in a few words.
pub fn skip_text(r: &SkipReason) -> String {
    match r {
        SkipReason::InUse { app } => trf("In use by {app}", &[("app", app)]),
        SkipReason::Essential => tr("macOS relies on it"),
        SkipReason::KeepsData => tr("Holds more than a cache"),
        SkipReason::Excluded => tr("You chose never to clean it"),
        SkipReason::Own => tr("Kipimo's own"),
        SkipReason::Recent => tr("Recent, kept"),
        SkipReason::Newest => tr("Newest copy, kept"),
        SkipReason::Shared { app } => trf("Also used by {app}", &[("app", app)]),
        SkipReason::Symlink => tr("A link, never followed"),
        SkipReason::OutsideHome => tr("Outside your home folder"),
        SkipReason::NeedsAdmin => tr("Needs an administrator"),
        SkipReason::AppManagement => {
            tr("macOS blocked it: allow Kipimo in Privacy & Security › App Management")
        }
        SkipReason::ReadOnly => tr("Read-only"),
        SkipReason::NotACandidate => tr("Not offered by the scan any more"),
        SkipReason::Missing => tr("Already gone"),
        SkipReason::ReportOnly => tr("Shown for information"),
        SkipReason::AppNotRemoved => tr("Kept because the app stayed"),
        SkipReason::Cancelled => tr("Cancelled"),
    }
}

/// One result row for a destructive action's report.
pub fn result_row(key: usize, r: &ItemResult) -> Row {
    let name = r
        .path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| r.path.display().to_string());
    let mut row = Row::new(key, name);
    row.subtitle = page::tilde(&r.path);
    row.value = format::bytes(r.bytes);
    match &r.outcome {
        ItemOutcome::Moved { .. } => {
            row.icon = Some(Icon::Symbol("checkmark.circle.fill", Tint::Green));
            row.badges.push(Badge::new(tr("In the Trash"), Tint::Green));
        }
        ItemOutcome::Skipped { reason } => {
            row.icon = Some(Icon::Symbol("minus.circle", Tint::Secondary));
            row.badges
                .push(Badge::new(skip_text(reason), Tint::Secondary));
            row.dim = true;
        }
        ItemOutcome::Failed { error } => {
            row.icon = Some(Icon::Symbol("xmark.octagon.fill", Tint::Red));
            row.badges.push(Badge::new(tr("Failed"), Tint::Red));
            row.subtitle = format!("{} · {}", row.subtitle, crate::engine_text::text(error));
        }
    }
    row
}

/// Result rows grouped under headers: moved, left in place, failed.
pub fn result_rows(results: &[ItemResult], first_key: usize) -> Vec<Row> {
    let mut rows = Vec::new();
    type Pick = fn(&ItemOutcome) -> bool;
    let groups: [(String, Pick); 3] = [
        (tr("Moved to the Trash"), |o| {
            matches!(o, ItemOutcome::Moved { .. })
        }),
        (tr("Left in place"), |o| {
            matches!(o, ItemOutcome::Skipped { .. })
        }),
        (tr("Couldn't move"), |o| {
            matches!(o, ItemOutcome::Failed { .. })
        }),
    ];
    let mut key = first_key;
    for (title, pick) in groups {
        let items: Vec<&ItemResult> = results.iter().filter(|r| pick(&r.outcome)).collect();
        if items.is_empty() {
            continue;
        }
        let mut h = Row::header(key, title);
        h.value = format::bytes(items.iter().map(|r| r.bytes).sum());
        rows.push(h);
        key += 1;
        for r in items {
            rows.push(result_row(key, r));
            key += 1;
        }
    }
    rows
}
