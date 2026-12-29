//! Tasks that rebuild or reset something macOS keeps. Each helps with one kind of trouble and
//! is of no use as a habit, so each says what it is for.

use std::process::Command;

use kipimo_startup::AdminError;

use crate::i18n::tr;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Task {
    Dns,
    Spotlight,
    OpenWith,
    Previews,
    Snapshots,
}

const LSREGISTER: &str = "/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister";

impl Task {
    pub const ALL: [Task; 5] = [
        Task::Dns,
        Task::Spotlight,
        Task::OpenWith,
        Task::Previews,
        Task::Snapshots,
    ];

    pub fn title(self) -> String {
        match self {
            Task::Dns => tr("Clear the DNS cache"),
            Task::Spotlight => tr("Rebuild the Spotlight index"),
            Task::OpenWith => tr("Rebuild the “Open With” menu"),
            Task::Previews => tr("Reset Quick Look previews"),
            Task::Snapshots => tr("Remove local Time Machine snapshots"),
        }
    }

    pub fn when(self) -> String {
        match self {
            Task::Dns => tr("When a website doesn't load here but does on other devices."),
            Task::Spotlight => {
                tr("When search misses files that exist. Search is incomplete until it is done.")
            }
            Task::OpenWith => tr("When it lists apps twice, or apps you removed."),
            Task::Previews => tr("When previews or thumbnails are blank or out of date."),
            Task::Snapshots => {
                tr("When space stays taken after deleting files. Backups on other disks stay.")
            }
        }
    }

    pub fn symbol(self) -> &'static str {
        match self {
            Task::Dns => "network",
            Task::Spotlight => "magnifyingglass",
            Task::OpenWith => "arrow.up.forward.app",
            Task::Previews => "eye",
            Task::Snapshots => "clock.arrow.circlepath",
        }
    }

    pub fn needs_password(self) -> bool {
        matches!(self, Task::Dns | Task::Spotlight)
    }

    /// The commands, each a program and its arguments.
    fn commands(self) -> &'static [&'static [&'static str]] {
        match self {
            Task::Dns => &[
                &["/usr/bin/dscacheutil", "-flushcache"],
                &["/usr/bin/killall", "-HUP", "mDNSResponder"],
            ],
            Task::Spotlight => &[&["/usr/bin/mdutil", "-E", "/", "/System/Volumes/Data"]],
            Task::OpenWith => &[
                &[LSREGISTER, "-gc"],
                &[LSREGISTER, "-r", "-f", "-all", "local,system,user"],
            ],
            Task::Previews => &[
                &["/usr/bin/qlmanage", "-r", "cache"],
                &["/usr/bin/qlmanage", "-r"],
            ],
            // All of them: more than any disk holds, at the highest urgency.
            Task::Snapshots => &[&[
                "/usr/bin/tmutil",
                "thinlocalsnapshots",
                "/",
                "999999999999999",
                "4",
            ]],
        }
    }

    /// Runs it (blocking); macOS asks for a password if it needs one.
    pub fn run(self) -> Result<(), AdminError> {
        if self.needs_password() {
            let commands = self.commands().iter().map(|c| c.join(" ")).collect();
            return kipimo_startup::run_with_password(&[commands]);
        }
        for command in self.commands() {
            let out = Command::new(command[0]).args(&command[1..]).output();
            let out = out.map_err(|e| AdminError::Failed(e.to_string()))?;
            if !out.status.success() {
                let error = String::from_utf8_lossy(&out.stderr).trim().to_owned();
                return Err(AdminError::Failed(error));
            }
        }
        Ok(())
    }
}

/// How many local Time Machine snapshots the startup disk has (blocking).
pub fn snapshots() -> usize {
    let mut tmutil = Command::new("/usr/bin/tmutil");
    let Ok(out) = tmutil.args(["listlocalsnapshots", "/"]).output() else {
        return 0;
    };
    time_machine_snapshots(&String::from_utf8_lossy(&out.stdout))
}

/// macOS lists the ones it makes for its own updates too, which nobody can remove.
fn time_machine_snapshots(list: &str) -> usize {
    let snapshot = |l: &&str| l.starts_with("com.apple.TimeMachine.");
    list.lines().filter(snapshot).count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_time_machines_snapshots_count() {
        let list = "Snapshots for disk /:
com.apple.TimeMachine.2026-12-28-101500.local
com.apple.TimeMachine.2026-12-29-101502.local
com.apple.os.update-0123456789ABCDEF
";
        assert_eq!(time_machine_snapshots(list), 2);
        assert_eq!(time_machine_snapshots("Snapshots for disk /:\n"), 0);
    }

    #[test]
    fn every_tool_exists() {
        for command in Task::ALL.iter().flat_map(|t| t.commands()) {
            assert!(std::path::Path::new(command[0]).exists(), "{}", command[0]);
        }
    }
}
