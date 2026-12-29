//! Getting a sound copy of an app whose signature is broken: where it came from, and
//! downloading and swapping it in.

use super::*;
use crate::install::{self, IfOpen};
use crate::page::app_name;

/// Works out the reinstall route in the background. `online` lets the update check ask the
/// app's feed (when its cached answer is more than a day old); `act` opens the route after.
pub(super) fn find_route(path: PathBuf, online: bool, act: bool) {
    page::spawn(
        Priority::User,
        move || {
            let cancel = AtomicBool::new(false);
            let home = crate::pages::updates::discover_options().home;
            let app = kipimo_updates::read_app(&path, home.as_deref());
            let store_id = kipimo_updates::store_id(&path);
            let (route, checked) = match &app {
                Some(app) => {
                    let store_known =
                        matches!(app.source, UpdateSource::AppStore { .. }) && store_id.is_some();
                    let update = if app.source.is_known() && !store_known {
                        let opts = kipimo_updates::CheckOptions {
                            offline: !online,
                            ..crate::pages::updates::options(false)
                        };
                        kipimo_updates::check_updates(
                            std::slice::from_ref(app),
                            &opts,
                            |_| {},
                            &cancel,
                        )
                        .apps
                        .into_iter()
                        .next()
                    } else {
                        None
                    };
                    let checked =
                        online || update.is_none() || update.as_ref().is_some_and(|u| u.from_cache);
                    (
                        kipimo_updates::reinstall_route(app, update.as_ref(), store_id),
                        checked,
                    )
                }
                None => (Route::Finder, true),
            };
            // Only worth knowing when there is a download to swap in.
            let copy = if route.archive_url().is_some() {
                kipimo_startup::replaceable(&path).map_err(|e| engine_text::replace_error(&e))
            } else {
                Err(String::new())
            };
            Box::new(RouteInfo {
                path,
                route,
                copy,
                checked,
            })
        },
        move |r| {
            if let Ok(info) = r {
                post(handle, Msg::Routed(info, act));
            }
        },
    );
}

pub(super) fn routed(info: RouteInfo, act: bool) {
    let path = info.path.clone();
    let wanted = with(|st| {
        let still = matches!(st.selected(), Some(Key::Broken(i)) if selected_app(st, i).is_some_and(|a| a.path == path));
        if still || act {
            st.route = Some(info);
        }
        still
    })
    .unwrap_or(false);
    if act {
        open_route(&path);
    }
    if wanted {
        detail();
    }
}

pub(super) fn host(url: &str) -> String {
    url.split_once("://")
        .map(|(_, r)| r.split(['/', '?', '#']).next().unwrap_or(r))
        .unwrap_or(url)
        .to_string()
}

pub(super) fn set_note(path: &Path, text: String) {
    with(|st| {
        st.notes.retain(|(p, _)| p != path);
        st.notes.push((path.to_path_buf(), text));
    });
}

/// Reinstall…: open the route, after asking the feed when only the offline answer is known.
pub(super) fn reinstall() {
    let Some((path, ready)) = with(|st| {
        let Some(Key::Broken(i)) = st.selected() else {
            return None;
        };
        let path = selected_app(st, i)?.path;
        let ready = st
            .route
            .as_ref()
            .is_some_and(|r| r.path == path && r.checked);
        Some((path, ready))
    })
    .flatten() else {
        return;
    };
    if ready {
        open_route(&path);
    } else {
        set_note(&path, tr("Looking up where to get it…"));
        detail();
        find_route(path, true, true);
    }
}

pub(super) fn open_route(path: &Path) {
    let Some(route) = with(|st| {
        st.route
            .as_ref()
            .filter(|r| r.path == path)
            .map(|r| r.route.clone())
    })
    .flatten() else {
        return;
    };
    let name = app_name(path);
    let (open, note) = match &route {
        Route::AppStore { url: Some(u) } => (
            Some(u.clone()),
            trf(
                "Opened {app} in the App Store. If it shows Open rather than Get, move this copy to the Trash first, then download it again there.",
                &[("app", &name)],
            ),
        ),
        Route::AppStore { url: None } => (
            Some("file:///System/Applications/App%20Store.app/".into()),
            trf(
                "Opened the App Store. {app} is under your account's purchased apps; move this copy to the Trash first, then download it again there.",
                &[("app", &name)],
            ),
        ),
        Route::Download { url, source, .. } => (
            Some(url.clone()),
            trf(
                "Opened {app}'s download from {host} (found through its {source} feed). Replace this copy with the new one.",
                &[
                    ("app", &name),
                    ("host", &host(url)),
                    ("source", &engine_text::source_label(source)),
                ],
            ),
        ),
        Route::Website { url } => (
            Some(url.clone()),
            trf(
                "Opened {host}. Download a fresh copy of {app} from its developer and replace this one.",
                &[("host", &host(url)), ("app", &name)],
            ),
        ),
        Route::Finder => (
            None,
            trf(
                "Kipimo doesn't know where {app} comes from. Download a fresh copy from its developer and replace this one.",
                &[("app", &name)],
            ),
        ),
    };
    match open {
        Some(u) => crate::actions::run(crate::actions::Action::OpenUrl(u)),
        None => page::reveal(&[path.to_path_buf()]),
    }
    set_note(path, note);
    detail();
}

