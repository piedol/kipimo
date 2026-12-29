//! Things a button, a recommendation or a notification click can do. Each has
//! a string key so it can ride in a notification's `userInfo`.

use std::path::PathBuf;

use objc2_app_kit::NSWorkspace;
use objc2_foundation::NSURL;

use crate::tools_window::Tab;
use crate::util::{self, ns};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Action {
    OpenPanel,
    OpenTools(Tab),
    /// Open Space and scan this folder.
    ScanFolder(PathBuf),
    OpenSettings,
    /// Empty the Trash, after asking.
    EmptyTrash,
    Reveal(PathBuf),
    OpenUrl(String),
    /// Review what an app moved to the Trash left behind, by its bundle ID.
    ReviewLeftovers(String),
    /// Check for a new Kipimo and offer to install it.
    UpdateKipimo,
    /// Offer to quit the app that has been busy for long.
    QuitBusyApp,
}

impl Action {
    pub fn key(&self) -> String {
        match self {
            Action::OpenPanel => "panel".into(),
            Action::OpenTools(t) => format!("tools:{}", t.key()),
            Action::ScanFolder(p) => format!("scan:{}", p.display()),
            Action::OpenSettings => "settings".into(),
            Action::EmptyTrash => "trash".into(),
            Action::Reveal(p) => format!("reveal:{}", p.display()),
            Action::OpenUrl(u) => format!("url:{u}"),
            Action::ReviewLeftovers(id) => format!("leftovers:{id}"),
            Action::UpdateKipimo => "update".into(),
            Action::QuitBusyApp => "quit-busy".into(),
        }
    }

    pub fn parse(s: &str) -> Option<Action> {
        let (head, rest) = s.split_once(':').unwrap_or((s, ""));
        Some(match head {
            "panel" => Action::OpenPanel,
            "tools" => Action::OpenTools(Tab::from_key(rest)?),
            "settings" => Action::OpenSettings,
            "trash" => Action::EmptyTrash,
            "scan" if !rest.is_empty() => Action::ScanFolder(PathBuf::from(rest)),
            "reveal" if !rest.is_empty() => Action::Reveal(PathBuf::from(rest)),
            "url" if !rest.is_empty() => Action::OpenUrl(rest.to_string()),
            "leftovers" if !rest.is_empty() => Action::ReviewLeftovers(rest.to_string()),
            "update" => Action::UpdateKipimo,
            "quit-busy" => Action::QuitBusyApp,
            _ => return None,
        })
    }
}

/// Perform an action (main thread).
pub fn run(a: Action) {
    util::log(format!("action {}", a.key()));
    match a {
        Action::OpenPanel => crate::panel::open(),
        Action::OpenTools(t) => {
            crate::panel::close();
            crate::tools_window::show(t);
        }
        Action::ScanFolder(p) => {
            crate::panel::close();
            let folder = p.to_string_lossy();
            let folder = folder.trim_start_matches('/');
            crate::tools_window::show_path(&format!("{}/{folder}", Tab::Space.key()));
        }
        Action::OpenSettings => {
            crate::panel::close();
            crate::settings_window::show();
        }
        Action::EmptyTrash => {
            crate::panel::close();
            crate::empty_trash::ask(|| {
                crate::background::feed_trash(crate::background::trash_bytes())
            });
        }
        Action::Reveal(p) => {
            crate::panel::close();
            let url = NSURL::fileURLWithPath(&ns(&p.to_string_lossy()));
            let urls = objc2_foundation::NSArray::from_retained_slice(&[url]);
            NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&urls);
        }
        Action::OpenUrl(u) => {
            if let Some(url) = NSURL::URLWithString(&ns(&u)) {
                NSWorkspace::sharedWorkspace().openURL(&url);
            }
        }
        Action::ReviewLeftovers(id) => crate::review_window::show(&id),
        Action::UpdateKipimo => crate::update_ui::notification_clicked(),
        Action::QuitBusyApp => {
            crate::panel::close();
            crate::busy::ask_to_quit();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_round_trip() {
        let all = [
            Action::OpenPanel,
            Action::OpenTools(Tab::Clean),
            Action::OpenTools(Tab::Updates),
            Action::ScanFolder(PathBuf::from("/Volumes/My Drive")),
            Action::OpenSettings,
            Action::EmptyTrash,
            Action::Reveal(PathBuf::from("/Users/x/Library/Caches/com.zoom.us")),
            Action::OpenUrl("https://example.com/a:b".into()),
            Action::ReviewLeftovers("com.zoom.us".into()),
            Action::UpdateKipimo,
            Action::QuitBusyApp,
        ];
        for a in all {
            assert_eq!(Action::parse(&a.key()), Some(a.clone()), "{a:?}");
        }
        assert_eq!(Action::parse("tools:nope"), None);
        assert_eq!(Action::parse("reveal:"), None);
        assert_eq!(Action::parse("bogus"), None);
    }
}
