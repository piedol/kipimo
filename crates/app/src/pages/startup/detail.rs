//! The pane beside the list: what is selected and what can be done about it.

use super::*;

pub(super) fn detail() {
    let ignored = ignored_list();
    with(|st| {
        st.commands_text.clear();
        widgets::set_text(&st.commands, "");
        widgets::set_text(&st.note, "");
        st.copy.setHidden(true);
        st.copy.setTitle(&crate::util::ns(&tr("Copy Commands")));
        for b in [
            &st.turn_off,
            &st.turn_on,
            &st.primary,
            &st.reinstall,
            &st.replace,
            &st.reveal,
            &st.ignore,
        ] {
            b.setHidden(true);
            b.setEnabled(true);
        }
        let set_ignore = |b: &NSButton, on: bool| {
            b.setTitle(&crate::util::ns(&ignore_title(on)));
            b.setHidden(false);
        };
        for (b, on) in [(&st.turn_off, false), (&st.turn_on, true)] {
            let (items, password) = to_switch(&st.selected_items(), on);
            b.setTitle(&crate::util::ns(&switch_title(on, password)));
            b.setHidden(items.is_empty());
            b.setEnabled(st.switched.is_none());
        }
        if st.selection.len() > 1 {
            return several(st);
        }
        match st.selected() {
            Some(Key::Item(i)) => {
                let Some(it) = st.items.get(i) else { return };
                widgets::set_text(&st.detail_title, &it.name);
                let mut lines = Vec::new();
                lines.push(if it.is_apple() {
                    trf("{kind} from Apple", &[("kind", &kind_text(it))])
                } else {
                    kind_text(it)
                });
                if let Some(o) = &it.owner {
                    lines.push(if o.installed {
                        trf("Belongs to {app}", &[("app", &o.name)])
                    } else {
                        trf(
                            "Belongs to {app} (no longer installed)",
                            &[("app", &o.name)],
                        )
                    });
                }
                if let Some(s) = &it.signature {
                    lines.push(trf(
                        "Signed: {signer}",
                        &[("signer", &engine_text::signer(s))],
                    ));
                }
                if let Some(p) = &it.program {
                    lines.push(trf("Runs {path}", &[("path", &page::tilde(p))]));
                }
                if let Some(p) = &it.plist_path {
                    lines.push(trf("Defined in {path}", &[("path", &page::tilde(p))]));
                }
                let state = state_text(it);
                if !state.is_empty() {
                    lines.push(trf("Now: {state}", &[("state", &state)]));
                }
                for f in &it.flags {
                    lines.push(format!("• {}", engine_text::flag(*f)));
                }
                let ig = ignore::item_ignored(it, &ignored);
                if ig {
                    lines.push(String::new());
                    lines.push(tr(
                        "Ignored: it doesn't count as needing a look until something about it changes.",
                    ));
                }
                widgets::set_text(&st.detail_text, &lines.join("\n"));
                st.reveal
                    .setHidden(it.plist_path.is_none() && it.program.is_none());
                let system = matches!(
                    (it.kind, it.scope),
                    (
                        ItemKind::LaunchAgent | ItemKind::LaunchDaemon,
                        Scope::System
                    )
                );
                let action = match (it.kind, it.scope) {
                    _ if it.is_leftover_entry() => Some(tr("Remove Leftover Entries")),
                    (ItemKind::LaunchAgent, Scope::User) => Some(tr("Disable and Move to Trash…")),
                    (ItemKind::LaunchAgent | ItemKind::LaunchDaemon, Scope::System) => {
                        Some(tr("Remove with Password…"))
                    }
                    (
                        ItemKind::LoginItem | ItemKind::BackgroundItem | ItemKind::SystemExtension,
                        _,
                    ) => Some(tr("Open Login Items Settings")),
                    (ItemKind::KernelExtension, _) | (ItemKind::LaunchDaemon, Scope::User) => None,
                };
                if let Some(a) = action {
                    st.primary.setTitle(&crate::util::ns(&a));
                    st.primary.setHidden(false);
                }
                // System-wide: the commands the password buttons run, in full.
                if system && let Some(ActionOutcome::NeedsAdmin { remove }) = plan(it) {
                    let text = admin_text(it, &remove);
                    st.commands_text = text.clone();
                    widgets::set_text(&st.commands, &text);
                    st.copy.setHidden(false);
                }
                if let Some((_, note)) = st.item_notes.iter().find(|(id, _)| *id == it.id) {
                    widgets::set_text(&st.note, note);
                }
                if it.needs_attention() {
                    set_ignore(&st.ignore, ig);
                }
            }
            Some(Key::Broken(i)) | Some(Key::Unsigned(i)) => {
                let broken = matches!(st.selected(), Some(Key::Broken(_)));
                let Some(a) = selected_app(st, i) else { return };
                widgets::set_text(&st.detail_title, &a.name);
                let ig = ignore::app_ignored(&a, &ignored);
                let mut text = if broken {
                    format!(
                        "{}\n\n{}",
                        engine_text::app_check_reason(&a),
                        tr(
                            "Its code signature no longer matches its files, so macOS may refuse to open it or its updates may fail. Reinstalling it from its developer or the App Store fixes this. Kipimo doesn't re-sign apps: that would replace the developer's signature with one made on this Mac."
                        )
                    )
                } else {
                    format!(
                        "{}\n\n{}",
                        engine_text::signer(&a.signature),
                        tr("Unsigned apps are allowed but nobody vouches for them.")
                    )
                };
                if let Some(v) = &a.version {
                    text = format!("{}\n{text}", trf("Version {version}", &[("version", v)]));
                }
                if ig {
                    text = format!(
                        "{text}\n\n{}",
                        tr("Ignored: it doesn't count until it is updated or reinstalled.")
                    );
                }
                widgets::set_text(&st.detail_text, &text);
                st.reveal.setHidden(false);
                set_ignore(&st.ignore, ig);
                if broken {
                    st.reinstall.setHidden(false);
                    let route = st.route.as_ref().filter(|r| r.path == a.path);
                    let can_replace =
                        route.is_some_and(|r| r.route.archive_url().is_some() && r.copy.is_ok());
                    st.replace.setHidden(!can_replace);
                    let busy = st.replacing.is_some();
                    st.reinstall.setEnabled(!busy);
                    st.replace.setEnabled(!busy);
                    let hint = route.map(|r| route_hint(&r.route, r.copy.as_ref().err()));
                    let note = st
                        .notes
                        .iter()
                        .find(|(p, _)| *p == a.path)
                        .map(|(_, n)| n.clone())
                        .or(hint)
                        .unwrap_or_default();
                    widgets::set_text(&st.note, &note);
                }
            }
            _ => {
                widgets::set_text(&st.detail_title, "");
                widgets::set_text(
                    &st.detail_text,
                    &tr("Select an item to see where it comes from."),
                );
            }
        }
    });
    layout();
}

