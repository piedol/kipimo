//! "Empty Trash…": lists what is in the Trash, asks, and erases exactly that list. The only
//! place in the app that deletes anything for good.

use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};

use kipimo_core::empty::{self, Emptied, Item};

use crate::i18n::{tr, trf, trn};
use crate::{background, format, page, trash_guard, ui, util};

static BUSY: AtomicBool = AtomicBool::new(false);

/// Asks, then empties the Trash in the background and says what happened (main thread). `done`
/// runs once something was erased.
pub fn ask(done: impl FnOnce() + Send + 'static) {
    if BUSY.swap(true, Ordering::AcqRel) {
        return;
    }
    util::background(move || {
        let size = background::measure_trash();
        let items = empty::contents(&empty::folders());
        on_main(move || {
            if !confirmed(&items, size) {
                BUSY.store(false, Ordering::Release);
                return;
            }
            // Closing the window or quitting waits for it.
            let guard = trash_guard::moving();
            util::background(move || {
                let r = empty::empty(&items);
                drop(guard);
                background::measure_trash();
                on_main(move || {
                    util::log(format!("Trash: erased {}, freed {}", r.removed, r.freed));
                    BUSY.store(false, Ordering::Release);
                    done();
                    report(&r);
                });
            });
        });
    });
}

/// On the main thread, outside its queue: a dialog opened from a block on the queue would hold
/// up everything else on it until answered.
fn on_main(f: impl FnOnce() + Send + 'static) {
    util::main_async(move || util::run_loop_after(0.0, f));
}

fn confirmed(items: &[Item], size: Option<u64>) -> bool {
    ui::activate();
    if background::trash_denied() {
        if page::ask(
            &tr("Kipimo can't read the Trash"),
            &tr("Turn on Full Disk Access for Kipimo, then try again."),
            &tr("Open Full Disk Access…"),
        ) {
            page::open_full_disk_access();
        }
        return false;
    }
    if items.is_empty() {
        page::inform(&tr("The Trash is empty"), "");
        return false;
    }
    let title = trn(
        items.len() as u64,
        "Permanently erase {n} item in the Trash?",
        "Permanently erase {n} items in the Trash?",
    );
    let detail = match size {
        Some(size) => trf(
            "They take {size}. You can't undo this.",
            &[("size", &format::bytes(size))],
        ),
        None => tr("You can't undo this."),
    };
    page::confirm(&title, &detail, &tr("Empty Trash"))
}

fn report(r: &Emptied) {
    ui::activate();
    let freed = trf("Freed {size}", &[("size", &format::bytes(r.freed))]);
    if r.kept.is_empty() {
        return page::inform(&tr("The Trash is empty"), &freed);
    }
    let name = |p: &Path| {
        p.file_name()
            .unwrap_or(p.as_os_str())
            .to_string_lossy()
            .into_owned()
    };
    let mut lines = vec![freed, String::new()];
    lines.extend(
        r.kept
            .iter()
            .take(5)
            .map(|(p, why)| format!("{}: {}", name(p), crate::engine_text::text(why))),
    );
    if r.kept.len() > 5 {
        lines.push("…".into());
    }
    page::inform(
        &trn(
            r.kept.len() as u64,
            "{n} item couldn't be erased",
            "{n} items couldn't be erased",
        ),
        &lines.join("\n"),
    );
}
