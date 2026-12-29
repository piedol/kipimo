//! The panel's window, cards and layout, built each time it opens.

use super::disk::DiskCard;
use super::*;

fn status_anchor(mtm: MainThreadMarker) -> Option<NSRect> {
    let button = app::status_button(mtm)?;
    let win = button.window()?;
    Some(win.frame())
}

fn frame_under_icon(mtm: MainThreadMarker) -> NSRect {
    let anchor = status_anchor(mtm);
    let screen = NSScreen::mainScreen(mtm)
        .map(|s| s.visibleFrame())
        .unwrap_or(rect(0.0, 0.0, 1440.0, 900.0));
    let (mid_x, top) = match anchor {
        Some(a) => (a.origin.x + a.size.width / 2.0, a.origin.y - 6.0),
        None => (
            screen.origin.x + screen.size.width - W / 2.0 - 8.0,
            screen.origin.y + screen.size.height - 6.0,
        ),
    };
    let min_x = screen.origin.x + 8.0;
    let max_x = screen.origin.x + screen.size.width - W - 8.0;
    let x = (mid_x - W / 2.0).clamp(min_x, max_x.max(min_x));
    rect(x, top - H, W, H)
}

pub(super) fn build(mtm: MainThreadMarker) -> Views {
    let frame = frame_under_icon(mtm);
    let window: Retained<KeyPanel> = unsafe {
        msg_send![
            KeyPanel::alloc(mtm),
            initWithContentRect: frame,
            styleMask: NSWindowStyleMask::Borderless | NSWindowStyleMask::NonactivatingPanel,
            backing: NSBackingStoreType::Buffered,
            defer: false
        ]
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setLevel(NSStatusWindowLevel);
    window.setOpaque(false);
    window.setBackgroundColor(Some(&NSColor::clearColor()));
    window.setHasShadow(true);
    window.setHidesOnDeactivate(false);
    window.setCollectionBehavior(
        NSWindowCollectionBehavior::CanJoinAllSpaces
            | NSWindowCollectionBehavior::FullScreenAuxiliary
            | NSWindowCollectionBehavior::Transient,
    );
    let surface = ui::hud_surface(mtm, rect(0.0, 0.0, W, H), 12.0);
    let root = ui::flipped(mtm, rect(0.0, 0.0, W, H));
    // A dark wash under the cards keeps them legible over bright windows.
    root.addSubview(&ui::fill(
        mtm,
        rect(0.0, 0.0, W, H),
        &NSColor::colorWithWhite_alpha(0.0, 0.4),
        0.0,
    ));
    surface.addSubview(&root);

    // Header: overall status and the Mac.
    let mut y = PAD;
    let status_icon =
        NSImageView::initWithFrame(NSImageView::alloc(mtm), rect(PAD, y + 6.0, 24.0, 24.0));
    root.addSubview(&status_icon);
    let status_title = ui::label(mtm, &tr("Mac Health"), 15.0, Weight::Semibold, &white(0.95));
    status_title.setFrame(rect(PAD + 32.0, y + 2.0, W - PAD * 2.0 - 32.0, 20.0));
    root.addSubview(&status_title);
    let status_sub = ui::label(mtm, &app::model().name, 11.0, Weight::Regular, &white(0.6));
    status_sub.setFrame(rect(PAD + 32.0, y + 23.0, W - PAD * 2.0 - 32.0, 15.0));
    root.addSubview(&status_sub);
    y += HEADER_H + GAP;

    let protection = Card::new(
        mtm,
        &root,
        rect(PAD, y, W - PAD * 2.0, PROTECTION_H),
        "checkmark.shield",
        &tr("Protection"),
    );
    protection.value.setHidden(true);
    protection.unit.setHidden(true);
    y += PROTECTION_H + GAP;

    let left = PAD;
    let right = PAD + HALF + GAP;
    let bar_frame = |w: f64| rect(PAD, BAR_Y, w - PAD * 2.0, 4.0);

    let disk = DiskCard::new(mtm, &root, rect(left, y, HALF, CARD_H));

    let memory = Card::new(
        mtm,
        &root,
        rect(right, y, HALF, CARD_H),
        "memorychip",
        &tr("Memory"),
    );
    let memory_bar = Bar::new(mtm, &memory.root, bar_frame(HALF));
    y += CARD_H + GAP;

    let battery = Card::new(
        mtm,
        &root,
        rect(left, y, HALF, CARD_H),
        "battery.75percent",
        &tr("Battery"),
    );
    let battery_bar = Bar::new(mtm, &battery.root, bar_frame(HALF));

    let cpu = Card::new(mtm, &root, rect(right, y, HALF, CARD_H), "cpu", &tr("CPU"));
    let n = kipimo_sys::cpu::core_count().clamp(1, 64);
    let gap = if n > 24 { 1.0 } else { 2.0 };
    let cores = ui::Fill::new(
        mtm,
        rect(PAD, BAR_Y - 3.0, HALF - PAD * 2.0, 13.0),
        &white(0.8),
        1.0,
        ui::Paint::Columns(vec![0.0; n], gap),
    );
    cpu.root.addSubview(&cores);
    y += CARD_H + GAP;

    let network = Card::new(
        mtm,
        &root,
        rect(left, y, HALF, CARD_H),
        "arrow.up.arrow.down",
        &tr("Network"),
    );
    network
        .value
        .setFont(Some(&ui::font(17.0, Weight::BigDigits)));
    network
        .value
        .setFrame(rect(PAD, 33.0, HALF - PAD * 2.0, 22.0));
    let up_value = ui::label(mtm, "–", 17.0, Weight::BigDigits, &white(0.95));
    up_value.setFrame(rect(PAD, 61.0, HALF - PAD * 2.0, 22.0));
    network.root.addSubview(&up_value);
    let up_unit = ui::label(mtm, "", 12.0, Weight::Regular, &white(0.6));
    network.root.addSubview(&up_unit);
    network.detail.setHidden(true);

    let devices = Card::new(
        mtm,
        &root,
        rect(right, y, HALF, CARD_H),
        "headphones",
        &tr("Devices"),
    );
    devices.value.setHidden(true);
    devices.unit.setHidden(true);
    devices
        .detail
        .setFrame(rect(PAD, 34.0, HALF - PAD * 2.0, 30.0));
    devices.detail.setUsesSingleLineMode(false);
    devices
        .detail
        .setLineBreakMode(objc2_app_kit::NSLineBreakMode::ByWordWrapping);
    let mut device_rows = Vec::new();
    for i in 0..2 {
        let top = 32.0 + i as f64 * 31.0;
        let name = ui::label(mtm, "", 12.0, Weight::Medium, &white(0.9));
        name.setFrame(rect(PAD, top, HALF - PAD * 2.0, 16.0));
        let parts = ui::label(mtm, "", 11.0, Weight::Digits, &white(0.6));
        parts.setFrame(rect(PAD, top + 15.0, HALF - PAD * 2.0, 14.0));
        devices.root.addSubview(&name);
        devices.root.addSubview(&parts);
        device_rows.push((name, parts));
    }
    y += CARD_H + GAP;

    let rec = Card::new(
        mtm,
        &root,
        rect(PAD, y, W - PAD * 2.0, REC_H),
        "lightbulb",
        &tr("Today’s recommendation"),
    );
    rec.value.setFont(Some(&ui::font(13.0, Weight::Medium)));
    rec.value.setFrame(rect(PAD, 30.0, W - PAD * 4.0, 17.0));
    rec.unit.setHidden(true);
    rec.detail.setFrame(rect(PAD, 46.0, W - PAD * 4.0, 14.0));
    let rec_button = ui::text_button(mtm, "", Command::Recommendation);
    rec_button.setControlSize(NSControlSize::Small);
    rec_button.setFont(Some(&ui::font(11.0, Weight::Regular)));
    rec.root.addSubview(&rec_button);
    let rec_later = ui::text_button(mtm, &tr("Later"), Command::LaterMenu);
    rec_later.setBordered(false);
    rec_later.setFont(Some(&ui::font(11.0, Weight::Regular)));
    rec_later.setContentTintColor(Some(&white(0.6)));
    rec_later.setToolTip(Some(&ns(&tr("Hide this suggestion"))));
    rec.accessory.setHidden(true);
    rec.root.addSubview(&rec_later);
    y += REC_H + 10.0;

    // Footer.
    let open = ui::text_button(
        mtm,
        &tr("Open Kipimo"),
        Command::OpenTools(crate::tools_window::Tab::Smart),
    );
    open.setFrame(rect(PAD - 4.0, y - 1.0, 124.0, 30.0));
    root.addSubview(&open);
    let gear = ui::icon_button(
        mtm,
        "gearshape",
        &tr("Settings and Quit"),
        Command::GearMenu,
    );
    gear.setFrame(rect(W - PAD - 26.0, y + 2.0, 26.0, 24.0));
    root.addSubview(&gear);

    window.setContentView(Some(&surface));
    let this = PanelDelegate::alloc(mtm).set_ivars(());
    let delegate: Retained<PanelDelegate> = unsafe { msg_send![super(this), init] };
    window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));

    Views {
        window,
        _delegate: delegate,
        root,
        status_icon,
        status_title,
        status_sub,
        protection,
        disk,
        memory,
        memory_bar,
        battery,
        battery_bar,
        cpu,
        cores,
        cores_gap: gap,
        network,
        up_value,
        up_unit,
        devices,
        device_rows,
        rec,
        rec_button,
        rec_later,
        gear,
    }
}

