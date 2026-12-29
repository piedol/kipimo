//! The disk card. With more than one drive, its title becomes a row of tabs, one per drive.

use objc2_foundation::NSURL;

use super::build::{Bar, Card, warn_or};
use super::*;
use crate::actions::{self, Action};
use crate::recommend::nearly_full;
use crate::tools_window::Tab;

/// The drives the card can show.
#[derive(Clone, Default)]
pub(super) struct Drives {
    pub boot: Option<Volume>,
    pub others: Vec<Volume>,
}

impl Drives {
    /// Startup disk first.
    fn all(&self) -> Vec<&Volume> {
        self.boot.iter().chain(&self.others).collect()
    }

    /// The drive picked last, or the startup disk when that one isn't connected.
    fn shown(&self) -> Option<usize> {
        let picked = settings::get().shown_drive;
        let all = self.all();
        all.iter()
            .position(|v| Some(v.path.to_string_lossy().as_ref()) == picked.as_deref())
            .or((!all.is_empty()).then_some(0))
    }
}

const TABS_X: f64 = 8.0;
const TABS_W: f64 = HALF - 2.0 * TABS_X;
const TAB_H: f64 = 20.0;
const TAB_GAP: f64 = 2.0;
/// Tabs that fit; further drives go in a menu.
const MAX_TABS: usize = 3;
const MORE_W: f64 = 26.0;
const MIN_TAB: f64 = 26.0;

pub(super) struct DiskCard {
    card: Card,
    bar: Bar,
    tabs: Retained<NSView>,
    action: Retained<NSButton>,
    eject: Retained<NSButton>,
    /// The tabs now built: every drive's name and the one shown.
    built: RefCell<(Vec<String>, usize)>,
}

impl DiskCard {
    pub fn new(mtm: MainThreadMarker, parent: &NSView, frame: NSRect) -> DiskCard {
        let card = Card::new(mtm, parent, frame, "internaldrive", "Macintosh HD");
        card.accessory.setHidden(true);
        let bar = Bar::new(mtm, &card.root, rect(PAD, BAR_Y, HALF - PAD * 2.0, 4.0));
        let tabs = ui::flipped(mtm, rect(TABS_X, 8.0, TABS_W, TAB_H));
        card.root.addSubview(&tabs);
        let action = ui::text_button(mtm, "", Command::DriveAction);
        action.setControlSize(NSControlSize::Small);
        action.setBezelStyle(NSBezelStyle::Push);
        action.setFont(Some(&ui::font(11.0, Weight::Regular)));
        card.root.addSubview(&action);
        let eject = ui::icon_button(mtm, "eject.fill", &tr("Eject"), Command::EjectDrive);
        eject.setImage(ui::symbol("eject.fill", 11.0).as_deref());
        eject.setContentTintColor(Some(&white(0.7)));
        card.root.addSubview(&eject);
        DiskCard {
            card,
            bar,
            tabs,
            action,
            eject,
            built: RefCell::new((Vec::new(), 0)),
        }
    }

    pub fn render(&self, drives: &Drives) {
        let all = drives.all();
        let Some(shown) = drives.shown() else { return };
        let v = all[shown];
        self.render_tabs(&all, shown);
        self.card.title.setStringValue(&ns(&v.name));
        let (num, unit) = format::bytes_parts(v.available_important);
        self.card
            .set_value(&num, &trf("{unit} available", &[("unit", &unit)]));
        self.card
            .set_detail(&trf("of {size}", &[("size", &format::bytes(v.total))]));
        let low = if v.is_root {
            app::disk_low()
        } else {
            v.can_run_out && nearly_full(v.available_important, v.total)
        };
        let used = if v.total > 0 {
            v.used() as f64 / v.total as f64
        } else {
            0.0
        };
        self.bar.set(used, &warn_or(low, 0.85));
        self.render_buttons(v);

        let mut tip = vec![v.name.clone()];
        if v.purgeable > 0 {
            tip.push(trf(
                "{available} available, including {purgeable} macOS can purge when it needs room",
                &[
                    ("available", &format::bytes(v.available_important)),
                    ("purgeable", &format::bytes(v.purgeable)),
                ],
            ));
        }
        tip.push(trf(
            "{used} used of {total}",
            &[
                ("used", &format::bytes(v.used())),
                ("total", &format::bytes(v.total)),
            ],
        ));
        if let Some(t) = background::startup_trash_bytes().filter(|_| v.is_root) {
            tip.push(trf("Trash: {size}", &[("size", &format::bytes(t))]));
        }
        self.card.set_tip(&tip.join("\n"));
    }

