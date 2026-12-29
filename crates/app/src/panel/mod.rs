//! The menu-bar panel: a borderless HUD panel anchored under the status item.
//! It samples every 1–2 s only while open; closing it stops the timer and
//! drops every sampler and view, so nothing is held while idle.
//!
//! Layout (360 pt wide): header, Protection, then Disk | Memory, Battery | CPU,
//! Network | Devices, Today's recommendation, and the footer.

use std::cell::RefCell;
use std::ptr::NonNull;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send, sel};
use objc2_app_kit::{
    NSBackingStoreType, NSBezelStyle, NSButton, NSColor, NSControlSize, NSEvent, NSEventMask,
    NSImageView, NSMenu, NSMenuItem, NSPanel, NSScreen, NSStatusWindowLevel, NSTextAlignment,
    NSTextField, NSView, NSWindowCollectionBehavior, NSWindowDelegate, NSWindowStyleMask,
};
use objc2_foundation::{NSNotification, NSObjectProtocol, NSPoint, NSRect, NSTimer};

use kipimo_sys::{BtDevice, Live, Monitor, PressureLevel, ThermalState, Volume, VolumeKind};

mod build;
mod disk;
mod render;

pub use disk::{drive_action, eject_drive, more_drives, other_drives, show_drive};

use build::Views;
use disk::Drives;
use render::{render_devices, render_live, render_static};

use crate::commands::Command;
use crate::i18n::{tr, trf, trn};
use crate::recommend::{Recommendation, Rest};
use crate::ui::{self, Weight, rect, white};
use crate::util::{self, ns};
use crate::{app, background, engine_text, format, settings};

const W: f64 = 360.0;
const PAD: f64 = 12.0;
const GAP: f64 = 8.0;
const HALF: f64 = (W - 2.0 * PAD - GAP) / 2.0;
const CARD_H: f64 = 102.0;
const PROTECTION_H: f64 = 50.0;
const REC_H: f64 = 66.0;
const HEADER_H: f64 = 46.0;
const FOOTER_H: f64 = 28.0;
const H: f64 = PAD
    + HEADER_H
    + GAP
    + PROTECTION_H
    + GAP
    + 3.0 * (CARD_H + GAP)
    + REC_H
    + 10.0
    + FOOTER_H
    + PAD;
const KEY_ESCAPE: u16 = 53;
const UNIT_Y: f64 = 39.0;
const BAR_Y: f64 = 62.0;

define_class!(
    // SAFETY: NSPanel subclass that only allows itself to become key (borderless
    // windows can't by default), so Escape reaches it.
    #[unsafe(super = NSPanel)]
    #[thread_kind = MainThreadOnly]
    #[name = "KipimoPanel"]
    struct KeyPanel;

    impl KeyPanel {
        #[unsafe(method(canBecomeKeyWindow))]
        fn can_become_key(&self) -> bool {
            true
        }
    }
);

define_class!(
    // SAFETY: NSObject subclass acting as the panel's delegate; no Drop impl.
    #[unsafe(super = objc2_foundation::NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "KipimoPanelDelegate"]
    struct PanelDelegate;

    unsafe impl NSObjectProtocol for PanelDelegate {}

    unsafe impl NSWindowDelegate for PanelDelegate {
        #[unsafe(method(windowDidResignKey:))]
        fn did_resign_key(&self, _n: &NSNotification) {
            if !MENU_OPEN.with(|m| m.get()) {
                util::log("panel: resigned key");
                util::main_async(close);
            }
        }
    }
);

/// Values that change slowly, refreshed every few ticks.
#[derive(Clone, Default)]
struct Slow {
    drives: Drives,
    xprotect: Option<kipimo_sys::XProtect>,
}

struct State {
    views: Views,
    timer: Option<Retained<NSTimer>>,
    monitors: Vec<Retained<AnyObject>>,
    sampler: Arc<Mutex<Option<Monitor>>>,
    busy: Arc<AtomicBool>,
    ticks: u64,
    slow: Slow,
    recommendation: Option<Recommendation>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
    static MENU_OPEN: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static LAST_CLOSE: std::cell::Cell<Option<Instant>> = const { std::cell::Cell::new(None) };
    /// The last readings, shown the moment the panel opens while fresh ones are taken.
    static LAST_LIVE: RefCell<Option<(Live, Vec<BtDevice>)>> = const { RefCell::new(None) };
    /// The same for the drives.
    static LAST_DRIVES: RefCell<Drives> = RefCell::new(Drives::default());
}

