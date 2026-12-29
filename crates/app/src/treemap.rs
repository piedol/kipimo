//! A map of sizes: nested rectangles, each as large as its share of the whole, two levels deep.
//! Clicks come back as the list's [`ListEvent`]s, so a page can show either.

use std::cell::{Cell, RefCell};

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AnyThread, DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_app_kit::{
    NSBezierPath, NSColor, NSEvent, NSEventModifierFlags, NSFontAttributeName,
    NSForegroundColorAttributeName, NSLineBreakMode, NSMenu, NSMenuItem, NSMutableParagraphStyle,
    NSParagraphStyleAttributeName, NSStringDrawing, NSTrackingArea, NSTrackingAreaOptions, NSView,
};
use objc2_foundation::{NSDictionary, NSPoint, NSRect};

use crate::list::{ListEvent, fill_menu};
use crate::ui::{self, Weight, rect};
use crate::util::ns;
use crate::widgets::Tint;

/// One rectangle.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tile {
    /// The page's own id; `None` for a rest that can't be selected.
    pub key: Option<usize>,
    pub name: String,
    pub value: String,
    pub size: u64,
    pub inside: Vec<Tile>,
}

/// A tile where it is drawn.
struct Placed {
    frame: NSRect,
    key: Option<usize>,
    name: String,
    value: String,
    /// The outer tile it belongs to picks the colour.
    hue: usize,
    nested: bool,
}

type Handler = Box<dyn Fn(ListEvent)>;
type Commands = Box<dyn Fn(usize) -> Vec<(String, isize)>>;

pub struct Ivars {
    tiles: RefCell<Vec<Tile>>,
    /// The layout for the view's current size.
    placed: RefCell<Vec<Placed>>,
    placed_for: Cell<(f64, f64)>,
    selected: RefCell<Vec<usize>>,
    menu_key: Cell<usize>,
    handler: Handler,
    commands: Commands,
}

const HEADER: f64 = 18.0;
const GAP: f64 = 2.0;

define_class!(
    // SAFETY: NSView subclass that draws its own content; no Drop impl beyond the ivars.
    #[unsafe(super = NSView)]
    #[thread_kind = MainThreadOnly]
    #[name = "KipimoTreemap"]
    #[ivars = Ivars]
    pub struct Treemap;

    impl Treemap {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, _dirty: NSRect) {
            self.place();
            let selected = self.ivars().selected.borrow();
            for p in self.ivars().placed.borrow().iter() {
                p.draw(p.key.is_some_and(|k| selected.contains(&k)));
            }
        }

        #[unsafe(method(updateTrackingAreas))]
        fn update_tracking_areas(&self) {
            for old in self.trackingAreas().iter() {
                self.removeTrackingArea(&old);
            }
            let options = NSTrackingAreaOptions::MouseMoved
                | NSTrackingAreaOptions::ActiveInKeyWindow
                | NSTrackingAreaOptions::InVisibleRect;
            // SAFETY: the view owns the area and outlives it.
            let area = unsafe {
                NSTrackingArea::initWithRect_options_owner_userInfo(
                    NSTrackingArea::alloc(),
                    self.bounds(),
                    options,
                    Some(self),
                    None,
                )
            };
            self.addTrackingArea(&area);
            // SAFETY: NSView implements it.
            let _: () = unsafe { msg_send![super(self), updateTrackingAreas] };
        }

        /// Small tiles have no room for a name: the tooltip has it.
        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, event: &NSEvent) {
            let tip = self.hit(event, |p| format!("{}\n{}", p.name, p.value));
            let shown = self.toolTip().map(|t| t.to_string());
            if tip != shown {
                self.setToolTip(tip.as_deref().map(ns).as_deref());
            }
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let key = self.hit(event, |p| p.key).flatten();
            if event.clickCount() == 2 {
                if let Some(key) = key {
                    self.emit(ListEvent::DoubleClick(key));
                }
                return;
            }
            let more = event.modifierFlags().intersects(
                NSEventModifierFlags::Command | NSEventModifierFlags::Shift,
            );
            let mut selected = self.selection();
            match key {
                Some(key) if more && selected.contains(&key) => selected.retain(|k| *k != key),
                Some(key) if more => selected.push(key),
                _ if more => {}
                key => selected = key.into_iter().collect(),
            }
            self.select(selected);
        }

        #[unsafe(method_id(menuForEvent:))]
        fn menu_for_event(&self, event: &NSEvent) -> Option<Retained<NSMenu>> {
            self.hit(event, |p| p.key).flatten().map(|key| self.menu(key))
        }

        #[unsafe(method(command:))]
        fn command(&self, sender: Option<&NSMenuItem>) {
            if let Some(item) = sender {
                self.emit(ListEvent::Menu(self.ivars().menu_key.get(), item.tag()));
            }
        }
    }
);

