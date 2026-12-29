//! The tools window ("Open Kipimo"): a sidebar of tools and the page of the one picked.
//!
//! A page ([`ToolPage`]) is built the first time its tool is picked and dropped when the
//! window closes, so a closed window holds nothing. [`crate::pages::make`] creates them.

use std::cell::RefCell;

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSAutoresizingMaskOptions, NSBackingStoreType, NSBorderType, NSColor,
    NSControlTextEditingDelegate, NSScrollView, NSTableColumn, NSTableView, NSTableViewDataSource,
    NSTableViewDelegate, NSTableViewStyle, NSView, NSVisualEffectBlendingMode,
    NSVisualEffectMaterial, NSVisualEffectView, NSWindow, NSWindowDelegate, NSWindowStyleMask,
    NSWindowTitleVisibility,
};
use objc2_foundation::{NSIndexSet, NSNotification, NSObjectProtocol, NSRect, NSSize};

use crate::i18n::tr;
use crate::ui::{self, Weight, rect};
use crate::util::{self, ns};
use crate::widgets::{self, Tint};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Tab {
    Smart,
    Clean,
    Clutter,
    Uninstall,
    Space,
    Startup,
    Maintenance,
    Privacy,
    Updates,
}

impl Tab {
    pub const ALL: [Tab; 9] = [
        Tab::Smart,
        Tab::Clean,
        Tab::Clutter,
        Tab::Uninstall,
        Tab::Space,
        Tab::Startup,
        Tab::Maintenance,
        Tab::Privacy,
        Tab::Updates,
    ];

    pub fn index(self) -> usize {
        Tab::ALL.iter().position(|&t| t == self).unwrap_or(0)
    }

    pub fn key(self) -> &'static str {
        match self {
            Tab::Smart => "smart",
            Tab::Clean => "clean",
            Tab::Clutter => "clutter",
            Tab::Uninstall => "uninstall",
            Tab::Space => "space",
            Tab::Startup => "startup",
            Tab::Maintenance => "maintenance",
            Tab::Privacy => "privacy",
            Tab::Updates => "updates",
        }
    }

    pub fn from_key(s: &str) -> Option<Tab> {
        Tab::ALL.iter().copied().find(|t| t.key() == s)
    }

    pub fn title(self) -> String {
        match self {
            Tab::Smart => tr("Smart Scan"),
            Tab::Clean => tr("Clean up"),
            Tab::Clutter => tr("Clutter"),
            Tab::Uninstall => tr("Uninstall"),
            Tab::Space => tr("Space"),
            Tab::Startup => tr("Startup items"),
            Tab::Maintenance => tr("Maintenance"),
            Tab::Privacy => tr("Privacy"),
            Tab::Updates => tr("Updates"),
        }
    }

    pub fn symbol(self) -> &'static str {
        match self {
            Tab::Smart => "sparkles",
            Tab::Clean => "bubbles.and.sparkles",
            Tab::Clutter => "square.on.square",
            Tab::Uninstall => "trash",
            Tab::Space => "chart.bar.doc.horizontal",
            Tab::Startup => "power",
            Tab::Maintenance => "wrench.and.screwdriver",
            Tab::Privacy => "hand.raised",
            Tab::Updates => "arrow.down.circle",
        }
    }
}

/// A line in the sidebar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Line {
    Files,
    Apps,
    Mac,
    Tool(Tab),
}

const SIDEBAR: [Line; 12] = [
    Line::Tool(Tab::Smart),
    Line::Files,
    Line::Tool(Tab::Clean),
    Line::Tool(Tab::Clutter),
    Line::Tool(Tab::Space),
    Line::Apps,
    Line::Tool(Tab::Uninstall),
    Line::Tool(Tab::Updates),
    Line::Mac,
    Line::Tool(Tab::Startup),
    Line::Tool(Tab::Maintenance),
    Line::Tool(Tab::Privacy),
];

/// One tool's page.
pub trait ToolPage {
    /// Build the page's view. It is sized to `frame` and should resize with the window.
    fn view(&mut self, mtm: MainThreadMarker, frame: NSRect) -> Retained<NSView>;
    /// The page became visible.
    fn shown(&mut self) {}
    /// The window is closing: stop work and drop results.
    fn closed(&mut self) {}
}