    /// "Clean up" for the startup disk; "Scan" and an eject button for the others.
    fn render_buttons(&self, v: &Volume) {
        self.action.setTitle(&ns(&if v.is_root {
            tr("Clean up")
        } else {
            tr("Scan")
        }));
        // As wide as the title needs ("Aufräumen" is wider than "Clean up"), right-aligned.
        let w = (self.action.fittingSize().width + 8.0).ceil().max(60.0);
        let x = HALF - PAD - w + 5.0;
        self.action.setFrame(rect(x, CARD_H - PAD - 19.0, w, 24.0));
        let can_eject = v.kind == VolumeKind::External;
        self.eject.setHidden(!can_eject);
        self.eject
            .setFrame(rect(x - 22.0, CARD_H - PAD - 17.0, 20.0, 20.0));
        let end = if can_eject { x - 24.0 } else { x - 2.0 };
        self.card
            .detail
            .setFrame(rect(PAD, CARD_H - PAD - 13.0, end - PAD, 15.0));
    }

    fn render_tabs(&self, all: &[&Volume], shown: usize) {
        let several = all.len() > 1;
        self.card.icon.setHidden(several);
        self.card.title.setHidden(several);
        self.tabs.setHidden(!several);
        let names: Vec<String> = all.iter().map(|v| v.name.clone()).collect();
        if !several || *self.built.borrow() == (names.clone(), shown) {
            return;
        }
        let mtm = MainThreadMarker::from(&*self.tabs);
        for v in self.tabs.subviews().iter() {
            v.removeFromSuperview();
        }
        let (visible, more) = visible_tabs(all.len(), shown);
        let buttons: Vec<_> = visible
            .iter()
            .map(|&i| {
                let b = ui::text_button(mtm, &names[i], Command::ShowDrive(i as u8));
                b.setBordered(false);
                let weight = if i == shown {
                    Weight::Semibold
                } else {
                    Weight::Medium
                };
                b.setFont(Some(&ui::font(11.0, weight)));
                b.setContentTintColor(Some(&white(if i == shown { 0.95 } else { 0.6 })));
                b.setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByTruncatingTail);
                b.setToolTip(Some(&ns(&names[i])));
                b
            })
            .collect();
        let natural: Vec<f64> = buttons
            .iter()
            .map(|b| (ui::text_width(b) + 10.0).ceil())
            .collect();
        let gaps = (buttons.len() - 1) as f64 * TAB_GAP;
        let room = TABS_W - gaps - if more { MORE_W + TAB_GAP } else { 0.0 };
        let selected = visible.iter().position(|&i| i == shown).unwrap_or(0);
        let mut x = 0.0;
        for (i, w) in tab_widths(&natural, selected, room).into_iter().enumerate() {
            let frame = rect(x, 0.0, w, TAB_H);
            if i == selected {
                self.tabs
                    .addSubview(&ui::fill(mtm, frame, &white(0.16), 6.0));
            }
            buttons[i].setFrame(frame);
            self.tabs.addSubview(&buttons[i]);
            x += w + TAB_GAP;
        }
        if more {
            let title = format!("+{}", all.len() - visible.len());
            let b = ui::text_button(mtm, &title, Command::MoreDrives);
            b.setBordered(false);
            b.setFont(Some(&ui::font(11.0, Weight::Medium)));
            b.setContentTintColor(Some(&white(0.6)));
            b.setToolTip(Some(&ns(&tr("More drives"))));
            b.setFrame(rect(TABS_W - MORE_W, 0.0, MORE_W, TAB_H));
            self.tabs.addSubview(&b);
        }
        *self.built.borrow_mut() = (names, shown);
    }
}

/// Which of `n` drives get a tab (always the one shown), and whether others need the menu.
fn visible_tabs(n: usize, shown: usize) -> (Vec<usize>, bool) {
    if n <= MAX_TABS {
        return ((0..n).collect(), false);
    }
    let mut v: Vec<usize> = (0..MAX_TABS - 1).collect();
    if !v.contains(&shown) {
        v.pop();
        v.push(shown);
    }
    (v, true)
}

