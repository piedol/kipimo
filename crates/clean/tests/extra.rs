//! Tool A's categories that aren't one known folder: old installers, idle projects' build
//! folders, what gone apps left; and the user's exclusions.

mod common;

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, SystemTime};

use common::*;
use kipimo_clean::{
    CategoryId, CategoryReport, Env, InstalledApps, ItemOutcome, ScanOptions, SkipReason, clean,
    scan_junk,
};

const DAY: Duration = Duration::from_secs(86_400);

fn scan(env: &Env, id: CategoryId, opts: ScanOptions) -> CategoryReport {
    let opts = ScanOptions {
        categories: vec![id],
        ..opts
    };
    let mut r = scan_junk(env, &opts, &mut |_| {}, &AtomicBool::new(false));
    assert!(r.selected_bytes == 0 || id == CategoryId::Logs);
    r.categories.remove(0)
}

fn found(c: &CategoryReport) -> Vec<&str> {
    let mut v: Vec<&str> = c.items.iter().map(|i| i.label.as_str()).collect();
    v.sort();
    v
}

/// Ninety days from now, when everything made by the test is old.
fn later(f: &Fixture) -> Env {
    let mut env = f.env();
    env.now = SystemTime::now() + 90 * DAY;
    env
}

#[test]
fn installers_are_old_disk_images_and_packages() {
    let f = Fixture::new("installers");
    for path in [
        "Downloads/Tool.dmg",
        "Downloads/Driver.PKG",
        "Desktop/Xcode_27.xip",
        "Downloads/thesis.pdf",
        "Downloads/archive/Nested.dmg",
        "Documents/Mine.dmg",
        "Downloads/fresh.dmg",
    ] {
        f.file(f.h(path), 5_000);
    }
    let env = later(&f);
    set_mtime(&f.h("Downloads/fresh.dmg"), env.now - 3 * DAY);
    let r = scan(&env, CategoryId::Installers, ScanOptions::default());
    assert_eq!(found(&r), ["Driver.PKG", "Tool.dmg", "Xcode_27.xip"]);
    assert_eq!(r.skipped.len(), 1);
    assert_eq!(r.skipped[0].reason, SkipReason::Recent);
    let done = clean(
        &env,
        &r.items,
        &ScanOptions::default(),
        &mut |_| {},
        &AtomicBool::new(false),
    );
    assert_eq!(done.moved_count, 3);
}

#[test]
fn build_folders_need_their_manifest_and_an_idle_project() {
    let f = Fixture::new("projects");
    for path in [
        "Dev/site/package.json",
        "Dev/site/node_modules/left-pad/package.json",
        "Dev/site/node_modules/left-pad/node_modules/x/index.js",
        "Dev/tool/Cargo.toml",
        "Dev/tool/target/debug/tool",
        "Dev/busy/Cargo.toml",
        "Dev/busy/target/debug/busy",
        "Dev/committed/package.json",
        "Dev/committed/.git/index",
        "Dev/committed/node_modules/a/index.js",
        "Dev/edited/package.json",
        "Dev/edited/src/components/Button.tsx",
        "Dev/edited/node_modules/a/index.js",
        // No manifest beside them: someone's own folders.
        "Documents/target/plan.txt",
        "Documents/build/lego.txt",
        "Library/thing/package.json",
        "Library/thing/node_modules/a.js",
        ".hidden/package.json",
        ".hidden/node_modules/a.js",
    ] {
        f.file(f.h(path), 5_000);
    }
    let env = later(&f);
    let recent = env.now - 2 * DAY;
    set_mtime(&f.h("Dev/busy/target/debug"), recent);
    set_mtime(&f.h("Dev/committed/.git/index"), recent);
    set_mtime(&f.h("Dev/edited/src/components/Button.tsx"), recent);
    let r = scan(&env, CategoryId::ProjectBuilds, ScanOptions::default());
    assert_eq!(found(&r), ["site · node_modules", "tool · target"]);
    assert_eq!(r.skipped.len(), 3);
    assert!(r.skipped.iter().all(|s| s.reason == SkipReason::Recent));
}