define_class!(
    // SAFETY: NSObject subclass acting as the window's and the sidebar's delegate; no Drop impl.
    #[unsafe(super = objc2_foundation::NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "KipimoToolsDelegate"]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl NSWindowDelegate for Delegate {
        #[unsafe(method(windowWillClose:))]
        fn window_will_close(&self, n: &NSNotification) {
            if let Some(w) = n.object().and_then(|o| o.downcast::<NSWindow>().ok()) {
                ui::release_window_contents(&w);
            }
            util::main_async(closed);
        }
    }

    unsafe impl NSTableViewDataSource for Delegate {
        #[unsafe(method(numberOfRowsInTableView:))]
        fn number_of_rows(&self, _t: &NSTableView) -> isize {
            SIDEBAR.len() as isize
        }
    }

    unsafe impl NSControlTextEditingDelegate for Delegate {}

    unsafe impl NSTableViewDelegate for Delegate {
        #[unsafe(method_id(tableView:viewForTableColumn:row:))]
        fn view_for(
            &self,
            _t: &NSTableView,
            _col: Option<&NSTableColumn>,
            row: isize,
        ) -> Option<Retained<NSView>> {
            SIDEBAR
                .get(row as usize)
                .map(|l| sidebar_cell(self.mtm(), *l))
        }

        #[unsafe(method(tableView:heightOfRow:))]
        fn height_of_row(&self, _t: &NSTableView, row: isize) -> f64 {
            match SIDEBAR.get(row as usize) {
                Some(Line::Tool(_)) => 30.0,
                _ => 28.0,
            }
        }

        #[unsafe(method(tableView:shouldSelectRow:))]
        fn should_select(&self, _t: &NSTableView, row: isize) -> bool {
            matches!(SIDEBAR.get(row as usize), Some(Line::Tool(_)))
        }

        #[unsafe(method(tableViewSelectionDidChange:))]
        fn selection_changed(&self, n: &NSNotification) {
            let Some(table) = n.object().and_then(|o| o.downcast::<NSTableView>().ok()) else {
                return;
            };
            if let Some(Line::Tool(t)) = SIDEBAR.get(table.selectedRow().max(0) as usize) {
                let t = *t;
                util::main_async(move || page_shown(t));
            }
        }
    }
);

const SIDEBAR_W: f64 = 190.0;
/// The title bar, which the window's content runs under.
const TITLE_H: f64 = 28.0;

fn sidebar_cell(mtm: MainThreadMarker, line: Line) -> Retained<NSView> {
    let w = SIDEBAR_W - 20.0;
    let heading = |title: String| {
        let v = ui::flipped(mtm, rect(0.0, 0.0, w, 28.0));
        let l = widgets::text(mtm, &title, 11.0, Weight::Semibold, Tint::Secondary);
        l.setFrame(rect(4.0, 10.0, w - 8.0, 15.0));
        v.addSubview(&l);
        v
    };
    match line {
        Line::Files => heading(tr("Files")),
        Line::Apps => heading(tr("Apps")),
        Line::Mac => heading(tr("Your Mac")),
        Line::Tool(t) => {
            let v = ui::flipped(mtm, rect(0.0, 0.0, w, 30.0));
            let icon = widgets::symbol_view(
                mtm,
                rect(4.0, 5.0, 20.0, 20.0),
                t.symbol(),
                13.0,
                Tint::Blue,
            );
            v.addSubview(&icon);
            let l = widgets::text(mtm, &t.title(), 13.0, Weight::Regular, Tint::Normal);
            l.setFrame(rect(30.0, 6.0, w - 34.0, 18.0));
            v.addSubview(&l);
            v
        }
    }
}