/// Download and Replace…: confirm, then download, verify and swap in the background.
pub(super) fn replace() {
    let Some((path, url, version, copy)) = with(|st| {
        if st.replacing.is_some() || st.repairing {
            return None;
        }
        let r = st.route.as_ref()?;
        let copy = r.copy.clone().ok()?;
        let (url, version) = match &r.route {
            Route::Download {
                url,
                version,
                archive: true,
                ..
            } => (url.clone(), version.clone()),
            _ => return None,
        };
        Some((r.path.clone(), url, version, copy))
    })
    .flatten() else {
        return;
    };
    let name = app_name(&path);
    let running = Helper::running_in(&path);
    if !running.is_empty() {
        page::inform(
            &trf("Quit {app} first", &[("app", &name)]),
            &trf(
                "{helpers} is running. Kipimo replaces an app only while it isn't.",
                &[("helpers", &Helper::names(&running))],
            ),
        );
        return;
    }
    let (from, team) = (host(&url), copy.team_id.clone());
    let explain = match &version {
        Some(v) => trf(
            "Kipimo downloads {app} {version} from {host}, checks that its signature is intact and that it is signed by the same developer as this copy (team {team}), then moves this copy to the Trash and puts the new one in its place. If a check fails, nothing changes. Put Back in Finder restores the old copy.",
            &[
                ("app", &name),
                ("version", v),
                ("host", &from),
                ("team", &team),
            ],
        ),
        None => trf(
            "Kipimo downloads {app} from {host}, checks that its signature is intact and that it is signed by the same developer as this copy (team {team}), then moves this copy to the Trash and puts the new one in its place. If a check fails, nothing changes. Put Back in Finder restores the old copy.",
            &[("app", &name), ("host", &from), ("team", &team)],
        ),
    };
    if !page::confirm(
        &trf("Replace {app} with a fresh copy?", &[("app", &name)]),
        &explain,
        &tr("Download and Replace"),
    ) {
        return;
    }
    let Some(cancel) = with(|st| {
        st.replace_cancel = Arc::new(AtomicBool::new(false));
        st.replacing = Some(path.clone());
        st.header
            .busy(true, &trf("Downloading {app}…", &[("app", &name)]));
        st.repair_bar.setDoubleValue(0.0);
        st.repair_bar.setHidden(false);
        st.replace_cancel.clone()
    }) else {
        return;
    };
    set_note(&path, trf("Downloading {app}…", &[("app", &name)]));
    detail();
    let p = path.clone();
    page::spawn(
        Priority::User,
        move || {
            install::install(&p, &url, IfOpen::Refuse, &cancel, |text, fraction| {
                post(handle, Msg::ReplaceProgress(p.clone(), text, fraction));
            })
        },
        move |r| {
            let r = r.unwrap_or_else(|e| {
                Err(ReplaceError::Failed {
                    error: e,
                    old_in_trash: None,
                })
            });
            post(handle, Msg::Replaced(path, r));
        },
    );
}

pub(super) fn replaced(path: PathBuf, r: Result<Replaced, ReplaceError>) {
    let name = app_name(&path);
    let blocked = matches!(r, Err(ReplaceError::Blocked(_)));
    let note = match &r {
        Ok(done) => match done.version.as_deref() {
            Some(v) => trf(
                "Replaced {app} with a fresh copy (version {version}). The damaged copy is in the Trash; Put Back in Finder restores it.",
                &[("app", &name), ("version", v)],
            ),
            None => trf(
                "Replaced {app} with a fresh copy. The damaged copy is in the Trash; Put Back in Finder restores it.",
                &[("app", &name)],
            ),
        },
        Err(ReplaceError::Blocked(_)) => trf(
            "macOS blocked moving {app}, so nothing changed. Allow Kipimo in System Settings › Privacy & Security › App Management, then try again.",
            &[("app", &name)],
        ),
        Err(e) => trf(
            "{app} wasn't replaced: {reason}",
            &[("app", &name), ("reason", &engine_text::replace_error(e))],
        ),
    };
    let ok = r.is_ok();
    // The window closed meanwhile (the download was cancelled): nothing to show.
    let Some(()) = with(|st| {
        if st.replacing.as_deref() == Some(path.as_path()) {
            st.replacing = None;
        }
        st.repair_bar.setHidden(true);
        if ok {
            // Fixed: it leaves the broken list (the next check re-reads it anyway).
            if let Some(rep) = st.repair.as_mut() {
                rep.broken.retain(|a| a.path != path);
            }
            st.route = None;
            st.selection.clear();
        }
    }) else {
        return;
    };
    set_note(&path, note.clone());
    refresh();
    if ok {
        // Startup items that came from the old copy may be flagged no longer.
        scan(false);
        page::inform(&trf("{app} was replaced", &[("app", &name)]), &note);
    } else if blocked {
        install::offer_app_management(&path);
    } else {
        page::inform(&trf("{app} wasn't replaced", &[("app", &name)]), &note);
    }
}
