//! Turning launch agents and daemons off and on, leaving their files where they are:
//! `launchctl disable` and `enable` keep launchd's own list of what may start, and `bootout`
//! and `bootstrap` make it take effect now. Agents run in the user's own domain, so no
//! password is needed, even for the ones in `/Library/LaunchAgents` (they are switched for this
//! user only). Daemons need an administrator: one password prompt for all of them.

use std::path::Path;

use crate::actions::{AdminError, check_unchanged, run_with_password, shell_quote};
use crate::inventory::Roots;
use crate::launchd_state;
use crate::model::{BackgroundStatus, Flag, ItemKind, StartupItem};

/// What it takes to turn an item on or off here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Switch {
    /// Nothing more: it runs as the user.
    User,
    /// An administrator's password.
    Password,
}

/// Whether [`switch_items`] can turn this item on (or off). `None` for what only System Settings
/// manages: login and background items, extensions, and turning on what was turned off there.
pub fn switchable(item: &StartupItem, on: bool) -> Option<Switch> {
    if item.plist_path.is_none()
        || item.flags.contains(&Flag::MalformedPlist)
        || (on && item.state.background == BackgroundStatus::TurnedOff)
    {
        return None;
    }
    match item.kind {
        ItemKind::LaunchAgent => Some(Switch::User),
        ItemKind::LaunchDaemon => Some(Switch::Password),
        _ => None,
    }
}

/// The Terminal commands that turn an agent or daemon off or on.
pub fn switch_commands(item: &StartupItem, on: bool) -> Vec<String> {
    let sudo = match item.kind {
        ItemKind::LaunchDaemon => "sudo ",
        _ => "",
    };
    steps(item, on)
        .into_iter()
        .map(|args| {
            let args: Vec<String> = args.iter().map(|a| shell_quote(a)).collect();
            format!("{sudo}launchctl {}", args.join(" "))
        })
        .collect()
}

/// launchctl's arguments, step by step.
fn steps(item: &StartupItem, on: bool) -> Vec<Vec<String>> {
    let domain = match item.kind {
        ItemKind::LaunchDaemon => "system".to_owned(),
        // SAFETY: getuid never fails.
        _ => format!("gui/{}", unsafe { libc::getuid() }),
    };
    let service = format!("{domain}/{}", item.label);
    let mut steps = vec![vec![
        if on { "enable" } else { "disable" }.into(),
        service.clone(),
    ]];
    match (on, item.state.loaded, &item.plist_path) {
        (false, Some(false), _) | (true, Some(true), _) => {}
        (false, ..) => steps.push(vec!["bootout".into(), service]),
        (true, _, Some(plist)) => steps.push(vec![
            "bootstrap".into(),
            domain,
            plist.to_string_lossy().into_owned(),
        ]),
        (true, _, None) => {}
    }
    steps
}

/// Turns the items off or on; the ones [`switchable`] says no to are left alone. Returns the
/// ids of those that failed, and why. Scan again afterwards to see where each one stands.
/// `Err` when the password prompt was closed or the daemons' commands failed; agents have been
/// switched by then.
pub fn switch_items(
    items: &[StartupItem],
    on: bool,
) -> (Vec<(String, String)>, Result<(), AdminError>) {
    switch_with(items, on, &Roots::system(), &launchctl, &run_with_password)
}

type AsRoot<'a> = dyn Fn(&[Vec<String>]) -> Result<(), AdminError> + 'a;

fn switch_with(
    items: &[StartupItem],
    on: bool,
    roots: &Roots,
    launchctl: &dyn Fn(&[String]) -> Result<(), String>,
    as_root: &AsRoot<'_>,
) -> (Vec<(String, String)>, Result<(), AdminError>) {
    let mut failed = Vec::new();
    let mut commands = Vec::new();
    for item in items {
        let Some(how) = switchable(item, on) else {
            continue;
        };
        let done = check_unchanged(item, roots).and_then(|()| match how {
            Switch::User => steps(item, on).iter().try_for_each(|args| launchctl(args)),
            Switch::Password => {
                commands.push(switch_commands(item, on));
                Ok(())
            }
        });
        if let Err(e) = done {
            failed.push((item.id.clone(), e));
        }
    }
    let root = if commands.is_empty() {
        Ok(())
    } else {
        as_root(&commands)
    };
    (failed, root)
}