fn sidebar(
    mtm: MainThreadMarker,
    h: f64,
    delegate: &Delegate,
) -> (Retained<NSView>, Retained<NSTableView>) {
    let back = NSVisualEffectView::initWithFrame(
        NSVisualEffectView::alloc(mtm),
        rect(0.0, 0.0, SIDEBAR_W, h),
    );
    back.setMaterial(NSVisualEffectMaterial::Sidebar);
    back.setBlendingMode(NSVisualEffectBlendingMode::BehindWindow);
    back.setAutoresizingMask(NSAutoresizingMaskOptions::ViewHeightSizable);
    // The effect view isn't flipped: the list ends below the title bar.
    let frame = rect(0.0, 0.0, SIDEBAR_W, h - TITLE_H - 6.0);
    let scroll = NSScrollView::initWithFrame(NSScrollView::alloc(mtm), frame);
    scroll.setHasVerticalScroller(true);
    scroll.setAutohidesScrollers(true);
    scroll.setBorderType(NSBorderType::NoBorder);
    scroll.setDrawsBackground(false);
    widgets::stretch(&scroll);
    let table = NSTableView::initWithFrame(NSTableView::alloc(mtm), frame);
    let col = NSTableColumn::initWithIdentifier(NSTableColumn::alloc(mtm), &ns("tools"));
    col.setWidth(SIDEBAR_W - 20.0);
    table.addTableColumn(&col);
    table.setHeaderView(None);
    table.setStyle(NSTableViewStyle::SourceList);
    table.setBackgroundColor(&NSColor::clearColor());
    table.setAllowsEmptySelection(false);
    // SAFETY: the window's state keeps the delegate alive as long as the table.
    unsafe {
        table.setDataSource(Some(ProtocolObject::from_ref(delegate)));
        table.setDelegate(Some(ProtocolObject::from_ref(delegate)));
    }
    scroll.setDocumentView(Some(&table));
    back.addSubview(&scroll);
    (Retained::into_super(back), table)
}

struct Built {
    tab: Tab,
    page: Box<dyn ToolPage>,
    view: Retained<NSView>,
}