/// Orange when something needs attention, otherwise white at `alpha`.
pub(super) fn warn_or(warn: bool, alpha: f64) -> Retained<NSColor> {
    if warn {
        NSColor::systemOrangeColor()
    } else {
        white(alpha)
    }
}

// ── Cards ──────────────────────────────────────────────────────────────────

/// A horizontal meter (disk used, memory pressure, charge).
pub(super) struct Bar(Retained<ui::Fill>);

impl Bar {
    pub fn new(mtm: MainThreadMarker, parent: &NSView, frame: NSRect) -> Bar {
        let f = ui::Fill::new(
            mtm,
            frame,
            &white(0.85),
            frame.size.height / 2.0,
            ui::Paint::Meter(0.0),
        );
        parent.addSubview(&f);
        Bar(f)
    }

    pub fn set(&self, fraction: f64, color: &NSColor) {
        self.0.set(color, ui::Paint::Meter(fraction));
    }
}

pub(super) struct Card {
    pub root: Retained<NSView>,
    pub icon: Retained<NSImageView>,
    pub title: Retained<NSTextField>,
    pub accessory: Retained<NSTextField>,
    pub value: Retained<NSTextField>,
    pub unit: Retained<NSTextField>,
    pub detail: Retained<NSTextField>,
    pub width: f64,
}