/// Take one reading shortly after launch, so even the first panel isn't blank.
pub fn warm_up() {
    util::background(|| {
        let mut m = Monitor::new();
        std::thread::sleep(std::time::Duration::from_millis(500));
        let live = m.sample();
        drop(m);
        let devices = kipimo_sys::bluetooth::devices();
        let drives = Drives {
            boot: kipimo_sys::disk::boot_volume(),
            others: kipimo_sys::disk::other_drives(),
        };
        util::main_async(move || {
            LAST_LIVE.with(|l| {
                let mut l = l.borrow_mut();
                if l.is_none() {
                    *l = Some((live, devices));
                }
            });
            LAST_DRIVES.with(|d| *d.borrow_mut() = drives);
            util::release_memory_soon();
        });
    });
}

/// Samples rendered since the panel opened (for the self-test).
#[cfg(dev)]
pub fn ticks() -> u64 {
    STATE.with(|s| s.borrow().as_ref().map(|s| s.ticks).unwrap_or(0))
}

/// Call `f` with the panel's window, for screenshot runs.
#[cfg(dev)]
pub fn with_window_for_shots(f: impl FnOnce(&objc2_app_kit::NSWindow)) {
    STATE.with(|s| {
        if let Some(st) = s.borrow().as_ref() {
            f(&st.views.window)
        }
    })
}

/// The panel's window number.
#[cfg(dev)]
pub fn window_number() -> Option<isize> {
    STATE.with(|s| s.borrow().as_ref().map(|s| s.views.window.windowNumber()))
}

pub fn is_open() -> bool {
    STATE.with(|s| s.borrow().is_some())
}

/// Open, or close if open (the status item's click).
pub fn toggle() {
    if is_open() {
        close();
    } else if LAST_CLOSE
        .with(|l| l.get())
        .is_none_or(|t| t.elapsed().as_secs_f64() > 0.3)
    {
        // A click on the icon can first close the panel by taking key focus;
        // don't reopen it from the same click.
        open();
    }
}

/// Open the panel under the menu-bar icon.
pub fn open() {
    util::log("panel: open");
    let mtm = util::mtm();
    if is_open() {
        return;
    }
    let views = build::build(mtm);
    let sampler: Arc<Mutex<Option<Monitor>>> = Arc::new(Mutex::new(None));
    {
        let s = sampler.clone();
        // IOReport and SMC setup take ~80 ms; keep them off the main thread.
        util::background(move || {
            let m = Monitor::new();
            *s.lock().unwrap() = Some(m);
        });
    }

    // Escape closes; a click anywhere outside Kipimo closes.
    let mut monitors = Vec::new();
    let esc = RcBlock::new(|e: NonNull<NSEvent>| -> *mut NSEvent {
        let ev = unsafe { e.as_ref() };
        if ev.keyCode() == KEY_ESCAPE && is_open() {
            util::log("panel: Escape");
            util::main_async(close);
            return std::ptr::null_mut();
        }
        e.as_ptr()
    });
    if let Some(m) =
        unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(NSEventMask::KeyDown, &esc) }
    {
        monitors.push(m);
    }
    let outside = RcBlock::new(|_e: NonNull<NSEvent>| {
        if !ui::unseen() {
            util::log("panel: click outside");
            util::main_async(close);
        }
    });
    if let Some(m) = NSEvent::addGlobalMonitorForEventsMatchingMask_handler(
        NSEventMask::LeftMouseDown | NSEventMask::RightMouseDown | NSEventMask::OtherMouseDown,
        &outside,
    ) {
        monitors.push(m);
    }

    let s = settings::get();
    let target = ui::controller(mtm);
    let timer = unsafe {
        NSTimer::scheduledTimerWithTimeInterval_target_selector_userInfo_repeats(
            s.refresh_secs,
            &target,
            sel!(panelTick:),
            None,
            true,
        )
    };
    timer.setTolerance(0.05);
    // CPU and network rates need two samples; the cached readings cover the wait.
    timer.setFireDate(&objc2_foundation::NSDate::dateWithTimeIntervalSinceNow(0.3));

    ui::show_window(&views.window);
    app::set_highlight(true);
    STATE.with(|st| {
        *st.borrow_mut() = Some(State {
            views,
            timer: Some(timer),
            monitors,
            sampler,
            busy: Arc::new(AtomicBool::new(false)),
            ticks: 0,
            slow: Slow {
                drives: LAST_DRIVES.with(|d| d.borrow().clone()),
                xprotect: Some(kipimo_sys::xprotect::status()),
            },
            recommendation: None,
        })
    });
    // Show what's already known right away.
    render_static();
    if let Some((live, devices)) = LAST_LIVE.with(|l| l.borrow().clone()) {
        render_live(&live);
        render_devices(&devices);
    }
    refresh_slow();
    crate::insights::revalidate_leftovers();
}