struct State {
    window: Retained<NSWindow>,
    table: Retained<NSTableView>,
    /// Where the pages go.
    area: Retained<NSView>,
    _delegate: Retained<Delegate>,
    pages: Vec<Built>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Open the window on a tab. From the menu-bar app this goes to the tools
/// process (see `tools_process`); in the tools process it opens here.
pub fn show(tab: Tab) {
    show_path(tab.key());
}

/// `clean`, `space/Applications`…: a tab key with an optional argument.
pub fn show_path(path: &str) {
    if crate::tools_process::is_child() {
        let (tab, rest) = path.split_once('/').unwrap_or((path, ""));
        let tab = Tab::from_key(tab).unwrap_or(Tab::Smart);
        show_here(tab);
        if tab == Tab::Space && !rest.is_empty() {
            crate::pages::space::scan_folder(std::path::PathBuf::from(format!("/{rest}")));
        }
    } else {
        crate::tools_process::send(&format!("tab {path}"));
    }
}

pub fn is_open() -> bool {
    STATE.with(|s| s.borrow().is_some())
}

/// Bring this (tools) process to the front. Activation is cooperative since
/// macOS 14: Kipimo yields it to us, so ask again shortly after in case the
/// request came first.
pub fn activate() {
    fn ask() {
        if ui::unseen() {
            return;
        }
        let app = ui::app(util::mtm());
        app.activate();
        // A child process got no user input of its own, so the cooperative request
        // alone isn't always granted; the older call still is.
        #[allow(deprecated)]
        app.activateIgnoringOtherApps(true);
    }
    ask();
    for delay in [0.3, 1.0] {
        util::main_after(delay, ask);
    }
}

/// Open the window on a tool here (or bring it forward and switch).
pub fn show_here(tab: Tab) {
    let mtm = util::mtm();
    if let Some((w, table)) = STATE.with(|s| {
        s.borrow()
            .as_ref()
            .map(|s| (s.window.clone(), s.table.clone()))
    }) {
        select(&table, tab);
        page_shown(tab);
        activate();
        ui::show_window(&w);
        return;
    }
    let (w, h) = (1000.0, 620.0);
    let window = unsafe {
        NSWindow::initWithContentRect_styleMask_backing_defer(
            NSWindow::alloc(mtm),
            rect(0.0, 0.0, w, h),
            NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::Miniaturizable
                | NSWindowStyleMask::Resizable
                | NSWindowStyleMask::FullSizeContentView,
            NSBackingStoreType::Buffered,
            false,
        )
    };
    unsafe { window.setReleasedWhenClosed(false) };
    window.setTitle(&ns("Kipimo"));
    window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
    window.setTitlebarAppearsTransparent(true);
    window.setContentMinSize(NSSize::new(870.0, 480.0));
    let this = Delegate::alloc(mtm).set_ivars(());
    let delegate: Retained<Delegate> = unsafe { msg_send![super(this), init] };
    let root = ui::flipped(mtm, rect(0.0, 0.0, w, h));
    let (side, table) = sidebar(mtm, h, &delegate);
    root.addSubview(&side);
    let area = ui::flipped(mtm, rect(SIDEBAR_W, TITLE_H, w - SIDEBAR_W, h - TITLE_H));
    widgets::stretch(&area);
    root.addSubview(&area);
    window.setContentView(Some(&root));
    window.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    window.setFrameAutosaveName(&ns("KipimoToolsWindow"));
    if !window.setFrameUsingName(&ns("KipimoToolsWindow")) {
        window.center();
    }
    STATE.with(|s| {
        *s.borrow_mut() = Some(State {
            window: window.clone(),
            table: table.clone(),
            area,
            _delegate: delegate,
            pages: Vec::new(),
        })
    });
    select(&table, tab);
    page_shown(tab);
    activate();
    ui::show_window(&window);
}

fn select(table: &NSTableView, tab: Tab) {
    if let Some(i) = SIDEBAR.iter().position(|l| *l == Line::Tool(tab)) {
        table.selectRowIndexes_byExtendingSelection(&NSIndexSet::indexSetWithIndex(i), false);
    }
}

/// Bring a tool's page to the front, building it the first time.
fn page_shown(tab: Tab) {
    STATE.with(|s| {
        let mut s = s.borrow_mut();
        let Some(s) = s.as_mut() else { return };
        // Selecting a row reports back here too.
        if s.pages.iter().any(|p| p.tab == tab && !p.view.isHidden()) {
            return;
        }
        if !s.pages.iter().any(|p| p.tab == tab) {
            let mut page = crate::pages::make(tab);
            let view = page.view(MainThreadMarker::from(&*s.window), s.area.bounds());
            s.area.addSubview(&view);
            s.pages.push(Built { tab, page, view });
        }
        for p in &mut s.pages {
            p.view.setHidden(p.tab != tab);
            if p.tab == tab {
                p.page.shown();
            }
        }
    });
}

/// Call `f` with the tools window, for screenshot runs.
#[cfg(dev)]
pub fn with_window_for_shots(f: impl FnOnce(&NSWindow)) {
    STATE.with(|s| {
        if let Some(st) = s.borrow().as_ref() {
            f(&st.window)
        }
    })
}

/// Close the window if it is open (in the menu-bar app: quit the tools process).
#[cfg(dev)]
pub fn close() {
    if !crate::tools_process::is_child() {
        crate::tools_process::close();
        return;
    }
    close_here();
}

/// Close this process's tools and review windows.
#[cfg(dev)]
pub fn close_here() {
    if let Some(w) = STATE.with(|s| s.borrow().as_ref().map(|s| s.window.clone())) {
        w.close();
    }
    crate::review_window::close();
}

fn closed() {
    let st = STATE.with(|s| s.borrow_mut().take());
    if let Some(mut st) = st {
        for p in st.pages.iter_mut() {
            p.page.closed();
        }
        drop(st);
    }
    util::release_memory_soon();
    crate::tools_process::window_closed();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tabs_round_trip() {
        for t in Tab::ALL {
            assert_eq!(Tab::from_key(t.key()), Some(t));
            assert_eq!(Tab::ALL[t.index()], t);
        }
        let listed = |t| SIDEBAR.iter().filter(|l| **l == Line::Tool(t)).count();
        assert!(Tab::ALL.iter().all(|t| listed(*t) == 1));
        assert_eq!(Tab::from_key("nope"), None);
    }
}