impl Card {
    pub fn new(
        mtm: MainThreadMarker,
        parent: &NSView,
        frame: NSRect,
        symbol: &str,
        title: &str,
    ) -> Card {
        let w = frame.size.width;
        let h = frame.size.height;
        let root = ui::flipped(mtm, frame);
        root.addSubview(&ui::fill(mtm, rect(0.0, 0.0, w, h), &white(0.07), 10.0));
        let icon = NSImageView::initWithFrame(NSImageView::alloc(mtm), rect(PAD, 10.0, 18.0, 18.0));
        icon.setContentTintColor(Some(&white(0.6)));
        root.addSubview(&icon);
        let title_l = ui::label(mtm, title, 12.0, Weight::Semibold, &white(0.85));
        title_l.setFrame(rect(PAD + 22.0, 10.0, w - PAD * 2.0 - 22.0, 17.0));
        root.addSubview(&title_l);
        let accessory = ui::label(mtm, "", 11.0, Weight::Digits, &white(0.6));
        accessory.setAlignment(NSTextAlignment::Right);
        accessory.setFrame(rect(w - PAD - 90.0, 11.0, 90.0, 15.0));
        root.addSubview(&accessory);
        let value = ui::label(mtm, "–", 22.0, Weight::BigDigits, &white(0.95));
        value.setFrame(rect(PAD, 29.0, w - PAD * 2.0, 28.0));
        root.addSubview(&value);
        let unit = ui::label(mtm, "", 12.0, Weight::Regular, &white(0.6));
        unit.setFrame(rect(PAD, UNIT_Y, 80.0, 16.0));
        root.addSubview(&unit);
        let detail = ui::label(mtm, "", 11.0, Weight::Regular, &white(0.6));
        detail.setFrame(rect(PAD, h - PAD - 13.0, w - PAD * 2.0, 15.0));
        root.addSubview(&detail);
        parent.addSubview(&root);
        let c = Card {
            root,
            icon,
            title: title_l,
            accessory,
            value,
            unit,
            detail,
            width: w,
        };
        c.set_symbol(symbol);
        c
    }