/// Runs launchctl as the user. A service it was asked to stop or start that is already so
/// counts as done.
pub(crate) fn launchctl(args: &[String]) -> Result<(), String> {
    if kipimo_core::fake_root().is_some() {
        return Ok(());
    }
    let out = std::process::Command::new("/bin/launchctl")
        .args(args)
        .output()
        .map_err(|e| format!("can't run launchctl: {e}"))?;
    if out.status.success() {
        return Ok(());
    }
    let label = |path: &str| {
        plist::Value::from_file(Path::new(path))
            .ok()
            .and_then(|v| Some(v.as_dictionary()?.get("Label")?.as_string()?.to_owned()))
    };
    let settled = match args {
        [verb, service] if verb == "bootout" => service
            .rsplit_once('/')
            .is_some_and(|(_, l)| !launchd_state::user_job_loaded(l)),
        [verb, _, path] if verb == "bootstrap" => {
            label(path).is_some_and(|l| launchd_state::user_job_loaded(&l))
        }
        _ => false,
    };
    if settled {
        return Ok(());
    }
    let err = String::from_utf8_lossy(&out.stderr);
    Err(err.lines().next().unwrap_or("launchctl failed").to_owned())
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::model::{ItemState, Scope};
    use crate::testutil::TempDir;

    fn item(kind: ItemKind, dir: &Path, label: &str, loaded: bool) -> StartupItem {
        std::fs::create_dir_all(dir).unwrap();
        let plist = dir.join(format!("{label}.plist"));
        let text = format!(
            r#"<plist version="1.0"><dict><key>Label</key><string>{label}</string><key>Program</key><string>/usr/bin/true</string></dict></plist>"#
        );
        std::fs::write(&plist, text).unwrap();
        StartupItem {
            id: label.into(),
            kind,
            scope: Scope::System,
            label: label.into(),
            name: label.into(),
            plist_path: Some(plist),
            program: None,
            arguments: Vec::new(),
            script: None,
            owner: None,
            developer: None,
            state: ItemState {
                loaded: Some(loaded),
                ..ItemState::default()
            },
            signature: None,
            flags: Vec::new(),
            btm_identifier: None,
        }
    }

    #[test]
    fn daemons_share_one_password_and_agents_need_none() {
        let tmp = TempDir::new("switch");
        let roots = Roots::synthetic(tmp.path());
        let items = [
            item(
                ItemKind::LaunchDaemon,
                &roots.system_daemons,
                "com.a.one",
                true,
            ),
            item(
                ItemKind::LaunchAgent,
                &roots.system_agents,
                "com.a.agent",
                true,
            ),
            item(
                ItemKind::LaunchDaemon,
                &roots.system_daemons,
                "com.a.two",
                false,
            ),
        ];
        let ran = RefCell::new(Vec::new());
        let asked = RefCell::new(Vec::new());
        let run = |on| {
            switch_with(
                &items,
                on,
                &roots,
                &|args| {
                    ran.borrow_mut().push(args.join(" "));
                    Ok(())
                },
                &|commands| {
                    asked.borrow_mut().push(commands.concat().join("; "));
                    Ok(())
                },
            )
        };
        assert_eq!(run(false), (vec![], Ok(())));
        // SAFETY: getuid never fails.
        let gui = format!("gui/{}", unsafe { libc::getuid() });
        assert_eq!(
            *ran.borrow(),
            [
                format!("disable {gui}/com.a.agent"),
                format!("bootout {gui}/com.a.agent")
            ]
        );
        assert_eq!(
            *asked.borrow(),
            [
                "sudo launchctl disable system/com.a.one; sudo launchctl bootout system/com.a.one; \
              sudo launchctl disable system/com.a.two"
            ]
        );
        assert_eq!(run(true), (vec![], Ok(())));
        let plist = roots.system_daemons.join("com.a.two.plist");
        assert_eq!(
            asked.borrow()[1],
            format!(
                "sudo launchctl enable system/com.a.one; sudo launchctl enable system/com.a.two; \
                 sudo launchctl bootstrap system {}",
                shell_quote(&plist.to_string_lossy())
            )
        );
    }

    #[test]
    fn a_plist_that_moved_or_changed_is_left_alone() {
        let tmp = TempDir::new("switch-stale");
        let roots = Roots::synthetic(tmp.path());
        let elsewhere = item(
            ItemKind::LaunchAgent,
            &tmp.path().join("x"),
            "com.a.x",
            true,
        );
        let mut changed = item(ItemKind::LaunchAgent, &roots.user_agents, "com.a.y", true);
        changed.label = "com.a.before".into();
        let (failed, _) = switch_with(
            &[elsewhere, changed],
            false,
            &roots,
            &|_| panic!("nothing should run"),
            &|_| panic!("nor ask for a password"),
        );
        assert_eq!(failed.len(), 2);
    }

    #[test]
    fn what_system_settings_manages_stays_there() {
        let tmp = TempDir::new("switch-settings");
        let mut agent = item(ItemKind::LaunchAgent, tmp.path(), "com.a.z", false);
        agent.state.background = BackgroundStatus::TurnedOff;
        assert_eq!(switchable(&agent, true), None);
        assert_eq!(switchable(&agent, false), Some(Switch::User));
        agent.kind = ItemKind::LoginItem;
        assert_eq!(switchable(&agent, false), None);
    }

    /// Loads a real agent into launchd, turns it off and on. launchd accepts no plist from a
    /// volume that ignores ownership, as a RAM disk does, so this one is in the home folder.
    #[test]
    #[ignore = "changes launchd's state; macOS may announce a background item"]
    fn a_real_agent_goes_off_and_on() {
        let dir = crate::inventory::home_dir().join("Library/Caches/kipimo-switch-test");
        let roots = Roots::synthetic(&dir);
        let label = "top.piedol.kipimo.test.switch";
        let mut it = item(ItemKind::LaunchAgent, &roots.system_agents, label, false);
        let nobody = |_: &[Vec<String>]| panic!("no password needed");
        for on in [true, false, true, false] {
            let r = switch_with(std::slice::from_ref(&it), on, &roots, &launchctl, &nobody);
            assert_eq!(r, (vec![], Ok(())));
            assert_eq!(launchd_state::user_job_loaded(label), on);
            it.state.loaded = Some(on);
        }
        // Off for good would outlive the test.
        let service = steps(&it, true)[0].clone();
        assert_eq!(launchctl(&service), Ok(()));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