/// Close the panel and drop everything it held.
pub fn close() {
    if is_open() {
        util::log("panel: close");
    }
    let Some(st) = STATE.with(|s| s.borrow_mut().take()) else {
        return;
    };
    if let Some(t) = &st.timer {
        t.invalidate();
    }
    for m in &st.monitors {
        unsafe { NSEvent::removeMonitor(m) };
    }
    let w = &st.views.window;
    st.views.root.removeFromSuperview();
    ui::release_window_contents(w);
    w.orderOut(None);
    w.setDelegate(None);
    // Ordering out alone also keeps the window in AppKit's window list.
    w.close();
    app::set_highlight(false);
    LAST_CLOSE.with(|l| l.set(Some(Instant::now())));
    drop(st);
    util::release_memory_soon();
}

/// Timer tick: sample on a background queue, then render on the main thread.
pub fn tick() {
    let Some((sampler, busy, n)) = STATE.with(|s| {
        let mut s = s.borrow_mut();
        let s = s.as_mut()?;
        s.ticks += 1;
        Some((s.sampler.clone(), s.busy.clone(), s.ticks))
    }) else {
        return;
    };
    if busy.swap(true, Ordering::AcqRel) {
        return;
    }
    // Disk free space and the Trash change slowly and cost more to read: every ~10 s.
    if n % 5 == 0 {
        refresh_slow();
    }
    util::background(move || {
        let live = sampler.lock().unwrap().as_mut().map(Monitor::sample);
        let devices = kipimo_sys::bluetooth::devices();
        util::main_async(move || {
            busy.store(false, Ordering::Release);
            render_devices(&devices);
            background::feed_devices(&devices);
            if let Some(live) = live {
                render_live(&live);
                LAST_LIVE.with(|l| *l.borrow_mut() = Some((live, devices)));
            }
        });
    });
}

/// The disk card and the Trash. The startup disk comes first and each part shows as soon as it
/// is read, so neither a sleepy external drive nor a huge Trash holds up the rest.
fn refresh_slow() {
    // On its own, so the startup disk stays current while another drive doesn't answer.
    util::background(|| {
        let boot = kipimo_sys::disk::boot_volume();
        util::main_async(move || {
            if let Some(boot) = &boot {
                background::feed_disk(boot.available_important);
            }
            drives_read(|d| d.boot = boot);
        });
    });
    // One at a time, so a drive that never answers can't pile up readers.
    static RUNNING: AtomicBool = AtomicBool::new(false);
    if RUNNING.swap(true, Ordering::AcqRel) {
        return;
    }
    util::background(|| {
        let others = kipimo_sys::disk::other_drives();
        util::main_async(move || drives_read(|d| d.others = others));
        let trash = background::measure_trash();
        RUNNING.store(false, Ordering::Release);
        util::main_async(move || {
            background::feed_trash(trash);
            render_static();
        });
    });
}