pub(super) fn ignore_title(ignored: bool) -> String {
    if ignored {
        tr("Stop Ignoring")
    } else {
        tr("Ignore")
    }
}

/// Several rows are selected: their names, and what can be done to all of them.
fn several(st: &mut State) {
    let items = st.selected_items();
    let n = st.selection.len() as u64;
    let title = trn(n, "{n} item selected", "{n} items selected");
    let names: Vec<&str> = items.iter().take(15).map(|i| i.name.as_str()).collect();
    let mut text = names.join("\n");
    if items.len() > names.len() {
        text.push_str("\n…");
    }
    let elsewhere = items
        .iter()
        .any(|i| kipimo_startup::switchable(i, is_off(i)).is_none());
    let notes = st.item_notes.iter();
    let mut note: Vec<String> = notes
        .filter_map(|(id, note)| {
            let item = items.iter().find(|i| i.id == *id)?;
            Some(format!("{}: {note}", item.name))
        })
        .collect();
    if elsewhere {
        note.push(tr(
            "macOS lets you turn off login items, background items and extensions only in System Settings.",
        ));
    }
    widgets::set_text(&st.detail_title, &title);
    widgets::set_text(&st.detail_text, &text);
    widgets::set_text(&st.note, &note.join("\n"));
}

/// One line under the buttons saying what Reinstall… will do.
pub(super) fn route_hint(route: &Route, no_replace: Option<&String>) -> String {
    match route {
        Route::AppStore { .. } => tr("From the App Store."),
        Route::Download {
            url,
            version,
            source,
            archive,
        } => {
            let (source, from) = (engine_text::source_label(source), host(url));
            let mut s = match version {
                Some(v) => trf(
                    "Its {source} feed offers version {version} from {host}.",
                    &[("source", &source), ("version", v), ("host", &from)],
                ),
                None => trf(
                    "Its {source} feed offers version from {host}.",
                    &[("source", &source), ("host", &from)],
                ),
            };
            if *archive && let Some(why) = no_replace.filter(|w| !w.is_empty()) {
                s = format!(
                    "{s} {}",
                    trf(
                        "Kipimo can't replace this copy itself: {reason}.",
                        &[("reason", why)]
                    )
                );
            }
            s
        }
        Route::Website { url } => trf("Its developer's site: {host}.", &[("host", &host(url))]),
        Route::Finder => String::new(),
    }
}