/// Every tab at its natural width when they fit; otherwise the selected one comes first and
/// the rest share what is left.
fn tab_widths(natural: &[f64], selected: usize, room: f64) -> Vec<f64> {
    if natural.iter().sum::<f64>() <= room {
        return natural.to_vec();
    }
    let others = (natural.len() - 1).max(1) as f64;
    let first = natural[selected].min(room - others * MIN_TAB);
    let share = (room - first) / others;
    (0..natural.len())
        .map(|i| if i == selected { first } else { share })
        .collect()
}

/// The drives other than the startup disk that can run out of room, as last read.
pub fn other_drives() -> Vec<crate::recommend::Drive> {
    LAST_DRIVES.with(|d| {
        let others = &d.borrow().others;
        others
            .iter()
            .filter(|v| v.can_run_out)
            .map(|v| crate::recommend::Drive {
                name: v.name.clone(),
                path: v.path.clone(),
                available: v.available_important,
                total: v.total,
            })
            .collect()
    })
}

/// The drive on show.
fn shown_volume() -> Option<Volume> {
    with_state(|s| {
        let d = &s.slow.drives;
        d.shown().map(|i| d.all()[i].clone())
    })
    .flatten()
}

/// A drive's tab, or its line in the "+N" menu.
pub fn show_drive(i: usize) {
    let path = with_state(|s| {
        let d = &s.slow.drives;
        d.all()
            .get(i)
            .map(|v| v.path.to_string_lossy().into_owned())
    })
    .flatten();
    if path.is_some() {
        settings::update(|s| s.shown_drive = path);
        render::render_static();
    }
}

/// The "+N" tab: the drives without a tab of their own.
pub fn more_drives() {
    let Some((view, names, shown)) = with_state(|s| {
        let d = &s.slow.drives;
        let names: Vec<String> = d.all().iter().map(|v| v.name.clone()).collect();
        Some((s.views.disk.tabs.clone(), names, d.shown()?))
    })
    .flatten() else {
        return;
    };
    let mtm = util::mtm();
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    let (visible, _) = visible_tabs(names.len(), shown);
    for (i, name) in names.iter().enumerate() {
        if !visible.contains(&i) {
            menu.addItem(&menu_item(mtm, name, Command::ShowDrive(i as u8), ""));
        }
    }
    pop_up(&menu, &view, NSPoint::new(TABS_W - MORE_W, TAB_H + 4.0));
}

/// The card's button.
pub fn drive_action() {
    match shown_volume() {
        Some(v) if !v.is_root => actions::run(Action::ScanFolder(v.path)),
        _ => actions::run(Action::OpenTools(Tab::Clean)),
    }
}

/// Eject the drive on show, as Finder does. macOS refuses while something still uses it.
pub fn eject_drive() {
    let Some(v) = shown_volume().filter(|v| v.kind == VolumeKind::External) else {
        return;
    };
    util::background(move || {
        let url = NSURL::fileURLWithPath(&ns(&v.path.to_string_lossy()));
        let r = objc2_app_kit::NSWorkspace::sharedWorkspace()
            .unmountAndEjectDeviceAtURL_error(&url)
            .map_err(|e| e.localizedDescription().to_string());
        util::main_async(move || match r {
            Ok(()) => {
                drives_read(|d| d.others.retain(|o| o.path != v.path));
                refresh_slow();
            }
            Err(e) => {
                close();
                ui::activate();
                crate::page::inform(&trf("{drive} wasn't ejected", &[("drive", &v.name)]), &e);
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_shown_drive_always_has_a_tab() {
        assert_eq!(visible_tabs(2, 1), (vec![0, 1], false));
        assert_eq!(visible_tabs(3, 2), (vec![0, 1, 2], false));
        assert_eq!(visible_tabs(5, 0), (vec![0, 1], true));
        assert_eq!(visible_tabs(5, 4), (vec![0, 4], true));
    }

    #[test]
    fn tabs_fit_the_card() {
        assert_eq!(tab_widths(&[60.0, 50.0], 0, 146.0), [60.0, 50.0]);
        assert_eq!(tab_widths(&[90.0, 80.0], 1, 146.0), [66.0, 80.0]);
        let w = tab_widths(&[200.0, 80.0, 90.0], 0, 144.0);
        assert_eq!(w, [92.0, 26.0, 26.0]);
    }
}
