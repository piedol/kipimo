//! What the list shows for each startup item and app.

use super::*;

/// The group an item is listed in, in display order.
pub(super) fn section(item: &StartupItem) -> usize {
    match (item.kind, item.scope) {
        (ItemKind::LoginItem, _) => 0,
        (ItemKind::BackgroundItem, _) => 1,
        (ItemKind::LaunchAgent, Scope::User) => 2,
        (ItemKind::LaunchAgent, Scope::System) => 3,
        (ItemKind::LaunchDaemon, _) => 4,
        (ItemKind::SystemExtension, _) => 5,
        (ItemKind::KernelExtension, _) => 6,
    }
}

pub(super) fn section_title(section: usize) -> String {
    match section {
        0 => tr("Open at login"),
        1 => tr("Allowed in the background"),
        2 => tr("Your launch agents"),
        3 => tr("Launch agents for all users"),
        4 => tr("Launch daemons"),
        5 => tr("System extensions"),
        _ => tr("Kernel extensions"),
    }
}

pub(super) fn symbol(item: &StartupItem) -> &'static str {
    match item.kind {
        ItemKind::LoginItem => "person.crop.circle",
        ItemKind::BackgroundItem => "rectangle.stack",
        ItemKind::LaunchAgent => "gearshape",
        ItemKind::LaunchDaemon => "gearshape.2",
        ItemKind::SystemExtension => "puzzlepiece.extension",
        ItemKind::KernelExtension => "cpu",
    }
}

pub(super) fn flag_badge(f: Flag, quiet: bool) -> Badge {
    let text = match f {
        Flag::Unsigned => tr("Unsigned"),
        Flag::AdHocSigned => tr("Ad-hoc signed"),
        Flag::InvalidSignature => tr("Invalid signature"),
        Flag::UntrustedCertificate => tr("Untrusted certificate"),
        Flag::ProgramMissing => tr("Program missing"),
        Flag::OwnerAppMissing => tr("Orphaned"),
        Flag::RunsScript => tr("Runs a script"),
        Flag::ScriptMissing => tr("Script missing"),
        Flag::MalformedPlist => tr("Broken plist"),
    };
    let tint = match f.severity() {
        _ if quiet => Tint::Secondary,
        Severity::Info => Tint::Secondary,
        _ if matches!(f, Flag::InvalidSignature | Flag::UntrustedCertificate) => Tint::Red,
        _ => Tint::Orange,
    };
    Badge::new(text, tint)
}

pub(super) fn ignored_badge() -> Badge {
    Badge::new(tr("Ignored"), Tint::Secondary)
}

pub(super) fn state_text(item: &StartupItem) -> String {
    let s = &item.state;
    if s.pid.is_some() {
        tr("Running")
    } else if s.enabled == Some(false) || s.launchd_override_disabled == Some(true) {
        tr("Off")
    } else if s.loaded == Some(true) {
        tr("Loaded")
    } else {
        String::new()
    }
}

pub(super) fn app_row(a: &AppCheck, broken: bool, ignored: bool) -> Row {
    let mut r = Row::new(0, &a.name);
    r.icon = Some(Icon::File(a.path.clone()));
    r.subtitle = if broken {
        engine_text::app_check_reason(a)
    } else {
        engine_text::signer(&a.signature)
    };
    if ignored {
        r.badges.push(ignored_badge());
        r.dim = true;
    }
    r.badges.push(match (broken, ignored) {
        (true, false) => Badge::new(tr("Broken signature"), Tint::Red),
        (true, true) => Badge::new(tr("Broken signature"), Tint::Secondary),
        (false, false) => Badge::new(tr("Unsigned"), Tint::Orange),
        (false, true) => Badge::new(tr("Unsigned"), Tint::Secondary),
    });
    r
}

/// The header's summary of the last scan or check, leaving ignored entries out of the counts.
pub(super) fn status_line(st: &State, ignored: &[String]) -> String {
    if let Some(e) = &st.error {
        return e.clone();
    }
    match (st.last, &st.repair) {
        (Last::Repair, Some(rep)) => {
            let broken = rep
                .broken
                .iter()
                .filter(|a| !ignore::app_ignored(a, ignored))
                .count();
            let unsigned = rep
                .unsigned
                .iter()
                .filter(|a| !ignore::app_ignored(a, ignored))
                .count();
            let skipped = rep.broken.len() + rep.unsigned.len() - broken - unsigned;
            let mut parts = vec![fill(
                &trn(
                    rep.checked as u64,
                    "{n} app checked: {broken} broken, {unsigned} unsigned",
                    "{n} apps checked: {broken} broken, {unsigned} unsigned",
                ),
                &[
                    ("broken", &crate::format::count(broken as u64)),
                    ("unsigned", &crate::format::count(unsigned as u64)),
                ],
            )];
            if skipped > 0 {
                parts.push(trf(
                    "{n} ignored",
                    &[("n", &crate::format::count(skipped as u64))],
                ));
            }
            parts.join(" · ")
        }
        _ => {
            let Some(ms) = st.scan_ms else {
                return String::new();
            };
            let flagged = st.items.iter().filter(|i| i.needs_attention()).count();
            let skipped = st
                .items
                .iter()
                .filter(|i| ignore::item_ignored(i, ignored))
                .count();
            let mut parts = vec![
                trn(st.items.len() as u64, "{n} item", "{n} items"),
                trn(
                    (flagged - skipped) as u64,
                    "{n} needs a look",
                    "{n} need a look",
                ),
            ];
            if skipped > 0 {
                parts.push(trf(
                    "{n} ignored",
                    &[("n", &crate::format::count(skipped as u64))],
                ));
            }
            parts.push(trf(
                "{seconds} s",
                &[("seconds", &crate::format::decimal(ms as f64 / 1000.0, 1))],
            ));
            parts.join(" · ")
        }
    }
}

pub(super) fn kind_text(it: &StartupItem) -> String {
    match (it.kind, it.scope) {
        (ItemKind::LoginItem, _) => tr("Opens when you log in"),
        (ItemKind::BackgroundItem, _) => tr("Runs in the background"),
        (ItemKind::LaunchAgent, Scope::User) => tr("Launch agent for your account"),
        (ItemKind::LaunchAgent, Scope::System) => tr("Launch agent for every user"),
        (ItemKind::LaunchDaemon, _) => tr("Launch daemon (runs as root)"),
        (ItemKind::SystemExtension, _) => tr("System extension"),
        (ItemKind::KernelExtension, _) => tr("Kernel extension"),
    }
}