/// Stacks the pane's visible controls under its text.
pub(super) fn layout() {
    with(|st| {
        let dw = st.detail_w;
        let mut y = 26.0;
        let fit = |c: &NSTextField, y: f64| {
            let h = crate::ui::text_height(c, dw).ceil();
            c.setFrame(rect(0.0, y, dw, h));
            h
        };
        y += fit(&st.detail_text, y) + 10.0;
        for b in [
            &st.turn_off,
            &st.turn_on,
            &st.primary,
            &st.reinstall,
            &st.replace,
            &st.reveal,
            &st.ignore,
        ] {
            if !b.isHidden() {
                b.setFrame(rect(-6.0, y, dw + 12.0, 30.0));
                y += 32.0;
            }
        }
        if !st.note.stringValue().to_string().is_empty() {
            y += 4.0;
            y += fit(&st.note, y) + 8.0;
        } else {
            st.note.setFrame(rect(0.0, y, dw, 0.0));
        }
        if !st.commands.stringValue().to_string().is_empty() {
            y += 4.0;
            y += fit(&st.commands, y) + 4.0;
        } else {
            st.commands.setFrame(rect(0.0, y, dw, 0.0));
        }
        st.copy.setFrame(rect(-6.0, y, dw + 12.0, 30.0));
    });
}

pub(super) fn primary() {
    let Some(item) = with(|st| match st.selected() {
        Some(Key::Item(i)) => st.items.get(i).cloned(),
        _ => None,
    })
    .flatten() else {
        return;
    };
    match (item.kind, item.scope) {
        (ItemKind::LaunchAgent, Scope::User) => {
            if !page::confirm(
                &trf("Disable {item}?", &[("item", &item.name)]),
                &tr(
                    "Kipimo stops it now and moves its launch agent file to the Trash, so it won't start at login. To undo, use Put Back in Finder: it starts again at your next login.",
                ),
                &tr("Disable"),
            ) {
                return;
            }
            with(|st| {
                widgets::set_text(&st.commands, &tr("Disabling…"));
                st.primary.setEnabled(false);
            });
            layout();
            // SMJobRemove can block for a while; keep it off the main thread.
            page::spawn(
                Priority::User,
                move || {
                    let _moving = crate::trash_guard::moving();
                    kipimo_startup::disable_items(std::slice::from_ref(&item))
                },
                move |r| post(handle, Msg::Disabled(r.unwrap_or_default())),
            );
        }
        (ItemKind::LaunchAgent | ItemKind::LaunchDaemon, Scope::System) => remove_with_password(),
        _ if item.is_leftover_entry() => remove_leftovers(),
        _ => {
            let _ = kipimo_startup::open_settings(kipimo_startup::LOGIN_ITEMS_SETTINGS_URL);
        }
    }
}

/// The commands behind the password buttons, for the pane and Copy Commands.
pub(super) fn admin_text(item: &StartupItem, remove: &[String]) -> String {
    let mut text =
        tr("The password buttons run these commands. You can also run them in Terminal.");
    let on = is_off(item);
    if kipimo_startup::switchable(item, on) == Some(Switch::Password) {
        let title = if on {
            tr("To turn it on:")
        } else {
            tr("To turn it off (reversible):")
        };
        let commands = kipimo_startup::switch_commands(item, on).join("\n");
        text.push_str(&format!("\n\n{title}\n{commands}"));
    }
    let title = tr("To remove it (files go to your Trash):");
    text.push_str(&format!("\n\n{title}\n{}\n", remove.join("\n")));
    text
}

pub(super) fn show_outcome(results: &[ActionResult]) {
    let Some(r) = results.first() else { return };
    with(|st| match &r.outcome {
        // Asked for only through `remove_with_password`.
        ActionOutcome::NeedsAdmin { .. } => {}
        ActionOutcome::Disabled { .. } => widgets::set_text(
            &st.commands,
            &trf(
                "{item} is off and its file is in the Trash. Put Back in Finder restores it; it then starts again at your next login.",
                &[("item", &r.name)],
            ),
        ),
        ActionOutcome::OpenSettings { hint, .. } => {
            widgets::set_text(&st.commands, &engine_text::text(hint))
        }
        ActionOutcome::Skipped { reason } => {
            widgets::set_text(&st.commands, &engine_text::text(reason))
        }
        ActionOutcome::Failed { error } => widgets::set_text(
            &st.commands,
            &trf(
                "Couldn't disable it: {error}",
                &[("error", &engine_text::text(error))],
            ),
        ),
    });
    layout();
}