impl Treemap {
    /// `commands` gives a tile's shortcut menu: titles and tags.
    pub fn new(
        mtm: MainThreadMarker,
        frame: NSRect,
        handler: impl Fn(ListEvent) + 'static,
        commands: impl Fn(usize) -> Vec<(String, isize)> + 'static,
    ) -> Retained<Treemap> {
        let this = Treemap::alloc(mtm).set_ivars(Ivars {
            tiles: RefCell::default(),
            placed: RefCell::default(),
            placed_for: Cell::new((0.0, 0.0)),
            selected: RefCell::default(),
            menu_key: Cell::new(0),
            handler: Box::new(handler),
            commands: Box::new(commands),
        });
        // SAFETY: NSView's designated initializer.
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    /// Shows these tiles; the selection stays on the same keys.
    pub fn set_tiles(&self, tiles: Vec<Tile>) {
        if *self.ivars().tiles.borrow() == tiles {
            return;
        }
        *self.ivars().tiles.borrow_mut() = tiles;
        self.ivars().placed_for.set((0.0, 0.0));
        self.setNeedsDisplay(true);
    }

    pub fn selection(&self) -> Vec<usize> {
        self.ivars().selected.borrow().clone()
    }

    pub fn select(&self, keys: Vec<usize>) {
        let first = keys.first().copied();
        *self.ivars().selected.borrow_mut() = keys;
        self.setNeedsDisplay(true);
        self.emit(ListEvent::Select(first));
    }

    /// A tile's shortcut menu. A right-click outside the selection selects that tile.
    fn menu(&self, key: usize) -> Retained<NSMenu> {
        if !self.selection().contains(&key) {
            self.select(vec![key]);
        }
        self.ivars().menu_key.set(key);
        let menu = NSMenu::new(MainThreadMarker::from(self));
        fill_menu(&menu, self, (self.ivars().commands)(key));
        menu
    }

    fn emit(&self, e: ListEvent) {
        (self.ivars().handler)(e)
    }

    /// Lays the tiles out again when they or the view's size changed.
    fn place(&self) {
        let size = self.bounds().size;
        let size = (size.width, size.height);
        if self.ivars().placed_for.replace(size) != size {
            let tiles = self.ivars().tiles.borrow();
            *self.ivars().placed.borrow_mut() = place(&tiles, self.bounds());
        }
    }

    /// The tile under the pointer, the innermost one first.
    fn hit<R>(&self, event: &NSEvent, f: impl FnOnce(&Placed) -> R) -> Option<R> {
        let at = self.convertPoint_fromView(event.locationInWindow(), None);
        let placed = self.ivars().placed.borrow();
        placed.iter().rev().find(|p| contains(p.frame, at)).map(f)
    }
}

fn contains(r: NSRect, p: NSPoint) -> bool {
    let (x, y) = (p.x - r.origin.x, p.y - r.origin.y);
    x >= 0.0 && y >= 0.0 && x < r.size.width && y < r.size.height
}

impl Placed {
    fn draw(&self, selected: bool) {
        let hues = [
            NSColor::systemBlueColor,
            NSColor::systemOrangeColor,
            NSColor::systemTealColor,
            NSColor::systemPinkColor,
            NSColor::systemGreenColor,
            NSColor::systemPurpleColor,
            NSColor::systemYellowColor,
            NSColor::systemIndigoColor,
        ];
        let color = match self.key {
            Some(_) => hues[self.hue % hues.len()](),
            None => NSColor::systemGrayColor(),
        };
        let NSRect { origin, size } = self.frame;
        let radius = (size.width.min(size.height) / 6.0).min(5.0);
        let path =
            NSBezierPath::bezierPathWithRoundedRect_xRadius_yRadius(self.frame, radius, radius);
        let alpha = if self.nested { 0.35 } else { 0.25 };
        color.colorWithAlphaComponent(alpha).setFill();
        path.fill();
        if selected {
            NSColor::controlAccentColor().setStroke();
            path.setLineWidth(2.5);
            path.stroke();
        }
        if size.width < 44.0 || size.height < HEADER {
            return;
        }
        let line = |s: &str, y: f64, weight, tint: Tint| {
            draw_text(
                s,
                rect(origin.x + 5.0, origin.y + y, size.width - 10.0, 14.0),
                weight,
                tint,
            )
        };
        line(&self.name, 2.0, Weight::Medium, Tint::Normal);
        // An outer tile's second line belongs to the tiles inside it.
        if self.nested && size.height >= 34.0 {
            line(&self.value, 16.0, Weight::Digits, Tint::Secondary);
        }
    }
}

fn draw_text(s: &str, frame: NSRect, weight: Weight, tint: Tint) {
    let style = NSMutableParagraphStyle::new();
    style.setLineBreakMode(NSLineBreakMode::ByTruncatingTail);
    let font = ui::font(11.0, weight);
    let color = tint.color();
    // SAFETY: AppKit's constant attribute names.
    let keys = unsafe {
        [
            NSFontAttributeName,
            NSForegroundColorAttributeName,
            NSParagraphStyleAttributeName,
        ]
    };
    let values: [&AnyObject; 3] = [&font, &color, &style];
    let attributes = NSDictionary::from_slices(&keys, &values);
    // SAFETY: each attribute has the type AppKit expects.
    unsafe { ns(s).drawInRect_withAttributes(frame, Some(&attributes)) };
}

/// Every tile large enough to see, outer ones before the ones inside them.
fn place(tiles: &[Tile], frame: NSRect) -> Vec<Placed> {
    let mut out = Vec::new();
    let put = |t: &Tile, frame, hue, nested| Placed {
        frame,
        key: t.key,
        name: t.name.clone(),
        value: t.value.clone(),
        hue,
        nested,
    };
    for (hue, (t, r)) in tiles.iter().zip(squarify(tiles, frame)).enumerate() {
        let r = inset(r, GAP / 2.0);
        if r.size.width < 2.0 || r.size.height < 2.0 {
            continue;
        }
        let mut inner = inset(r, 3.0);
        inner.origin.y += HEADER - 2.0;
        inner.size.height -= HEADER - 2.0;
        let roomy = inner.size.width > 40.0 && inner.size.height > 20.0;
        let has_tiles = roomy && !t.inside.is_empty();
        out.push(put(t, r, hue, !has_tiles));
        if has_tiles {
            for (c, r) in t.inside.iter().zip(squarify(&t.inside, inner)) {
                let r = inset(r, GAP / 2.0);
                if r.size.width >= 2.0 && r.size.height >= 2.0 {
                    out.push(put(c, r, hue, true));
                }
            }
        }
    }
    out
}

fn inset(r: NSRect, by: f64) -> NSRect {
    rect(
        r.origin.x + by,
        r.origin.y + by,
        (r.size.width - 2.0 * by).max(0.0),
        (r.size.height - 2.0 * by).max(0.0),
    )
}

/// Fills `frame` with one rectangle per tile, areas in proportion to sizes and shapes as close
/// to squares as a row at a time allows (Bruls, Huizing and van Wijk's squarified treemap).
/// `tiles` come largest first.
fn squarify(tiles: &[Tile], frame: NSRect) -> Vec<NSRect> {
    let total: f64 = tiles.iter().map(|t| t.size as f64).sum();
    let scale = frame.size.width * frame.size.height / total.max(1.0);
    let areas: Vec<f64> = tiles.iter().map(|t| t.size as f64 * scale).collect();
    let mut out = Vec::with_capacity(tiles.len());
    let mut left = frame;
    let mut rest = &areas[..];
    while !rest.is_empty() {
        let side = left.size.width.min(left.size.height).max(1e-6);
        // How far from square the worst tile of a row is.
        let worst = |row: &[f64]| {
            let depth = row.iter().sum::<f64>() / side;
            let shape = |a: &f64| {
                let ratio = a / depth.max(1e-9).powi(2);
                ratio.max(1.0 / ratio.max(1e-9))
            };
            row.iter().map(shape).fold(0.0, f64::max)
        };
        let mut n = 1;
        while n < rest.len() && worst(&rest[..n + 1]) <= worst(&rest[..n]) {
            n += 1;
        }
        let (row, after) = rest.split_at(n);
        rest = after;
        let depth = row.iter().sum::<f64>() / side;
        let NSRect { origin, size } = left;
        let mut at = 0.0;
        for area in row {
            let length = area / depth.max(1e-9);
            out.push(if size.width >= size.height {
                rect(origin.x, origin.y + at, depth, length)
            } else {
                rect(origin.x + at, origin.y, length, depth)
            });
            at += length;
        }
        left = if size.width >= size.height {
            rect(
                origin.x + depth,
                origin.y,
                (size.width - depth).max(0.0),
                size.height,
            )
        } else {
            rect(
                origin.x,
                origin.y + depth,
                size.width,
                (size.height - depth).max(0.0),
            )
        };
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tiles(sizes: &[u64]) -> Vec<Tile> {
        let tile = |(i, size): (usize, &u64)| Tile {
            key: Some(i),
            size: *size,
            ..Tile::default()
        };
        sizes.iter().enumerate().map(tile).collect()
    }

    #[test]
    fn areas_match_sizes_and_fill_the_frame() {
        let sizes = [600, 600, 400, 300, 200, 200, 100];
        let r = squarify(&tiles(&sizes), rect(10.0, 20.0, 600.0, 400.0));
        for (r, size) in r.iter().zip(sizes) {
            let area = r.size.width * r.size.height;
            assert!((area - size as f64 * 100.0).abs() < 1.0, "{size}: {area}");
            let shape = r.size.width / r.size.height;
            assert!((0.3..3.4).contains(&shape), "{size}: {shape}");
            assert!(r.origin.x >= 9.9 && r.origin.x + r.size.width <= 610.1);
            assert!(r.origin.y >= 19.9 && r.origin.y + r.size.height <= 420.1);
        }
    }

    #[test]
    fn nothing_to_show_is_no_trouble() {
        assert!(squarify(&[], rect(0.0, 0.0, 100.0, 100.0)).is_empty());
        let zero = squarify(&tiles(&[0, 0]), rect(0.0, 0.0, 100.0, 100.0));
        assert!(zero.iter().all(|r| r.size.width * r.size.height == 0.0));
        assert!(place(&tiles(&[5]), rect(0.0, 0.0, 0.0, 0.0)).is_empty());
    }

    #[test]
    fn the_inner_tile_is_drawn_over_the_outer_one() {
        let mut outer = tiles(&[100]);
        outer[0].inside = tiles(&[60, 40]);
        let placed = place(&outer, rect(0.0, 0.0, 400.0, 300.0));
        let nested: Vec<bool> = placed.iter().map(|p| p.nested).collect();
        assert_eq!(nested, [false, true, true]);
    }
}
