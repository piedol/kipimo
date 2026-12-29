//! Every button and menu item carries a `Command` as its tag and sends
//! `command:` to the shared controller, which routes here.

use crate::recommend::Rest;
use crate::tools_window::Tab;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    TogglePanel,
    OpenTools(Tab),
    OpenSettings,
    EmptyTrash,
    /// The recommendation card's button.
    Recommendation,
    /// The recommendation card's "Later": a menu of how long.
    LaterMenu,
    HideRecommendation(Rest),
    /// The panel's gear.
    GearMenu,
    /// A drive's tab in the disk card, by position.
    ShowDrive(u8),
    /// The disk card's "+N" tab.
    MoreDrives,
    /// The disk card's button: clean up, or scan the drive on show.
    DriveAction,
    EjectDrive,
    ToggleLogin,
    /// Check for Updates…, Update to Kipimo X.Y.Z…, or the install under way.
    Update,
    /// A button in the update window or an update message (see `update_ui`).
    UpdateButton(u8),
    Quit,
    /// A Settings window control.
    Setting(u16),
}

impl Command {
    pub fn tag(self) -> isize {
        use Command::*;
        match self {
            TogglePanel => 1,
            OpenSettings => 2,
            EmptyTrash => 3,
            Recommendation => 4,
            LaterMenu => 5,
            HideRecommendation(r) => {
                13 + Rest::ALL.iter().position(|x| *x == r).unwrap_or(0) as isize
            }
            GearMenu => 6,
            ToggleLogin => 7,
            Update => 8,
            Quit => 9,
            MoreDrives => 10,
            DriveAction => 11,
            EjectDrive => 12,
            ShowDrive(i) => 30 + i.min(49) as isize,
            UpdateButton(b) => 20 + b.min(9) as isize,
            OpenTools(t) => 100 + t.index() as isize,
            Setting(i) => 1000 + i as isize,
        }
    }

    pub fn from_tag(tag: isize) -> Option<Command> {
        use Command::*;
        Some(match tag {
            1 => TogglePanel,
            2 => OpenSettings,
            3 => EmptyTrash,
            4 => Recommendation,
            5 => LaterMenu,
            13..=15 => HideRecommendation(Rest::ALL[(tag - 13) as usize]),
            6 => GearMenu,
            7 => ToggleLogin,
            8 => Update,
            9 => Quit,
            10 => MoreDrives,
            11 => DriveAction,
            12 => EjectDrive,
            30..=79 => ShowDrive((tag - 30) as u8),
            20..=29 => UpdateButton((tag - 20) as u8),
            100..=199 => OpenTools(*Tab::ALL.get((tag - 100) as usize)?),
            1000..=1999 => Setting((tag - 1000) as u16),
            _ => return None,
        })
    }
}

/// Route a command to the module that owns it.
pub fn run(cmd: Command) {
    crate::util::log(format!("command {cmd:?}"));
    crate::app::handle(cmd);
}

#[cfg(test)]
mod tests {
    use super::Command::*;
    use super::*;

    #[test]
    fn tags_round_trip() {
        let mut all = vec![
            TogglePanel,
            OpenSettings,
            EmptyTrash,
            Recommendation,
            LaterMenu,
            HideRecommendation(Rest::Day),
            HideRecommendation(Rest::Forever),
            GearMenu,
            MoreDrives,
            DriveAction,
            EjectDrive,
            ShowDrive(0),
            ShowDrive(7),
            ToggleLogin,
            Update,
            UpdateButton(0),
            UpdateButton(9),
            Quit,
            Setting(0),
            Setting(42),
        ];
        all.extend(Tab::ALL.iter().map(|&t| OpenTools(t)));
        for c in all {
            assert_eq!(Command::from_tag(c.tag()), Some(c), "{c:?}");
        }
        assert_eq!(Command::from_tag(0), None);
        assert_eq!(Command::from_tag(150), None);
    }
}