    pub fn set_symbol(&self, name: &str) {
        self.icon.setImage(ui::symbol(name, 13.0).as_deref());
    }

    /// The big number and its unit, laid out side by side.
    pub fn set_value(&self, value: &str, unit: &str) {
        self.value.setStringValue(&ns(value));
        let vw = ui::text_width(&self.value);
        self.unit.setStringValue(&ns(unit));
        self.unit.setFrame(rect(
            PAD + vw + 3.0,
            UNIT_Y,
            (self.width - PAD * 2.0 - vw - 3.0).max(0.0),
            16.0,
        ));
    }

    pub fn set_detail(&self, text: &str) {
        self.detail.setStringValue(&ns(text));
    }

    pub fn set_tip(&self, tip: &str) {
        let t = ns(tip);
        self.root
            .setToolTip(if tip.is_empty() { None } else { Some(&t) });
    }
}

impl Views {
    /// The suggestion's button with its title, and "Later" beside it. Both are as wide as their
    /// titles, which run longer in some languages.
    pub fn place_recommendation_buttons(&self, title: &str) {
        self.rec_button.setTitle(&ns(title));
        let w = self.rec_button.fittingSize().width.ceil().max(60.0);
        let x = W - PAD * 3.0 - w + 4.0;
        self.rec_button.setFrame(rect(x, 6.0, w, 22.0));
        let later = (self.rec_later.fittingSize().width + 4.0).ceil();
        self.rec_later
            .setFrame(rect(x - later - 6.0, 8.0, later, 17.0));
    }
}

pub(super) struct Views {
    pub window: Retained<KeyPanel>,
    pub _delegate: Retained<PanelDelegate>,
    /// Every card lives under this view, so detaching it frees them all.
    pub root: Retained<NSView>,
    pub status_icon: Retained<NSImageView>,
    pub status_title: Retained<NSTextField>,
    pub status_sub: Retained<NSTextField>,
    pub protection: Card,
    pub disk: DiskCard,
    pub memory: Card,
    pub memory_bar: Bar,
    pub battery: Card,
    pub battery_bar: Bar,
    pub cpu: Card,
    pub cores: Retained<ui::Fill>,
    pub cores_gap: f64,
    pub network: Card,
    pub up_value: Retained<NSTextField>,
    pub up_unit: Retained<NSTextField>,
    pub devices: Card,
    pub device_rows: Vec<(Retained<NSTextField>, Retained<NSTextField>)>,
    pub rec: Card,
    pub rec_button: Retained<NSButton>,
    pub rec_later: Retained<NSButton>,
    pub gear: Retained<NSButton>,
}
