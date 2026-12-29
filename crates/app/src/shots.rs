//! Development builds only. Launched with `KIPIMO_SHOTS=<folder>`, Kipimo draws its panel,
//! each Settings tab, the update window (for a made-up release) and each tools page into PNGs
//! in that folder, then quits. Drawing needs no screen recording permission, so a build in
//! `dist/` can run next to the installed Kipimo, in any language:
//!
//! ```text
//! open -n dist/Kipimo.app --env KIPIMO_SHOTS=/tmp/kipimo-shots --env TMPDIR=/tmp/kipimo-dev \
//!   --args -AppleLanguages '(de)'
//! ```
//!
//! The separate `TMPDIR` gives it its own single-instance lock. The tools pages scan this
//! Mac read-only, as they do when opened by hand.
//!
//! `KIPIMO_SHOT=clean/0,clean/7` draws one page only, after driving it with these demo
//! commands (see [`crate::pages::demo`]); a bare `clean` just shows it. Alerts are logged
//! instead of shown, and declined unless their title contains `KIPIMO_ANSWER`.

use objc2::Message;
use objc2::rc::Retained;
use objc2_app_kit::{NSBitmapImageFileType, NSButton, NSView, NSWindow};

use crate::tools_window::Tab;
use crate::util;

/// The folder the PNGs go to, when this run is a screenshot run.
pub fn folder() -> Option<String> {
    std::env::var("KIPIMO_SHOTS").ok().filter(|d| !d.is_empty())
}

/// Draw `window`, title bar included, into `<folder>/<name>.png`. Vibrancy draws flat, but
/// text and layout are exact.
pub fn draw(window: &NSWindow, name: &str) {
    let Some(dir) = folder() else { return };
    // SAFETY: the content view's superview is the window's frame view, owned by the window.
    let Some(view) = window.contentView().and_then(|v| unsafe { v.superview() }) else {
        return;
    };
    let bounds = view.bounds();
    let Some(rep) = view.bitmapImageRepForCachingDisplayInRect(bounds) else {
        return;
    };
    view.cacheDisplayInRect_toBitmapImageRep(bounds, &rep);
    let props = objc2_foundation::NSDictionary::new();
    // SAFETY: PNG with no properties is a valid request.
    let Some(png) =
        (unsafe { rep.representationUsingType_properties(NSBitmapImageFileType::PNG, &props) })
    else {
        return;
    };
    let _ = std::fs::create_dir_all(&dir);
    let _ = std::fs::write(format!("{dir}/{name}.png"), png.to_vec());
    util::log(format!("shots: drew {name}"));
}

/// Press the tools window's button with this title, as the user would.
pub fn click(title: &str) {
    fn find(view: &NSView, title: &str) -> Option<Retained<NSButton>> {
        if view.isHidden() {
            return None;
        }
        let button = view.downcast_ref::<NSButton>();
        if let Some(b) = button.filter(|b| b.title().to_string() == title) {
            return Some(b.retain());
        }
        view.subviews().iter().find_map(|v| find(&v, title))
    }
    let mut button = None;
    crate::tools_window::with_window_for_shots(|w| {
        button = w.contentView().and_then(|v| find(&v, title));
    });
    match button {
        // SAFETY: the button's own action, with itself as the sender.
        Some(b) if b.isEnabled() => unsafe { b.performClick(None) },
        Some(_) => util::log(format!("shots: \u{201c}{title}\u{201d} is off")),
        None => util::log(format!("shots: no \u{201c}{title}\u{201d}")),
    }
}

type Step = (f64, Box<dyn FnOnce() + Send>);

/// Run each step after its delay, one after another.
fn run_steps(mut steps: Vec<Step>) {
    if steps.is_empty() {
        return;
    }
    let (delay, f) = steps.remove(0);
    util::main_after(delay, move || {
        f();
        run_steps(steps);
    });
}

/// The demo commands of a run that draws one page.
fn one_page() -> Option<Vec<String>> {
    let demos = std::env::var("KIPIMO_SHOT").ok()?;
    Some(demos.split(',').map(str::to_owned).collect())
}

/// The menu-bar process: the panel and Settings, then the tools pages in the tools process.
pub fn run() {
    if one_page().is_some() {
        return run_steps(vec![
            (0.5, Box::new(|| crate::tools_process::send("shots"))),
            (60.0, Box::new(|| std::process::exit(0))),
        ]);
    }
    let mut steps: Vec<Step> = vec![
        (0.5, Box::new(crate::panel::open)),
        (
            3.0,
            Box::new(|| crate::panel::with_window_for_shots(|w| draw(w, "panel"))),
        ),
        (0.1, Box::new(crate::panel::close)),
        (0.2, Box::new(crate::settings_window::show)),
    ];
    for (i, name) in ["settings-general", "settings-alerts", "settings-weekly"]
        .into_iter()
        .enumerate()
    {
        steps.push((0.4, Box::new(move || crate::settings_window::select_tab(i))));
        steps.push((
            0.6,
            Box::new(move || crate::settings_window::with_window_for_shots(|w| draw(w, name))),
        ));
    }
    steps.push((0.1, Box::new(crate::settings_window::close)));
    steps.push((0.2, Box::new(crate::update_ui::show_sample)));
    steps.push((
        0.6,
        Box::new(|| crate::update_ui::with_window_for_shots(|w| draw(w, "update"))),
    ));
    steps.push((0.1, Box::new(crate::update_ui::close)));
    steps.push((0.2, Box::new(|| crate::tools_process::send("shots"))));
    // The tools process quits when its pages are drawn; this one follows.
    steps.push((90.0, Box::new(|| std::process::exit(0))));
    run_steps(steps);
}

/// The tools process: each page, given time to scan, then quit both processes.
pub fn run_tools() {
    let mut steps: Vec<Step> = Vec::new();
    let one = one_page();
    let page = one.as_ref().and_then(|d| d[0].split('/').next());
    for tab in Tab::ALL {
        if page.is_some_and(|p| p != tab.key()) {
            continue;
        }
        steps.push((
            0.3,
            Box::new(move || crate::tools_window::show_path(tab.key())),
        ));
        let demos = one.iter().flatten().filter(|d| d.contains('/'));
        for (i, demo) in demos.enumerate() {
            let demo = demo.clone();
            let wait = if i == 0 { 15.0 } else { 5.0 };
            steps.push((wait, Box::new(move || crate::pages::demo(&demo))));
        }
        // Clean up also walks the home folder for projects.
        let scan = if matches!(tab, Tab::Smart | Tab::Clean) {
            14.0
        } else {
            6.0
        };
        steps.push((
            if one.is_some() { 2.0 } else { scan },
            Box::new(move || {
                crate::tools_window::with_window_for_shots(|w| {
                    draw(w, &format!("tools-{}", tab.key()))
                })
            }),
        ));
    }
    steps.push((
        0.3,
        Box::new(|| {
            util::log("shots: done");
            std::process::exit(0);
        }),
    ));
    run_steps(steps);
}
