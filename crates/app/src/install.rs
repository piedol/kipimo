//! Installing an app's own download over the copy on this Mac: a newer version (Updates) or a
//! fresh copy of a damaged one (Startup items). The engine checks the signature; this adds the
//! download, the version check, and quitting and reopening the app.

use std::path::Path;
use std::process::Command;
use std::sync::atomic::AtomicBool;

use kipimo_startup::{ReplaceError, Replaced};

use crate::i18n::{tr, trf};
use crate::{busy, engine_text, format, page};

/// What to do when the app is open once its new copy is ready.
#[derive(Clone, Copy, PartialEq)]
pub enum IfOpen {
    Refuse,
    QuitAndReopen,
}

/// Downloads `url`, checks it and swaps it in for the app at `path`. Blocks: run it in the
/// background. `progress` gets a line to show and how far the download is.
pub fn install(
    path: &Path,
    url: &str,
    if_open: IfOpen,
    cancel: &AtomicBool,
    mut progress: impl FnMut(String, Option<f64>),
) -> Result<Replaced, ReplaceError> {
    let failed = |error: String| ReplaceError::Failed {
        error,
        old_in_trash: None,
    };
    let name = page::app_name(path);
    // On the app's volume, so the new copy can be renamed into place.
    let work = kipimo_startup::WorkDir::for_app(path).map_err(failed)?;
    let file = work.path().join("download");
    let options = kipimo_updates::DownloadOptions::default();
    let mut last = None;
    kipimo_updates::download(url, &file, &options, cancel, |done, total| {
        // Every percent, or every 8 MB when the server doesn't say how much there is.
        let step = done * 100 / total.unwrap_or(800 << 20).max(1);
        if last.replace(step) == Some(step) {
            return;
        }
        let done_text = format::bytes(done);
        let text = match total {
            Some(total) => trf(
                "Downloading {app}… {done} of {total}",
                &[
                    ("app", &name),
                    ("done", &done_text),
                    ("total", &format::bytes(total)),
                ],
            ),
            None => trf(
                "Downloading {app}… {size}",
                &[("app", &name), ("size", &done_text)],
            ),
        };
        progress(text, total.map(|t| done as f64 / t.max(1) as f64));
    })
    .map_err(|e| {
        failed(trf(
            "The download didn't finish: {error}",
            &[("error", &engine_text::text(&e))],
        ))
    })?;
    progress(
        trf("Checking the new copy of {app}…", &[("app", &name)]),
        None,
    );
    // Keeps the process up for Finder's Put Back record of the old copy, and to reopen the app.
    let _moving = crate::trash_guard::moving();
    let stopped = std::cell::RefCell::new(None);
    // The last step before the swap: an app stays open while its new copy could still fail.
    let accept = |new: &Path| {
        let read = |p: &Path| kipimo_updates::read_app(p, None);
        if let (Some(new), Some(old)) = (read(new), read(path))
            && let Some(why) = kipimo_updates::unfit(&new, &old, &kipimo_updates::macos_version())
        {
            return Err(ReplaceError::BadDownload(why.into()));
        }
        if !busy::is_running(path) {
            return Ok(());
        }
        if if_open == IfOpen::Refuse {
            return Err(ReplaceError::NotReplaceable(trf(
                "{app} was opened during the download. Quit it and try again.",
                &[("app", &name)],
            )));
        }
        let now = busy::quit_and_wait(path);
        let gone = now.gone;
        *stopped.borrow_mut() = Some(now);
        if gone {
            return Ok(());
        }
        Err(ReplaceError::NotReplaceable(tr(
            "it is still open. Quit it and try again",
        )))
    };
    let r = kipimo_startup::replace_from_download(path, &file, &work, &accept);
    if let Some(stopped) = stopped.take() {
        for plist in &stopped.jobs {
            if let Err(e) = kipimo_startup::start_user_job(plist) {
                crate::util::log(format!("couldn't start {}: {e}", plist.display()));
            }
        }
        if stopped.reopen {
            open_app(path, false);
        }
    }
    r
}

/// Opens an app, in front or behind the one in use. `open` works from any thread.
pub fn open_app(path: &Path, front: bool) {
    let mut open = Command::new("/usr/bin/open");
    if !front {
        open.arg("-g");
    }
    let _ = open.arg(path).status();
}

/// macOS refused to move an app: offer the setting that allows it.
pub fn offer_app_management(path: &Path) {
    if page::ask(
        &trf(
            "macOS blocked moving {app}",
            &[("app", &page::app_name(path))],
        ),
        &tr(
            "Replacing some signed apps needs App Management permission. Turn on Kipimo in System Settings › Privacy & Security › App Management, then try again.",
        ),
        &tr("Open Settings"),
    ) {
        page::open_app_management();
    }
}