struct Knows(&'static str);
impl InstalledApps for Knows {
    fn knows(&self, id: &str) -> bool {
        id == self.0
    }
}

#[test]
fn only_apps_that_are_really_gone_leave_leftovers() {
    let f = Fixture::new("gone");
    f.app(
        f.s("Applications/Editor.app"),
        "com.maker.editor",
        "Editor",
        "1",
    );
    for path in [
        "Library/Saved Application State/com.gone.game.savedState/data",
        "Library/Application Support/com.gone.game/save.dat",
        "Library/Preferences/com.gone.game.plist",
        "Library/HTTPStorages/com.gone.game.helper/db",
        // In a category of its own.
        "Library/Caches/com.gone.game/blob",
        // The same maker as an installed app.
        "Library/Containers/com.maker.other/x",
        "Library/WebKit/com.apple.Notes/x",
        // On another drive, says macOS.
        "Library/WebKit/org.elsewhere.app/x",
        // A preference pane's.
        "Library/HTTPStorages/io.fuse.preferences/db",
        // Used lately.
        "Library/HTTPStorages/net.busy.tool/db",
        "Library/Application Support/org.played.game/saves/slot1/save.dat",
        "Library/WebKit/org.played.game/x",
    ] {
        f.file(f.h(path), 5_000);
    }
    plist(
        &f.s("Library/PreferencePanes/Fuse.prefPane/Contents/Info.plist"),
        &[("CFBundleIdentifier", V::S("io.fuse.pane"))],
    );
    let mut env = later(&f);
    env.installed = Arc::new(Knows("org.elsewhere.app"));
    set_mtime(
        &f.h("Library/HTTPStorages/net.busy.tool/db"),
        env.now - 5 * DAY,
    );
    set_mtime(
        &f.h("Library/Application Support/org.played.game/saves/slot1/save.dat"),
        env.now - 5 * DAY,
    );
    let r = scan(&env, CategoryId::GoneApps, ScanOptions::default());
    let mut paths: Vec<_> = r
        .items
        .iter()
        .map(|i| i.path.strip_prefix(&f.home).unwrap().to_str().unwrap())
        .collect();
    paths.sort();
    assert_eq!(
        paths,
        [
            "Library/Application Support/com.gone.game",
            "Library/HTTPStorages/com.gone.game.helper",
            "Library/Preferences/com.gone.game.plist",
            "Library/Saved Application State/com.gone.game.savedState",
        ]
    );
    assert!(r.items.iter().all(|i| i.label == "com.gone.game"));
}

#[test]
fn an_excluded_item_is_never_offered_or_moved() {
    let f = Fixture::new("excluded");
    f.file(f.h("Downloads/Keep.dmg"), 5_000);
    f.file(f.h("Downloads/Go.dmg"), 5_000);
    let env = later(&f);
    let before = scan(&env, CategoryId::Installers, ScanOptions::default());
    assert_eq!(before.items.len(), 2);
    let opts = ScanOptions {
        excluded: vec![f.h("Downloads/Keep.dmg")],
        ..ScanOptions::default()
    };
    let r = scan(&env, CategoryId::Installers, opts.clone());
    assert_eq!(found(&r), ["Go.dmg"]);
    assert_eq!(r.skipped[0].reason, SkipReason::Excluded);
    // Excluded after the scan.
    let done = clean(
        &env,
        &before.items,
        &opts,
        &mut |_| {},
        &AtomicBool::new(false),
    );
    assert_eq!(done.moved_count, 1);
    let kept = done.results.iter().find(|r| !r.moved()).unwrap();
    assert_eq!(
        kept.outcome,
        ItemOutcome::Skipped {
            reason: SkipReason::Excluded
        }
    );
    assert!(f.h("Downloads/Keep.dmg").exists());
}

#[test]
fn system_crash_reports_go_only_when_the_account_may_clear_them() {
    let f = Fixture::new("reports");
    let dir = f.s("Library/Logs/DiagnosticReports");
    f.file(dir.join("kernel_2026.panic"), 5_000);
    f.file(dir.join("Retired/old.ips"), 5_000);
    let env = f.env();
    let r = scan(&env, CategoryId::Logs, ScanOptions::default());
    assert_eq!(found(&r), ["Crash report: kernel_2026.panic"]);
    chmod(&dir, 0o555);
    let r2 = scan(&env, CategoryId::Logs, ScanOptions::default());
    chmod(&dir, 0o755);
    assert!(r2.items.is_empty());
    let done = clean(
        &env,
        &r.items,
        &ScanOptions::default(),
        &mut |_| {},
        &AtomicBool::new(false),
    );
    assert_eq!(done.moved_count, 1);
    assert!(dir.join("Retired/old.ips").exists());
}