fn drives_read(change: impl FnOnce(&mut Drives)) {
    let drives = LAST_DRIVES.with(|d| {
        let mut d = d.borrow_mut();
        change(&mut d);
        d.clone()
    });
    STATE.with(|s| {
        if let Some(s) = s.borrow_mut().as_mut() {
            s.slow.drives = drives;
        }
    });
    render_static();
}

fn with_state<R>(f: impl FnOnce(&State) -> R) -> Option<R> {
    STATE.with(|s| s.borrow().as_ref().map(f))
}

fn with_views(f: impl FnOnce(&Views, &Slow)) {
    with_state(|s| f(&s.views, &s.slow));
}

/// The recommendation card's button.
pub fn recommendation_clicked() {
    let Some(r) = with_state(|s| s.recommendation.clone()).flatten() else {
        return;
    };
    crate::recommend::acted_on(&r);
    app::refresh_attention();
    crate::actions::run(r.button.1);
    render_static();
}

thread_local! {
    /// The suggestion the "Later" menu was opened on: the card can change underneath it.
    static LATER: RefCell<Option<String>> = const { RefCell::new(None) };
}

pub fn hide_recommendation(rest: Rest) {
    if let Some(id) = LATER.take() {
        crate::recommend::hide(&id, rest);
        app::refresh_attention();
        render_static();
    }
}

/// The card's "Later": how long to hide the suggestion.
pub fn later_menu() {
    let Some(button) = with_state(|s| s.views.rec_later.clone()) else {
        return;
    };
    LATER.set(with_state(|s| s.recommendation.as_ref().map(|r| r.id.clone())).flatten());
    let mtm = util::mtm();
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    for rest in Rest::ALL {
        menu.addItem(&menu_item(
            mtm,
            &rest.title(),
            Command::HideRecommendation(rest),
            "",
        ));
    }
    pop_up(
        &menu,
        &button,
        NSPoint::new(0.0, button.bounds().size.height + 4.0),
    );
}

/// The gear: Settings, Launch at Login, Check for Updates, Quit.
pub fn gear_menu() {
    let mtm = util::mtm();
    let Some(gear) = with_state(|s| s.views.gear.clone()) else {
        return;
    };
    let menu = NSMenu::new(mtm);
    menu.setAutoenablesItems(false);
    let item = |title: &str, cmd, key| menu_item(mtm, title, cmd, key);
    menu.addItem(&item(&tr("Settings…"), Command::OpenSettings, ","));
    let login = item(&tr("Launch at Login"), Command::ToggleLogin, "");
    login.setState(if app::login_item_enabled() {
        objc2_app_kit::NSControlStateValueOn
    } else {
        objc2_app_kit::NSControlStateValueOff
    });
    menu.addItem(&login);
    menu.addItem(&crate::update_ui::menu_item(mtm));
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    let empty = item(&tr("Empty Trash…"), Command::EmptyTrash, "");
    empty.setEnabled(background::trash_bytes() != Some(0));
    menu.addItem(&empty);
    menu.addItem(&NSMenuItem::separatorItem(mtm));
    menu.addItem(&item(&tr("Quit Kipimo"), Command::Quit, "q"));
    pop_up(
        &menu,
        &gear,
        NSPoint::new(0.0, gear.bounds().size.height + 4.0),
    );
}

fn menu_item(mtm: MainThreadMarker, title: &str, cmd: Command, key: &str) -> Retained<NSMenuItem> {
    // SAFETY: the controller handles `command:` and lives for the whole process.
    let i = unsafe {
        let i = NSMenuItem::initWithTitle_action_keyEquivalent(
            NSMenuItem::alloc(mtm),
            &ns(title),
            Some(sel!(command:)),
            &ns(key),
        );
        i.setTarget(Some(&ui::controller(mtm)));
        i
    };
    i.setTag(cmd.tag());
    i
}

/// Show a menu over the panel, which stays open while the menu has the focus.
fn pop_up(menu: &NSMenu, view: &NSView, at: NSPoint) {
    MENU_OPEN.with(|m| m.set(true));
    menu.popUpMenuPositioningItem_atLocation_inView(None, at, Some(view));
    MENU_OPEN.with(|m| m.set(false));
}
